//! Built-in cross-platform Rust file transfer and permanent deletion engine.
//!
//! Designed to be UI- and COM-free inside `explorer-core`.
//! Enforces exclusive-by-default publication, 4-stage cross-volume move safety,
//! scoped conflict resolution, and mount-boundary-safe recursive deletion.

pub mod conflict;
pub mod control;
pub mod platform;
pub mod progress;

#[cfg(test)]
mod tests;

use conflict::{
    ConflictScope, PromptArbiter, PromptDecision, PromptDecisionAction, TransferPrompt,
};
use control::ControlGate;
use platform::{
    FileIdentity, StagingGuard, check_parent_link_boundary, copy_regular_file_to_staging,
    copy_symlink, ensure_writable_dir, finalize_new_directory, is_cloud_placeholder,
    is_cross_device_error, is_link, remove_empty_dir, remove_file_or_link, rename_exclusive,
    rename_replace_approved, unique_staging_path,
};
use progress::{ProgressSnapshot, ProgressTracker};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

const MAX_KEEP_BOTH_ATTEMPTS: u32 = 10_000;
const MAX_DIR_DEPTH: usize = 512;
const MAX_TRACKED_PATHS: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferMode {
    Copy,
    Move,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferItem {
    pub source: PathBuf,
    pub mode: TransferMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferIssue {
    pub item: Option<PathBuf>,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferStatus {
    Completed,
    CompletedWithIssues,
    Aborted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferSummary {
    pub status: TransferStatus,
    pub issues: Vec<TransferIssue>,
    /// Destination directories/subtrees that were modified (bounded).
    pub modified_destinations: BTreeSet<PathBuf>,
    /// Source paths that were removed or may have been partially removed (bounded).
    pub possibly_removed_sources: BTreeSet<PathBuf>,
}

/// Callback interface connecting the UI-independent transfer engine to the host app.
pub trait TransferObserver {
    fn on_progress(&mut self, snapshot: ProgressSnapshot);
    fn on_issue(&mut self, issue: TransferIssue);
    fn on_prompt(&mut self, prompt: TransferPrompt) -> Option<PromptDecision>;
}

struct Engine<'a, O: TransferObserver> {
    gate: &'a ControlGate,
    progress: ProgressTracker,
    arbiter: PromptArbiter,
    observer: &'a mut O,
    issues: Vec<TransferIssue>,
    modified_destinations: BTreeSet<PathBuf>,
    possibly_removed_sources: BTreeSet<PathBuf>,
}

impl<'a, O: TransferObserver> Engine<'a, O> {
    fn new(gate: &'a ControlGate, observer: &'a mut O) -> Self {
        Self {
            gate,
            progress: ProgressTracker::new(),
            arbiter: PromptArbiter::new(),
            observer,
            issues: Vec::new(),
            modified_destinations: BTreeSet::new(),
            possibly_removed_sources: BTreeSet::new(),
        }
    }

    fn emit_progress(&mut self) {
        let snap = self.progress.snapshot(self.gate.active_elapsed());
        self.observer.on_progress(snap);
    }

    fn record_issue(&mut self, item: Option<PathBuf>, message: impl Into<String>) {
        let issue = TransferIssue {
            item,
            message: message.into(),
        };
        self.observer.on_issue(issue.clone());
        self.issues.push(issue);
    }

    fn track_modified(&mut self, dir: PathBuf) {
        if self.modified_destinations.len() < MAX_TRACKED_PATHS {
            self.modified_destinations.insert(dir);
        }
    }

    fn track_removed(&mut self, path: PathBuf) {
        if self.possibly_removed_sources.len() < MAX_TRACKED_PATHS {
            self.possibly_removed_sources.insert(path);
        }
    }

    fn ask_prompt(&mut self, prompt: TransferPrompt) -> PromptDecision {
        self.emit_progress();
        let observer = &mut *self.observer;
        self.arbiter.resolve(prompt, |p| observer.on_prompt(p))
    }

    fn finish(mut self, aborted: bool) -> TransferSummary {
        self.emit_progress();
        let status = if aborted || self.gate.is_cancelled() {
            TransferStatus::Aborted
        } else if !self.issues.is_empty() {
            TransferStatus::CompletedWithIssues
        } else {
            TransferStatus::Completed
        };
        TransferSummary {
            status,
            issues: self.issues,
            modified_destinations: self.modified_destinations,
            possibly_removed_sources: self.possibly_removed_sources,
        }
    }
}

/// Executes a batch of Copy and/or Move operations into `destination_dir`.
pub fn run_transfer<O: TransferObserver>(
    items: &[TransferItem],
    destination_dir: &Path,
    gate: &ControlGate,
    observer: &mut O,
) -> Result<TransferSummary, String> {
    if items.is_empty() {
        return Err("コピー・移動する項目がありません".into());
    }
    let dst_root = destination_dir
        .canonicalize()
        .map_err(|e| format!("保存先を開けません: {}: {e}", destination_dir.display()))?;
    if !dst_root.is_dir() {
        return Err("保存先はフォルダーを指定してください".into());
    }

    // Validate against self-copy / descendant-copy loops before mutating anything.
    for item in items {
        let src_meta = fs::symlink_metadata(&item.source)
            .map_err(|e| format!("項目を開けません: {}: {e}", item.source.display()))?;
        let src_is_link = is_link(&item.source, &src_meta)
            .map_err(|e| format!("項目の種類を確認できません: {}: {e}", item.source.display()))?;
        if src_meta.is_dir() && !src_is_link {
            let src_canon = item
                .source
                .canonicalize()
                .map_err(|e| format!("項目を確認できません: {}: {e}", item.source.display()))?;
            if dst_root == src_canon || dst_root.starts_with(&src_canon) {
                return Err(format!(
                    "フォルダー自身やその内部へコピー・移動できません: {}",
                    item.source.display()
                ));
            }
        }
    }

    let mut engine = Engine::new(gate, observer);
    if !engine.gate.check_or_wait() {
        return Ok(engine.finish(true));
    }

    let (total_items, total_bytes, totals_complete) = prescan_items(items, gate);
    if gate.is_cancelled() {
        return Ok(engine.finish(true));
    }
    engine
        .progress
        .set_totals(total_items, total_bytes, totals_complete);
    engine.emit_progress();

    let mut aborted = false;
    for item in items {
        if !engine.gate.check_or_wait() {
            aborted = true;
            break;
        }
        let Some(file_name) = item.source.file_name() else {
            engine.record_issue(
                Some(item.source.clone()),
                "ドライブやルートフォルダーは転送できません",
            );
            continue;
        };
        let rel = Path::new(file_name);
        if let Err(err) = check_parent_link_boundary(&dst_root, rel) {
            let decision = engine.ask_prompt(TransferPrompt::LinkBoundary {
                item: dst_root.join(rel),
                message: err.to_string(),
            });
            if decision.action == PromptDecisionAction::Cancel {
                aborted = true;
                break;
            }
            engine.record_issue(Some(item.source.clone()), err.to_string());
            continue;
        }

        match transfer_entry(&mut engine, &item.source, &dst_root, rel, item.mode, 0) {
            Ok(EntryOutcome::Completed | EntryOutcome::Skipped) => {}
            Ok(EntryOutcome::Aborted) => {
                aborted = true;
                break;
            }
            Err(err) => {
                engine.record_issue(Some(item.source.clone()), err);
            }
        }
    }

    Ok(engine.finish(aborted))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryOutcome {
    Completed,
    Skipped,
    Aborted,
}

fn is_same_object(src_identity: Option<&FileIdentity>, dst_path: &Path) -> bool {
    let Some(src_id) = src_identity else {
        return false;
    };
    let Ok(dst_meta) = fs::symlink_metadata(dst_path) else {
        return false;
    };
    let Some(dst_id) = FileIdentity::from_path(dst_path, &dst_meta) else {
        return false;
    };
    src_id.same_object(&dst_id)
}

fn transfer_entry<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    dst_root: &Path,
    relative: &Path,
    mode: TransferMode,
    depth: usize,
) -> Result<EntryOutcome, String> {
    if !engine.gate.check_or_wait() {
        return Ok(EntryOutcome::Aborted);
    }
    if depth > MAX_DIR_DEPTH {
        return Err("フォルダーの階層が深すぎます".into());
    }

    let src_meta = fs::symlink_metadata(source)
        .map_err(|e| format!("項目を開けません: {}: {e}", source.display()))?;
    let src_is_link = is_link(source, &src_meta)
        .map_err(|e| format!("項目の種類を確認できません: {}: {e}", source.display()))?;
    let src_identity = FileIdentity::from_path(source, &src_meta);

    // Reset hydrating_cloud per entry so a single cloud item does not suppress ETA forever.
    engine
        .progress
        .set_hydrating_cloud(is_cloud_placeholder(&src_meta));

    let dst_path = dst_root.join(relative);
    engine
        .progress
        .set_current_item(Some(source.to_string_lossy().into_owned()));
    engine.emit_progress();

    // Fast path for Move: try exclusive atomic rename first (same volume).
    if mode == TransferMode::Move {
        if is_same_object(src_identity.as_ref(), &dst_path) {
            return Err(format!(
                "同じ場所へ移動することはできません: {}",
                source.display()
            ));
        }
        match rename_exclusive(source, &dst_path) {
            Ok(()) => {
                if let Some(parent) = dst_path.parent() {
                    engine.track_modified(parent.to_path_buf());
                }
                engine.track_removed(source.to_path_buf());
                let (done_items, done_bytes) = if src_meta.is_dir() && !src_is_link {
                    count_subtree(&dst_path, engine.gate)
                } else {
                    (
                        1,
                        if src_meta.is_file() {
                            src_meta.len()
                        } else {
                            0
                        },
                    )
                };
                engine.progress.record_logical_bytes(done_bytes);
                engine.progress.record_items_done(done_items);
                engine.emit_progress();
                return Ok(EntryOutcome::Completed);
            }
            Err(e) if is_cross_device_error(&e) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(format!("移動できませんでした: {}: {e}", source.display()));
            }
        }
    }

    if src_is_link {
        return transfer_symlink(
            engine,
            source,
            dst_root,
            relative,
            src_identity.as_ref(),
            mode,
        );
    }

    if src_meta.is_dir() {
        return transfer_directory(
            engine,
            source,
            dst_root,
            relative,
            &src_meta,
            src_identity.as_ref(),
            mode,
            depth,
        );
    }

    if src_meta.is_file() {
        return transfer_regular_file(
            engine,
            source,
            dst_root,
            relative,
            &src_meta,
            src_identity.as_ref(),
            mode,
        );
    }

    Err(format!(
        "通常のファイルまたはフォルダーではありません: {}",
        source.display()
    ))
}

fn classify_file_conflict(
    source: &Path,
    dst_path: &Path,
    src_identity: Option<&FileIdentity>,
) -> Option<(ConflictScope, bool, bool)> {
    let existing_meta = fs::symlink_metadata(dst_path).ok()?;
    let existing_is_link = is_link(dst_path, &existing_meta).unwrap_or(false);
    let same = is_same_object(src_identity, dst_path);
    let _ = source;
    if existing_meta.is_dir() && !existing_is_link {
        Some((ConflictScope::TypeMismatch, false, true))
    } else if same {
        // Never allow replacing an item with itself; only Skip or KeepBoth are safe.
        Some((ConflictScope::FileOverwrite, false, false))
    } else {
        Some((ConflictScope::FileOverwrite, true, true))
    }
}

fn transfer_symlink<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    dst_root: &Path,
    relative: &Path,
    src_identity: Option<&FileIdentity>,
    mode: TransferMode,
) -> Result<EntryOutcome, String> {
    let mut dst_path = dst_root.join(relative);
    let mut approved_replace = false;

    if let Some((scope, allow_replace, allow_apply_to_all)) =
        classify_file_conflict(source, &dst_path, src_identity)
    {
        let decision = engine.ask_prompt(TransferPrompt::FileConflict {
            source: source.to_path_buf(),
            destination: dst_path.clone(),
            scope,
            allow_replace,
            allow_apply_to_all,
        });
        match decision.action {
            PromptDecisionAction::Cancel => return Ok(EntryOutcome::Aborted),
            PromptDecisionAction::Skip => {
                engine.progress.record_item_done();
                return Ok(EntryOutcome::Skipped);
            }
            PromptDecisionAction::KeepBoth => {
                dst_path = next_available_path(&dst_path)?;
            }
            PromptDecisionAction::Replace if allow_replace => {
                approved_replace = true;
            }
            _ => {
                engine.progress.record_item_done();
                return Ok(EntryOutcome::Skipped);
            }
        }
    }

    // Stage the new symlink atomically before publishing so a creation failure never destroys dst_path.
    let parent = dst_path
        .parent()
        .ok_or_else(|| "保存先の親フォルダーが不正です".to_string())?
        .to_path_buf();
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut guard = StagingGuard::new(unique_staging_path(&parent, seq));
    copy_symlink(source, guard.path())
        .map_err(|e| format!("シンボリックリンクの複製に失敗しました: {e}"))?;

    loop {
        let publish_res = if approved_replace {
            // Re-verify destination is not a real directory before replacing.
            if let Ok(meta) = fs::symlink_metadata(&dst_path)
                && meta.is_dir()
                && !is_link(&dst_path, &meta).unwrap_or(false)
            {
                return Err("置換先がフォルダーに変更されたため中止しました".into());
            }
            rename_replace_approved(guard.path(), &dst_path)
        } else {
            rename_exclusive(guard.path(), &dst_path)
        };
        match publish_res {
            Ok(()) => {
                guard.disarm();
                engine.track_modified(parent.to_path_buf());
                break;
            }
            Err(e) if !approved_replace && e.kind() == io::ErrorKind::AlreadyExists => {
                let (scope, allow_replace, allow_apply_to_all) = classify_file_conflict(
                    source,
                    &dst_path,
                    src_identity,
                )
                .unwrap_or((ConflictScope::FileOverwrite, true, true));
                let decision = engine.ask_prompt(TransferPrompt::FileConflict {
                    source: source.to_path_buf(),
                    destination: dst_path.clone(),
                    scope,
                    allow_replace,
                    allow_apply_to_all,
                });
                match decision.action {
                    PromptDecisionAction::Cancel => return Ok(EntryOutcome::Aborted),
                    PromptDecisionAction::Skip => {
                        engine.progress.record_item_done();
                        return Ok(EntryOutcome::Skipped);
                    }
                    PromptDecisionAction::KeepBoth => {
                        dst_path = next_available_path(&dst_path)?;
                    }
                    PromptDecisionAction::Replace if allow_replace => {
                        approved_replace = true;
                    }
                    _ => {
                        engine.progress.record_item_done();
                        return Ok(EntryOutcome::Skipped);
                    }
                }
            }
            Err(e) => {
                return Err(format!(
                    "シンボリックリンクの確定に失敗しました: {}: {e}",
                    dst_path.display()
                ));
            }
        }
    }

    let mut source_removed = true;
    if mode == TransferMode::Move {
        source_removed = verify_and_remove_source_entry(engine, source, src_identity);
    }

    engine.progress.record_item_done();
    engine.emit_progress();
    Ok(if source_removed {
        EntryOutcome::Completed
    } else {
        EntryOutcome::Skipped
    })
}

fn transfer_regular_file<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    dst_root: &Path,
    relative: &Path,
    src_meta: &Metadata,
    src_identity: Option<&FileIdentity>,
    mode: TransferMode,
) -> Result<EntryOutcome, String> {
    let mut dst_path = dst_root.join(relative);
    let mut approved_replace = false;
    let mut approved_dst_identity: Option<FileIdentity> = None;

    if let Some((scope, allow_replace, allow_apply_to_all)) =
        classify_file_conflict(source, &dst_path, src_identity)
    {
        let decision = engine.ask_prompt(TransferPrompt::FileConflict {
            source: source.to_path_buf(),
            destination: dst_path.clone(),
            scope,
            allow_replace,
            allow_apply_to_all,
        });
        match decision.action {
            PromptDecisionAction::Cancel => return Ok(EntryOutcome::Aborted),
            PromptDecisionAction::Skip => {
                engine.progress.record_logical_bytes(src_meta.len());
                engine.progress.record_item_done();
                return Ok(EntryOutcome::Skipped);
            }
            PromptDecisionAction::KeepBoth => {
                dst_path = next_available_path(&dst_path)?;
            }
            PromptDecisionAction::Replace if allow_replace => {
                approved_replace = true;
                approved_dst_identity = fs::symlink_metadata(&dst_path)
                    .ok()
                    .and_then(|m| FileIdentity::from_path(&dst_path, &m));
            }
            _ => {
                engine.progress.record_logical_bytes(src_meta.len());
                engine.progress.record_item_done();
                return Ok(EntryOutcome::Skipped);
            }
        }
    }

    if mode == TransferMode::Move {
        let rename_attempt = if approved_replace {
            rename_replace_approved(source, &dst_path)
        } else {
            rename_exclusive(source, &dst_path)
        };
        match rename_attempt {
            Ok(()) => {
                if let Some(parent) = dst_path.parent() {
                    engine.track_modified(parent.to_path_buf());
                }
                engine.track_removed(source.to_path_buf());
                engine.progress.record_logical_bytes(src_meta.len());
                engine.progress.record_item_done();
                engine.emit_progress();
                return Ok(EntryOutcome::Completed);
            }
            Err(e) if is_cross_device_error(&e) => {}
            Err(e) if !approved_replace && e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(format!("移動できませんでした: {}: {e}", source.display()));
            }
        }
    }

    // Stage 1: Copy data into a unique staging file inside destination's parent directory.
    let parent = dst_path
        .parent()
        .ok_or_else(|| "保存先の親フォルダーが不正です".to_string())?
        .to_path_buf();
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging_path = unique_staging_path(&parent, seq);
    let mut guard = StagingGuard::new(staging_path);

    if let Err(err) = copy_regular_file_to_staging(
        source,
        guard.path(),
        src_meta,
        engine.gate,
        &engine.progress,
    ) {
        if engine.gate.is_cancelled() || err.kind() == io::ErrorKind::Interrupted {
            return Ok(EntryOutcome::Aborted);
        }
        return Err(format!("コピーに失敗しました: {}: {err}", source.display()));
    }

    if !engine.gate.check_or_wait() {
        return Ok(EntryOutcome::Aborted);
    }

    // Stage 2: Publish staging file (exclusive by default; re-check type/identity before replace).
    loop {
        if approved_replace {
            // Re-verify destination did not change to a directory or different object during copy.
            if let Ok(meta) = fs::symlink_metadata(&dst_path) {
                let dst_is_link = is_link(&dst_path, &meta).unwrap_or(false);
                if meta.is_dir() && !dst_is_link {
                    return Err(format!(
                        "保存先がフォルダーに変更されたため置換を中止しました: {}",
                        dst_path.display()
                    ));
                }
                if let Some(expected_dst) = &approved_dst_identity
                    && let Some(cur_dst) = FileIdentity::from_path(&dst_path, &meta)
                    && cur_dst != *expected_dst
                {
                    approved_replace = false;
                    approved_dst_identity = None;
                    // Fall through to re-prompt via exclusive rename / conflict check.
                    continue;
                }
            }
        }

        let publish_res = if approved_replace {
            rename_replace_approved(guard.path(), &dst_path)
        } else {
            rename_exclusive(guard.path(), &dst_path)
        };
        match publish_res {
            Ok(()) => {
                guard.disarm();
                engine.track_modified(parent.to_path_buf());
                break;
            }
            Err(e) if !approved_replace && e.kind() == io::ErrorKind::AlreadyExists => {
                let (scope, allow_replace, allow_apply_to_all) = classify_file_conflict(
                    source,
                    &dst_path,
                    src_identity,
                )
                .unwrap_or((ConflictScope::FileOverwrite, true, true));
                let decision = engine.ask_prompt(TransferPrompt::FileConflict {
                    source: source.to_path_buf(),
                    destination: dst_path.clone(),
                    scope,
                    allow_replace,
                    allow_apply_to_all,
                });
                match decision.action {
                    PromptDecisionAction::Cancel => return Ok(EntryOutcome::Aborted),
                    PromptDecisionAction::Skip => {
                        engine.progress.record_item_done();
                        return Ok(EntryOutcome::Skipped);
                    }
                    PromptDecisionAction::KeepBoth => {
                        dst_path = next_available_path(&dst_path)?;
                    }
                    PromptDecisionAction::Replace if allow_replace => {
                        approved_replace = true;
                        approved_dst_identity = fs::symlink_metadata(&dst_path)
                            .ok()
                            .and_then(|m| FileIdentity::from_path(&dst_path, &m));
                    }
                    _ => {
                        engine.progress.record_item_done();
                        return Ok(EntryOutcome::Skipped);
                    }
                }
            }
            Err(e) => {
                return Err(format!(
                    "保存先への確定に失敗しました: {}: {e}",
                    dst_path.display()
                ));
            }
        }
    }

    // Stage 3: For cross-volume Move, verify source identity & unmodified state before unlinking.
    let mut source_removed = true;
    if mode == TransferMode::Move {
        source_removed = verify_and_remove_source_entry(engine, source, src_identity);
    }

    engine.progress.record_item_done();
    engine.emit_progress();
    Ok(if source_removed {
        EntryOutcome::Completed
    } else {
        EntryOutcome::Skipped
    })
}

