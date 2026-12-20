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
    is_cross_device_error, is_link, is_mount_point, remove_empty_dir, remove_file_or_link,
    rename_exclusive, rename_replace_approved, sync_parent_dir, unique_staging_path,
};
use progress::{ProgressSnapshot, ProgressTracker};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

const MAX_KEEP_BOTH_ATTEMPTS: u32 = 10_000;
const MAX_DIR_DEPTH: usize = 512;
const MAX_TRACKED_PATHS: usize = 256;
const MAX_ISSUES: usize = 256;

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
    issue_overflow: bool,
    any_move_skipped: bool,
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
            issue_overflow: false,
            any_move_skipped: false,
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
        if self.issues.len() < MAX_ISSUES {
            self.issues.push(issue);
        } else {
            self.issue_overflow = true;
        }
    }

    fn record_move_skipped(&mut self, source: &Path) {
        self.any_move_skipped = true;
        self.record_issue(
            Some(source.to_path_buf()),
            "競合のため移動をスキップしました",
        );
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
        let _wait_guard = self.gate.enter_prompt_wait();
        let observer = &mut *self.observer;
        self.arbiter.resolve(prompt, |p| observer.on_prompt(p))
    }

    fn finish(mut self, aborted: bool) -> TransferSummary {
        self.emit_progress();
        let status = if aborted || self.gate.is_cancelled() {
            TransferStatus::Aborted
        } else if !self.issues.is_empty() || self.issue_overflow || self.any_move_skipped {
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

    // Avoid full recursive prescan when every item is a Move (same-volume rename is O(1)).
    let all_moves = items.iter().all(|item| item.mode == TransferMode::Move);
    if all_moves {
        engine
            .progress
            .set_item_totals_only(items.len() as u64, false);
        engine.emit_progress();
    } else {
        let (total_items, total_bytes, totals_complete) = prescan_items(items, &mut engine);
        if gate.is_cancelled() {
            return Ok(engine.finish(true));
        }
        engine
            .progress
            .set_totals(total_items, total_bytes, totals_complete);
        engine.emit_progress();
    }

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
            if decision.action == PromptDecisionAction::Cancel || !engine.gate.check_or_wait() {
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

    engine
        .progress
        .set_hydrating_cloud(is_cloud_placeholder(&src_meta));

    let dst_path = dst_root.join(relative);
    engine
        .progress
        .set_current_item(Some(source.to_string_lossy().into_owned()));
    engine.emit_progress();

    // Fast path for Move: try exclusive atomic rename first (same volume, O(1)).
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
                if src_meta.is_file() && !src_is_link {
                    engine.progress.record_logical_bytes(src_meta.len());
                }
                engine.progress.record_item_done();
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

    if !src_is_link && src_meta.is_dir() {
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

    let kind = if src_is_link {
        FileKind::Symlink
    } else if src_meta.is_file() {
        FileKind::Regular(&src_meta)
    } else {
        return Err(format!(
            "通常のファイルまたはフォルダーではありません: {}",
            source.display()
        ));
    };
    transfer_file(engine, source, &dst_path, kind, src_identity.as_ref(), mode)
}

enum FileKind<'a> {
    Regular(&'a Metadata),
    Symlink,
}

impl FileKind<'_> {
    fn logical_bytes(&self) -> u64 {
        match self {
            Self::Regular(meta) => meta.len(),
            Self::Symlink => 0,
        }
    }

    fn stage<O: TransferObserver>(
        &self,
        engine: &mut Engine<'_, O>,
        source: &Path,
        parent: &Path,
        durable_sync: bool,
    ) -> io::Result<StagingGuard> {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut guard = StagingGuard::unarmed(unique_staging_path(parent, seq));
        match self {
            Self::Symlink => {
                copy_symlink(source, guard.path())?;
                guard.arm();
            }
            Self::Regular(meta) => {
                let gate = engine.gate;
                let progress = &engine.progress;
                let observer = &mut *engine.observer;
                copy_regular_file_to_staging(
                    source,
                    &mut guard,
                    meta,
                    durable_sync,
                    gate,
                    progress,
                    &mut || observer.on_progress(progress.snapshot(gate.active_elapsed())),
                )?;
            }
        }
        Ok(guard)
    }
}

enum FileAction {
    Exclusive,
    KeepBoth(PathBuf),
    Replace(FileIdentity),
    Skip,
    Cancel,
}

fn file_action<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    destination: &Path,
    src_identity: Option<&FileIdentity>,
    require_fresh_approval: bool,
) -> Result<FileAction, String> {
    let meta = match fs::symlink_metadata(destination) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FileAction::Exclusive),
        Err(e) => {
            return Err(format!(
                "保存先の確認に失敗しました: {}: {e}",
                destination.display()
            ));
        }
    };
    let is_directory = meta.is_dir()
        && !is_link(destination, &meta).map_err(|e| format!("宛先の確認に失敗しました: {e}"))?;
    // Capture the identity before waiting for the prompt. An unidentifiable
    // target can still be skipped or kept alongside the new file.
    let replace_target = FileIdentity::from_path(destination, &meta)
        .filter(|dst| !is_directory && src_identity.is_some_and(|src| !src.same_object(dst)));
    let decision = engine.ask_prompt(TransferPrompt::FileConflict {
        source: source.to_path_buf(),
        destination: destination.to_path_buf(),
        scope: if is_directory {
            ConflictScope::TypeMismatch
        } else {
            ConflictScope::FileOverwrite
        },
        allow_replace: replace_target.is_some(),
        allow_apply_to_all: !require_fresh_approval && (is_directory || replace_target.is_some()),
    });
    if decision.action == PromptDecisionAction::Cancel || !engine.gate.check_or_wait() {
        return Ok(FileAction::Cancel);
    }
    Ok(match decision.action {
        PromptDecisionAction::KeepBoth => FileAction::KeepBoth(next_available_path(destination)?),
        PromptDecisionAction::Replace => {
            replace_target.map_or(FileAction::Skip, FileAction::Replace)
        }
        _ => FileAction::Skip,
    })
}