fn create_unique_dir(
    original_dst: &Path,
    relative: &Path,
    dst_root: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let parent = original_dst
        .parent()
        .ok_or_else(|| "保存先の親フォルダーが不正です".to_string())?;
    let name = original_dst
        .file_name()
        .ok_or_else(|| "フォルダー名を取得できません".to_string())?;
    for n in 2..=MAX_KEEP_BOTH_ATTEMPTS {
        let candidate_name = numbered_os_name(name, n);
        let candidate = parent.join(&candidate_name);
        match fs::create_dir(&candidate) {
            Ok(()) => {
                ensure_writable_dir(&candidate);
                let new_rel = match relative.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.join(&candidate_name),
                    _ => PathBuf::from(&candidate_name),
                };
                return Ok((
                    new_rel,
                    dst_root
                        .join(&candidate_name)
                        .with_file_name(&candidate_name)
                        .parent()
                        .map(|_| candidate.clone())
                        .unwrap_or(candidate),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("フォルダーを作成できません: {e}")),
        }
    }
    Err("別名フォルダーの候補名を確保できませんでした".into())
}

#[allow(clippy::too_many_arguments)]
fn transfer_directory<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    dst_root: &Path,
    relative: &Path,
    src_meta: &Metadata,
    src_identity: Option<&FileIdentity>,
    mode: TransferMode,
    depth: usize,
) -> Result<EntryOutcome, String> {
    let mut dst_rel = relative.to_path_buf();
    let mut dst_path = dst_root.join(&dst_rel);
    let mut created_new_dir = false;

    match fs::symlink_metadata(&dst_path) {
        Ok(existing_meta) => {
            let existing_is_link = is_link(&dst_path, &existing_meta)
                .map_err(|e| format!("宛先の確認に失敗しました: {e}"))?;
            if existing_is_link {
                let decision = engine.ask_prompt(TransferPrompt::LinkBoundary {
                    item: dst_path.clone(),
                    message: "保存先に同名のリンクが存在するため統合できません".into(),
                });
                if decision.action == PromptDecisionAction::Cancel {
                    return Ok(EntryOutcome::Aborted);
                }
                engine.record_issue(
                    Some(source.to_path_buf()),
                    "保存先に同名のリンクが存在するためスキップしました",
                );
                let (skip_items, skip_bytes) = count_subtree(source, engine.gate);
                engine.progress.record_logical_bytes(skip_bytes);
                engine.progress.record_items_done(skip_items);
                return Ok(EntryOutcome::Skipped);
            }
            if existing_meta.is_dir() {
                let same = is_same_object(src_identity, &dst_path);
                let decision = engine.ask_prompt(TransferPrompt::FileConflict {
                    source: source.to_path_buf(),
                    destination: dst_path.clone(),
                    scope: ConflictScope::DirectoryMerge,
                    allow_replace: !same,
                    allow_apply_to_all: !same,
                });
                match decision.action {
                    PromptDecisionAction::Cancel => return Ok(EntryOutcome::Aborted),
                    PromptDecisionAction::Skip => {
                        let (skip_items, skip_bytes) = count_subtree(source, engine.gate);
                        engine.progress.record_logical_bytes(skip_bytes);
                        engine.progress.record_items_done(skip_items);
                        return Ok(EntryOutcome::Skipped);
                    }
                    PromptDecisionAction::KeepBoth => {
                        let (new_rel, new_path) = create_unique_dir(&dst_path, relative, dst_root)?;
                        dst_rel = new_rel;
                        dst_path = new_path;
                        created_new_dir = true;
                    }
                    PromptDecisionAction::Replace if !same => {
                        // Merge into existing directory; created_new_dir remains false.
                    }
                    _ => {
                        let (skip_items, skip_bytes) = count_subtree(source, engine.gate);
                        engine.progress.record_logical_bytes(skip_bytes);
                        engine.progress.record_items_done(skip_items);
                        return Ok(EntryOutcome::Skipped);
                    }
                }
            } else {
                let decision = engine.ask_prompt(TransferPrompt::FileConflict {
                    source: source.to_path_buf(),
                    destination: dst_path.clone(),
                    scope: ConflictScope::TypeMismatch,
                    allow_replace: false,
                    allow_apply_to_all: true,
                });
                match decision.action {
                    PromptDecisionAction::Cancel => return Ok(EntryOutcome::Aborted),
                    PromptDecisionAction::KeepBoth => {
                        let (new_rel, new_path) = create_unique_dir(&dst_path, relative, dst_root)?;
                        dst_rel = new_rel;
                        dst_path = new_path;
                        created_new_dir = true;
                    }
                    _ => {
                        let (skip_items, skip_bytes) = count_subtree(source, engine.gate);
                        engine.progress.record_logical_bytes(skip_bytes);
                        engine.progress.record_items_done(skip_items);
                        return Ok(EntryOutcome::Skipped);
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&dst_path).map_err(|e| format!("フォルダーを作成できません: {e}"))?;
            ensure_writable_dir(&dst_path);
            created_new_dir = true;
        }
        Err(e) => {
            return Err(format!(
                "保存先の確認に失敗しました: {}: {e}",
                dst_path.display()
            ));
        }
    }

    if let Some(parent) = dst_path.parent() {
        engine.track_modified(parent.to_path_buf());
    }
    engine.track_modified(dst_path.clone());

    let read_dir = fs::read_dir(source)
        .map_err(|e| format!("フォルダーを開けません: {}: {e}", source.display()))?;

    let mut enumeration_succeeded = true;
    let mut all_children_completed = true;

    for entry in read_dir {
        if !engine.gate.check_or_wait() {
            if created_new_dir {
                finalize_new_directory(&dst_path, src_meta);
            }
            return Ok(EntryOutcome::Aborted);
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                enumeration_succeeded = false;
                all_children_completed = false;
                engine.record_issue(
                    Some(source.to_path_buf()),
                    format!("フォルダー内の項目を読み取れません: {e}"),
                );
                continue;
            }
        };
        let child_src = entry.path();
        let child_name = entry.file_name();
        let child_rel = dst_rel.join(&child_name);

        if let Err(err) = check_parent_link_boundary(dst_root, &child_rel) {
            all_children_completed = false;
            let decision = engine.ask_prompt(TransferPrompt::LinkBoundary {
                item: dst_root.join(&child_rel),
                message: err.to_string(),
            });
            if decision.action == PromptDecisionAction::Cancel {
                if created_new_dir {
                    finalize_new_directory(&dst_path, src_meta);
                }
                return Ok(EntryOutcome::Aborted);
            }
            engine.record_issue(Some(child_src), err.to_string());
            continue;
        }

        match transfer_entry(engine, &child_src, dst_root, &child_rel, mode, depth + 1) {
            Ok(EntryOutcome::Completed) => {}
            Ok(EntryOutcome::Skipped) => {
                all_children_completed = false;
            }
            Ok(EntryOutcome::Aborted) => {
                if created_new_dir {
                    finalize_new_directory(&dst_path, src_meta);
                }
                return Ok(EntryOutcome::Aborted);
            }
            Err(err) => {
                all_children_completed = false;
                engine.record_issue(Some(child_src), err);
            }
        }
    }

    // Post-order finalization: ONLY restore mtime/readonly on directories newly created by this job.
    if created_new_dir {
        finalize_new_directory(&dst_path, src_meta);
    }

    // Stage 4: For cross-volume Move, verify source directory identity before removing empty dir.
    let mut source_dir_removed = true;
    if mode == TransferMode::Move && enumeration_succeeded && all_children_completed {
        let same_dir = match (src_identity, fs::symlink_metadata(source)) {
            (Some(expected), Ok(cur_meta)) => FileIdentity::from_path(source, &cur_meta)
                .is_some_and(|cur| expected.same_object(&cur) && cur.is_dir && !cur.is_symlink),
            _ => false,
        };
        if !same_dir {
            source_dir_removed = false;
            engine.record_issue(
                Some(source.to_path_buf()),
                "移動元フォルダーが差し替えられたため、元フォルダーを保持しました",
            );
        } else {
            match remove_empty_dir(source) {
                Ok(()) => {
                    engine.track_removed(source.to_path_buf());
                }
                Err(e) => {
                    source_dir_removed = false;
                    engine.record_issue(
                        Some(source.to_path_buf()),
                        format!(
                            "コピー先は完了しましたが、元の空フォルダーを削除できませんでした: {e}"
                        ),
                    );
                }
            }
        }
    } else if mode == TransferMode::Move {
        source_dir_removed = false;
    }

    engine.progress.record_item_done();
    engine.emit_progress();
    Ok(
        if all_children_completed && enumeration_succeeded && source_dir_removed {
            EntryOutcome::Completed
        } else {
            EntryOutcome::Skipped
        },
    )
}

/// Stage 3 of cross-volume Move: verify source entry identity and mtime/length did not change
/// during copy before removing the source entry. Returns `true` only if source was removed.
fn verify_and_remove_source_entry<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    expected: Option<&FileIdentity>,
) -> bool {
    let Some(expected) = expected else {
        engine.record_issue(
            Some(source.to_path_buf()),
            "移動元の同一性を確認できないため、元ファイルを保持しました",
        );
        return false;
    };
    let current_meta = match fs::symlink_metadata(source) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
        Err(e) => {
            engine.record_issue(
                Some(source.to_path_buf()),
                format!("移動元の確認に失敗したため元ファイルを残しました: {e}"),
            );
            return false;
        }
    };
    let Some(current) = FileIdentity::from_path(source, &current_meta) else {
        engine.record_issue(
            Some(source.to_path_buf()),
            "移動元の同一性を再確認できないため、元ファイルを保持しました",
        );
        return false;
    };
    if !expected.verified_unchanged(&current) {
        engine.record_issue(
            Some(source.to_path_buf()),
            "コピー中に移動元が変更または差し替えられたため、元ファイルを保持しました",
        );
        return false;
    }
    match remove_file_or_link(source) {
        Ok(()) => {
            engine.track_removed(source.to_path_buf());
            true
        }
        Err(e) => {
            engine.record_issue(
                Some(source.to_path_buf()),
                format!("保存先は完了しましたが、移動元を削除できませんでした: {e}"),
            );
            false
        }
    }
}

/// Permanently deletes `paths` without following symlinks/junctions and without crossing
/// mount boundaries on Unix filesystems. Rejects root paths.
pub fn run_permanent_delete<O: TransferObserver>(
    paths: &[PathBuf],
    gate: &ControlGate,
    observer: &mut O,
) -> Result<TransferSummary, String> {
    if paths.is_empty() {
        return Err("削除する項目がありません".into());
    }
    for path in paths {
        if !path.is_absolute() || path.parent().is_none() || path.file_name().is_none() {
            return Err(format!(
                "ドライブやルートフォルダーは削除できません: {}",
                path.display()
            ));
        }
    }

    let mut engine = Engine::new(gate, observer);
    if !engine.gate.check_or_wait() {
        return Ok(engine.finish(true));
    }
    engine.progress.set_totals(paths.len() as u64, 0, true);
    engine.emit_progress();

    let mut aborted = false;
    for path in paths {
        if !engine.gate.check_or_wait() {
            aborted = true;
            break;
        }
        engine
            .progress
            .set_current_item(Some(path.to_string_lossy().into_owned()));
        engine.emit_progress();

        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                engine.progress.record_item_done();
                continue;
            }
            Err(e) => {
                engine.record_issue(Some(path.clone()), format!("項目を確認できません: {e}"));
                engine.progress.record_item_done();
                continue;
            }
        };
        let link = match is_link(path, &meta) {
            Ok(l) => l,
            Err(e) => {
                engine.record_issue(
                    Some(path.clone()),
                    format!("項目の種類を確認できません: {e}"),
                );
                engine.progress.record_item_done();
                continue;
            }
        };

        if link || !meta.is_dir() {
            match remove_file_or_link(path) {
                Ok(()) => engine.track_removed(path.clone()),
                Err(e) => engine.record_issue(Some(path.clone()), format!("削除できません: {e}")),
            }
            engine.progress.record_item_done();
            engine.emit_progress();
            continue;
        }

        #[cfg(unix)]
        {
            let mut local_issues = Vec::new();
            let outcome = platform::unix_delete_dir_fd_based(
                path,
                engine.gate,
                MAX_DIR_DEPTH,
                &mut |p, msg| local_issues.push((p, msg)),
            );
            for (p, msg) in local_issues {
                engine.record_issue(Some(p), msg);
            }
            match outcome {
                platform::UnixDeleteOutcome::Removed => engine.track_removed(path.clone()),
                platform::UnixDeleteOutcome::RetainedWithIssues => {}
                platform::UnixDeleteOutcome::Aborted => {
                    aborted = true;
                    break;
                }
            }
        }
        #[cfg(not(unix))]
        {
            match delete_dir_recursive_windows(&mut engine, path, 0) {
                DeleteDirOutcome::Removed => engine.track_removed(path.clone()),
                DeleteDirOutcome::RetainedWithIssues => {}
                DeleteDirOutcome::Aborted => {
                    aborted = true;
                    break;
                }
            }
        }
        engine.progress.record_item_done();
        engine.emit_progress();
    }

    Ok(engine.finish(aborted))
}