/// A direct move and a staged copy use the same publication rules. Keep the
/// owned staging file through late conflicts so retries never copy data twice.
fn transfer_file<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    source: &Path,
    destination: &Path,
    kind: FileKind<'_>,
    src_identity: Option<&FileIdentity>,
    mode: TransferMode,
) -> Result<EntryOutcome, String> {
    let parent = destination
        .parent()
        .ok_or("保存先の親フォルダーが不正です")?;
    let moving = mode == TransferMode::Move;
    let mut need_copy = !moving;
    let mut staged = None;
    let mut action = file_action(engine, source, destination, src_identity, false)?;

    loop {
        let (target, approved) = match &action {
            FileAction::Cancel => return Ok(EntryOutcome::Aborted),
            FileAction::Skip => {
                if moving {
                    engine.record_move_skipped(source);
                }
                if staged.is_none() {
                    engine.progress.record_logical_bytes(kind.logical_bytes());
                }
                engine.progress.record_item_done();
                return Ok(EntryOutcome::Skipped);
            }
            FileAction::Exclusive => (destination, None),
            FileAction::KeepBoth(path) => (path.as_path(), None),
            FileAction::Replace(identity) => (destination, Some(identity)),
        };

        if !engine.gate.check_or_wait() {
            return Ok(EntryOutcome::Aborted);
        }
        if need_copy && staged.is_none() {
            staged = Some(match kind.stage(engine, source, parent, moving) {
                Ok(guard) => guard,
                Err(e) if engine.gate.is_cancelled() || e.kind() == io::ErrorKind::Interrupted => {
                    return Ok(EntryOutcome::Aborted);
                }
                Err(e) => return Err(format!("コピーに失敗しました: {}: {e}", source.display())),
            });
            continue;
        }

        let from = staged.as_ref().map_or(source, StagingGuard::path);
        let result = if let Some(expected) = approved {
            let current = fs::symlink_metadata(target)
                .ok()
                .and_then(|meta| FileIdentity::from_path(target, &meta));
            if current.as_ref() != Some(expected) {
                // A previous Replace All must not authorize a swapped target.
                // If it disappeared, return to exclusive publication.
                action = file_action(engine, source, destination, src_identity, true)?;
                continue;
            }
            rename_replace_approved(from, target)
        } else {
            rename_exclusive(from, target)
        };
        match result {
            Ok(()) => break,
            Err(e) if staged.is_none() && is_cross_device_error(&e) => need_copy = true,
            Err(e) if approved.is_none() && e.kind() == io::ErrorKind::AlreadyExists => {
                action = if matches!(action, FileAction::KeepBoth(_)) {
                    FileAction::KeepBoth(next_available_path(destination)?)
                } else {
                    file_action(engine, source, destination, src_identity, true)?
                };
            }
            Err(e) => {
                return Err(format!(
                    "保存先への確定に失敗しました: {}: {e}",
                    target.display()
                ));
            }
        }
    }

    engine.track_modified(parent.to_path_buf());
    let mut outcome = EntryOutcome::Completed;
    if let Some(mut guard) = staged {
        guard.disarm();
        if moving {
            sync_parent_dir(parent);
            if !engine.gate.check_or_wait() {
                return Ok(EntryOutcome::Aborted);
            }
            if !verify_and_remove_source_entry(engine, source, src_identity) {
                outcome = EntryOutcome::Skipped;
            }
        }
    } else {
        engine.track_removed(source.to_path_buf());
        engine.progress.record_logical_bytes(kind.logical_bytes());
    }
    engine.progress.record_item_done();
    engine.emit_progress();
    Ok(outcome)
}