#[cfg(not(unix))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeleteDirOutcome {
    Removed,
    RetainedWithIssues,
    Aborted,
}

#[cfg(not(unix))]
fn delete_dir_recursive_windows<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    dir: &Path,
    depth: usize,
) -> DeleteDirOutcome {
    if !engine.gate.check_or_wait() {
        return DeleteDirOutcome::Aborted;
    }
    if depth > MAX_DIR_DEPTH {
        engine.record_issue(Some(dir.to_path_buf()), "フォルダーの階層が深すぎます");
        return DeleteDirOutcome::RetainedWithIssues;
    }
    ensure_writable_dir(dir);
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            engine.record_issue(
                Some(dir.to_path_buf()),
                format!("フォルダーを開けません: {e}"),
            );
            return DeleteDirOutcome::RetainedWithIssues;
        }
    };
    let mut had_error = false;
    for entry in entries {
        if !engine.gate.check_or_wait() {
            return DeleteDirOutcome::Aborted;
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                had_error = true;
                engine.record_issue(
                    Some(dir.to_path_buf()),
                    format!("フォルダー内の項目を読み取れません: {e}"),
                );
                continue;
            }
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                had_error = true;
                engine.record_issue(Some(path), format!("項目を確認できません: {e}"));
                continue;
            }
        };
        let link = match is_link(&path, &meta) {
            Ok(l) => l,
            Err(e) => {
                had_error = true;
                engine.record_issue(Some(path), format!("項目の種類を確認できません: {e}"));
                continue;
            }
        };
        if link || !meta.is_dir() {
            if let Err(e) = remove_file_or_link(&path) {
                had_error = true;
                engine.record_issue(Some(path), format!("削除できません: {e}"));
            }
            continue;
        }
        match delete_dir_recursive_windows(engine, &path, depth + 1) {
            DeleteDirOutcome::Removed => {}
            DeleteDirOutcome::RetainedWithIssues => had_error = true,
            DeleteDirOutcome::Aborted => return DeleteDirOutcome::Aborted,
        }
    }

    if had_error {
        return DeleteDirOutcome::RetainedWithIssues;
    }
    match remove_empty_dir(dir) {
        Ok(()) => DeleteDirOutcome::Removed,
        Err(e) => {
            engine.record_issue(
                Some(dir.to_path_buf()),
                format!("フォルダーを削除できません: {e}"),
            );
            DeleteDirOutcome::RetainedWithIssues
        }
    }
}

fn next_available_path(original: &Path) -> Result<PathBuf, String> {
    let parent = original
        .parent()
        .ok_or_else(|| "保存先の親フォルダーが不正です".to_string())?;
    let name = original
        .file_name()
        .ok_or_else(|| "ファイル名を取得できません".to_string())?;
    for n in 2..=MAX_KEEP_BOTH_ATTEMPTS {
        let candidate = parent.join(numbered_os_name(name, n));
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Ok(_) => continue,
            Err(e) => return Err(format!("候補名の確認に失敗しました: {e}")),
        }
    }
    Err("別名保存の候補名を確保できませんでした".into())
}

fn numbered_os_name(name: &OsStr, n: u32) -> OsString {
    if let Some(s) = name.to_str() {
        let (stem, ext) = split_stem_ext(s);
        return OsString::from(format!("{stem} ({n}){ext}"));
    }
    let mut out = name.to_os_string();
    out.push(format!(" ({n})"));
    out
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    if let Some(dot) = name.rfind('.')
        && dot > 0
    {
        (&name[..dot], &name[dot..])
    } else {
        (name, "")
    }
}

fn count_subtree(root: &Path, gate: &ControlGate) -> (u64, u64) {
    let mut items = 0u64;
    let mut bytes = 0u64;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((path, depth)) = stack.pop() {
        if gate.is_cancelled() || depth > MAX_DIR_DEPTH || items >= 50_000 {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        items += 1;
        if is_link(&path, &meta).unwrap_or(true) {
            continue;
        }
        if meta.is_file() {
            bytes = bytes.saturating_add(meta.len());
        } else if meta.is_dir()
            && let Ok(entries) = fs::read_dir(&path)
        {
            for entry in entries.flatten() {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    (items, bytes)
}

fn prescan_items(items: &[TransferItem], gate: &ControlGate) -> (u64, u64, bool) {
    const MAX_PRESCAN_ENTRIES: u64 = 50_000;
    let mut total_items = 0u64;
    let mut total_bytes = 0u64;
    let mut complete = true;
    let mut stack: Vec<(PathBuf, usize)> =
        items.iter().rev().map(|i| (i.source.clone(), 0)).collect();

    while let Some((path, depth)) = stack.pop() {
        if gate.is_cancelled() {
            return (total_items, total_bytes, false);
        }
        if total_items >= MAX_PRESCAN_ENTRIES || depth > MAX_DIR_DEPTH {
            complete = false;
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            complete = false;
            continue;
        };
        total_items += 1;
        let link = is_link(&path, &meta).unwrap_or(true);
        if link {
            continue;
        }
        if meta.is_file() {
            total_bytes = total_bytes.saturating_add(meta.len());
        } else if meta.is_dir() {
            match fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        stack.push((entry.path(), depth + 1));
                    }
                }
                Err(_) => {
                    complete = false;
                }
            }
        }
    }
    (total_items, total_bytes, complete)
}