fn create_unique_dir(original_dst: &Path, relative: &Path) -> Result<(PathBuf, PathBuf), String> {
    let parent = original_dst
        .parent()
        .ok_or_else(|| "保存先の親フォルダーが不正です".to_string())?;
    let name = original_dst
        .file_name()
        .ok_or_else(|| "フォルダー名を取得できません".to_string())?;
    for n in 2..=MAX_KEEP_BOTH_ATTEMPTS {
        let candidate_name = numbered_os_name(name, n);
        let candidate = parent.join(&candidate_name);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&candidate) {
            Ok(()) => {
                ensure_writable_dir(&candidate);
                let new_rel = match relative.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.join(&candidate_name),
                    _ => PathBuf::from(&candidate_name),
                };
                return Ok((new_rel, candidate));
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
                if decision.action == PromptDecisionAction::Cancel || !engine.gate.check_or_wait() {
                    return Ok(EntryOutcome::Aborted);
                }
                engine.record_issue(
                    Some(source.to_path_buf()),
                    "保存先に同名のリンクが存在するためスキップしました",
                );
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
                if decision.action == PromptDecisionAction::Cancel || !engine.gate.check_or_wait() {
                    return Ok(EntryOutcome::Aborted);
                }
                match decision.action {
                    PromptDecisionAction::Skip => {
                        if mode == TransferMode::Move {
                            engine.record_move_skipped(source);
                        }
                        let (skip_items, skip_bytes) = count_subtree(source, engine.gate);
                        engine.progress.record_logical_bytes(skip_bytes);
                        engine.progress.record_items_done(skip_items);
                        return Ok(EntryOutcome::Skipped);
                    }
                    PromptDecisionAction::KeepBoth => {
                        let (new_rel, new_path) = create_unique_dir(&dst_path, relative)?;
                        dst_rel = new_rel;
                        dst_path = new_path;
                        created_new_dir = true;
                    }
                    PromptDecisionAction::Replace if !same => {
                        // Merge into existing directory; created_new_dir remains false.
                    }
                    _ => {
                        if mode == TransferMode::Move {
                            engine.record_move_skipped(source);
                        }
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
                if decision.action == PromptDecisionAction::Cancel || !engine.gate.check_or_wait() {
                    return Ok(EntryOutcome::Aborted);
                }
                match decision.action {
                    PromptDecisionAction::KeepBoth => {
                        let (new_rel, new_path) = create_unique_dir(&dst_path, relative)?;
                        dst_rel = new_rel;
                        dst_path = new_path;
                        created_new_dir = true;
                    }
                    _ => {
                        if mode == TransferMode::Move {
                            engine.record_move_skipped(source);
                        }
                        let (skip_items, skip_bytes) = count_subtree(source, engine.gate);
                        engine.progress.record_logical_bytes(skip_bytes);
                        engine.progress.record_items_done(skip_items);
                        return Ok(EntryOutcome::Skipped);
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !engine.gate.check_or_wait() {
                return Ok(EntryOutcome::Aborted);
            }
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&dst_path)
                .map_err(|e| format!("フォルダーを作成できません: {e}"))?;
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

    // Re-verify source directory identity right before enumerating children so a swap to a
    // symlink during a merge prompt can never trick us into reading/moving another directory.
    if let Some(expected) = src_identity {
        let cur_meta = fs::symlink_metadata(source).map_err(|e| {
            format!(
                "転送元フォルダーを再確認できません: {}: {e}",
                source.display()
            )
        })?;
        let cur_is_link = is_link(source, &cur_meta).unwrap_or(true);
        let cur_id = FileIdentity::from_path(source, &cur_meta);
        if cur_is_link || !cur_id.is_some_and(|cur| expected.same_object(&cur) && cur.is_dir) {
            return Err(format!(
                "確認中に転送元フォルダーが差し替えられたため中止しました: {}",
                source.display()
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
            if decision.action == PromptDecisionAction::Cancel || !engine.gate.check_or_wait() {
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
        if !engine.gate.check_or_wait() {
            return Ok(EntryOutcome::Aborted);
        }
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
/// mount boundaries. Rejects filesystem roots and mounted volume roots.
pub fn run_permanent_delete<O: TransferObserver>(
    paths: &[PathBuf],
    gate: &ControlGate,
    observer: &mut O,
) -> Result<TransferSummary, String> {
    if paths.is_empty() {
        return Err("削除する項目がありません".into());
    }
    for path in paths {
        if !path.is_absolute()
            || path.parent().is_none()
            || path.file_name().is_none()
            || is_mount_point(path)
        {
            return Err(format!(
                "ドライブやマウント済みボリューム全体は削除できません: {}",
                path.display()
            ));
        }
    }

    let mut engine = Engine::new(gate, observer);
    if !engine.gate.check_or_wait() {
        return Ok(engine.finish(true));
    }
    // Keep bytes_total as Unknown so progress UI displays item counts instead of "0 B / 0 B".
    engine
        .progress
        .set_item_totals_only(paths.len() as u64, true);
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
            let outcome = platform::unix_delete_dir_fd_based(path, engine.gate, &mut |p, msg| {
                if local_issues.len() < MAX_ISSUES {
                    local_issues.push((p, msg));
                }
            });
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
            let expected_id = FileIdentity::from_path(path, &meta);
            match delete_dir_recursive_windows(&mut engine, path, expected_id.as_ref(), 0) {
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
enum WindowsDirCheck {
    Valid,
    Gone,
    Compromised,
}

#[cfg(not(unix))]
fn verify_windows_delete_dir<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    dir: &Path,
    expected_id: Option<&FileIdentity>,
) -> WindowsDirCheck {
    let cur_meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return WindowsDirCheck::Gone,
        Err(e) => {
            engine.record_issue(
                Some(dir.to_path_buf()),
                format!("削除対象フォルダーを再確認できません: {e}"),
            );
            return WindowsDirCheck::Compromised;
        }
    };
    let cur_is_link = match is_link(dir, &cur_meta) {
        Ok(l) => l,
        Err(e) => {
            engine.record_issue(
                Some(dir.to_path_buf()),
                format!("削除対象フォルダーの種類を再確認できません: {e}"),
            );
            return WindowsDirCheck::Compromised;
        }
    };
    if cur_is_link || !cur_meta.is_dir() {
        engine.record_issue(
            Some(dir.to_path_buf()),
            "削除中にフォルダーがリンクまたは別項目に差し替えられたため中止しました",
        );
        return WindowsDirCheck::Compromised;
    }
    if let Some(expected) = expected_id {
        let Some(cur_id) = FileIdentity::from_path(dir, &cur_meta) else {
            engine.record_issue(
                Some(dir.to_path_buf()),
                "削除対象フォルダーの同一性を再確認できないため中止しました",
            );
            return WindowsDirCheck::Compromised;
        };
        if !expected.same_object(&cur_id) || !cur_id.is_dir || cur_id.is_symlink {
            engine.record_issue(
                Some(dir.to_path_buf()),
                "削除中にフォルダーが差し替えられたため中止しました",
            );
            return WindowsDirCheck::Compromised;
        }
    }
    WindowsDirCheck::Valid
}

#[cfg(not(unix))]
fn delete_dir_recursive_windows<O: TransferObserver>(
    engine: &mut Engine<'_, O>,
    dir: &Path,
    expected_id: Option<&FileIdentity>,
    depth: usize,
) -> DeleteDirOutcome {
    if !engine.gate.check_or_wait() {
        return DeleteDirOutcome::Aborted;
    }
    match verify_windows_delete_dir(engine, dir, expected_id) {
        WindowsDirCheck::Valid => {}
        WindowsDirCheck::Gone => return DeleteDirOutcome::Removed,
        WindowsDirCheck::Compromised => return DeleteDirOutcome::RetainedWithIssues,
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
        match verify_windows_delete_dir(engine, dir, expected_id) {
            WindowsDirCheck::Valid => {}
            WindowsDirCheck::Gone => return DeleteDirOutcome::Removed,
            WindowsDirCheck::Compromised => return DeleteDirOutcome::RetainedWithIssues,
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
        let child_id = FileIdentity::from_path(&path, &meta);
        match delete_dir_recursive_windows(engine, &path, child_id.as_ref(), depth + 1) {
            DeleteDirOutcome::Removed => {}
            DeleteDirOutcome::RetainedWithIssues => had_error = true,
            DeleteDirOutcome::Aborted => return DeleteDirOutcome::Aborted,
        }
    }

    if had_error {
        return DeleteDirOutcome::RetainedWithIssues;
    }
    match verify_windows_delete_dir(engine, dir, expected_id) {
        WindowsDirCheck::Valid => {}
        WindowsDirCheck::Gone => return DeleteDirOutcome::Removed,
        WindowsDirCheck::Compromised => return DeleteDirOutcome::RetainedWithIssues,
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
    const MAX_STACK: usize = 8_192;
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
                if stack.len() >= MAX_STACK {
                    break;
                }
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    (items, bytes)
}

fn prescan_items<O: TransferObserver>(
    items: &[TransferItem],
    engine: &mut Engine<'_, O>,
) -> (u64, u64, bool) {
    const MAX_PRESCAN_ENTRIES: u64 = 50_000;
    const MAX_STACK: usize = 8_192;
    let mut total_items = 0u64;
    let mut total_bytes = 0u64;
    let mut complete = true;
    let mut last_emit = Instant::now();
    let mut stack: Vec<(PathBuf, usize)> =
        items.iter().rev().map(|i| (i.source.clone(), 0)).collect();

    while let Some((path, depth)) = stack.pop() {
        if !engine.gate.check_or_wait() {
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
        if !link {
            if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
            } else if meta.is_dir() {
                match fs::read_dir(&path) {
                    Ok(entries) => {
                        for entry in entries.flatten() {
                            if stack.len() >= MAX_STACK {
                                complete = false;
                                break;
                            }
                            stack.push((entry.path(), depth + 1));
                        }
                    }
                    Err(_) => {
                        complete = false;
                    }
                }
            }
        }
        if last_emit.elapsed() >= Duration::from_millis(100) {
            engine.progress.set_totals(total_items, total_bytes, false);
            engine.emit_progress();
            last_emit = Instant::now();
        }
    }
    (total_items, total_bytes, complete)
}
