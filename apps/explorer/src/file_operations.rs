//! Native file operations. OperationCenter admits jobs and calls these adapters on workers.
use crate::operation_center::{
    ConflictKind, JobBackend, JobIssue, JobProgress, JobWorker, ProgressMeasure, PromptAction,
    PromptKind, TotalState,
};
use anyhow::Context as _;
use std::path::{Path, PathBuf};

mod group_selected;
pub(crate) use group_selected::GroupSelection;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_io;
#[cfg(windows)]
pub use windows_io::{
    NativeFileDrag, clear_file_clipboard, read_file_clipboard, write_file_clipboard,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferKind {
    Copy,
    Move,
    /// ドロップ時の既定動作。各項目の実ボリュームをワーカーで判定する。
    Automatic,
}

impl TransferKind {
    pub fn from_drop_modifiers(control: bool, shift: bool) -> Self {
        if control {
            Self::Copy
        } else if shift {
            Self::Move
        } else {
            Self::Automatic
        }
    }
}

mod volume;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferOutcome {
    Completed,
    CompletedWithIssues,
    /// Some items may already have changed. Refresh every affected listing.
    Aborted,
}

pub type TransferResult = Result<TransferOutcome, String>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeleteKind {
    Recycle,
    /// Requires explicit confirmation before executing.
    Permanent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct OperationPlan {
    pub backend: JobBackend,
    pub cancellable: bool,
    pub pausable: bool,
}

/// Decides backend and runtime capabilities once at job admission.
pub(crate) fn transfer_plan(use_legacy_os_io: bool) -> OperationPlan {
    if use_legacy_os_io && cfg!(any(windows, target_os = "macos")) {
        OperationPlan {
            backend: JobBackend::OsDelegated,
            cancellable: cfg!(windows),
            pausable: false,
        }
    } else {
        OperationPlan {
            backend: JobBackend::Builtin,
            cancellable: true,
            pausable: true,
        }
    }
}

/// Decides deletion backend and runtime capabilities once at job admission.
/// Recycle always uses OS delegation (Windows 3-layer IFileOperation / macOS NSFileManager).
pub(crate) fn delete_plan(kind: DeleteKind, use_legacy_os_io: bool) -> Option<OperationPlan> {
    match kind {
        DeleteKind::Recycle => {
            if cfg!(any(windows, target_os = "macos")) {
                Some(OperationPlan {
                    backend: JobBackend::OsDelegated,
                    cancellable: true,
                    pausable: false,
                })
            } else {
                None
            }
        }
        DeleteKind::Permanent => {
            if use_legacy_os_io && cfg!(windows) {
                Some(OperationPlan {
                    backend: JobBackend::OsDelegated,
                    cancellable: true,
                    pausable: false,
                })
            } else if use_legacy_os_io && cfg!(target_os = "macos") {
                None
            } else {
                Some(OperationPlan {
                    backend: JobBackend::Builtin,
                    cancellable: true,
                    pausable: true,
                })
            }
        }
    }
}

pub fn supports_delete(kind: DeleteKind) -> bool {
    match kind {
        DeleteKind::Recycle => cfg!(any(windows, target_os = "macos")),
        DeleteKind::Permanent => true,
    }
}

pub(crate) fn delete(
    paths: &[PathBuf],
    kind: DeleteKind,
    backend: JobBackend,
    worker: &mut JobWorker,
) -> TransferResult {
    (|| {
        let paths = prepare_deletion(paths)?;
        if worker.is_cancelled() {
            return Ok(TransferOutcome::Aborted);
        }
        match (kind, backend) {
            (DeleteKind::Permanent, JobBackend::Builtin) => confirm_permanent_delete(
                &paths,
                crate::operation_center::PermanentDeleteReason::Explicit,
                worker,
                builtin_permanent_delete,
            ),
            (DeleteKind::Recycle, _) | (DeleteKind::Permanent, JobBackend::OsDelegated) => {
                #[cfg(windows)]
                {
                    windows::delete(&paths, kind, worker)
                }
                #[cfg(target_os = "macos")]
                {
                    if kind == DeleteKind::Recycle {
                        macos_trash(&paths, worker)
                    } else {
                        anyhow::bail!("旧来のOS標準方式ではmacOSの完全削除に対応していません")
                    }
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                {
                    let _ = paths;
                    anyhow::bail!("このOSではゴミ箱への移動に対応していません")
                }
            }
        }
    })()
    .map_err(|error: anyhow::Error| format!("{error:#}"))
}

pub(crate) fn confirm_permanent_delete(
    paths: &[PathBuf],
    reason: crate::operation_center::PermanentDeleteReason,
    worker: &mut JobWorker,
    delete: impl FnOnce(&[PathBuf], &mut JobWorker) -> anyhow::Result<TransferOutcome>,
) -> anyhow::Result<TransferOutcome> {
    use crate::operation_center::{PromptAction, PromptKind};
    let Some(representative) = paths.first().cloned() else {
        return Ok(TransferOutcome::Completed);
    };
    let known_bytes = (paths.len() <= 256)
        .then(|| {
            paths.iter().try_fold(0u64, |acc, path| {
                let meta = std::fs::symlink_metadata(path).ok()?;
                meta.is_file().then(|| acc.saturating_add(meta.len()))
            })
        })
        .flatten();
    let response = worker.prompt(PromptKind::ConfirmPermanentDelete {
        representative,
        items: paths.len() as u64,
        reason,
        known_bytes,
    });
    if worker.is_cancelled() {
        return Ok(TransferOutcome::Aborted);
    }
    let response = response.context("完全削除を確認できるウィンドウがありません")?;
    if response.action != PromptAction::Confirm {
        return Ok(TransferOutcome::Aborted);
    }
    delete(paths, worker)
}

pub(crate) fn validate_delete_arguments(paths: &[PathBuf]) -> anyhow::Result<()> {
    anyhow::ensure!(!paths.is_empty(), "削除する項目がありません");
    for path in paths {
        anyhow::ensure!(path.is_absolute(), "削除には絶対パスが必要です");
        anyhow::ensure!(
            path.file_name().is_some() && path.parent().is_some(),
            "ドライブやファイルシステム全体は削除できません"
        );
        anyhow::ensure!(
            !path.as_os_str().as_encoded_bytes().contains(&0)
                && !path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir)),
            "削除するパスに使用できない文字や親フォルダー参照があります"
        );
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn is_name_surrogate_reparse_tag(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

#[cfg(windows)]
fn windows_reparse_tag(path: &Path) -> std::io::Result<u32> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };

    // Query the reparse point itself without hydrating cloud files or following links.
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        info.ReparseTag
    } else {
        0
    })
}

/// Treat only symlinks and Windows name-surrogate reparse points (symlinks/junctions) as links.
/// Non-surrogate reparse points such as OneDrive/iCloud/Dropbox Files On-Demand cloud folders
/// remain regular directories for self-copy checks and parent-child deduplication.
fn is_link(path: &Path, metadata: &std::fs::Metadata) -> anyhow::Result<bool> {
    if metadata.file_type().is_symlink() {
        return Ok(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            return Ok(false);
        }
        let tag = windows_reparse_tag(path)
            .with_context(|| format!("項目の種類を確認できません: {}", path.display()))?;
        Ok(is_name_surrogate_reparse_tag(tag))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Resolve only the parent: deleting a link must delete the link, including a dangling
/// link, rather than following it to its target. Name-surrogate reparse directories
/// (symlinks/junctions) are not ancestors for selection deduplication. The resolved identity
/// is only for validation/deduplication; Shell receives the original path, since Rust
/// canonicalization produces a Windows verbatim namespace path that SHCreateItemFromParsingName
/// need not accept.
fn prepare_deletion(paths: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    validate_delete_arguments(paths)?;
    let mut sources = Vec::with_capacity(paths.len());
    let mut seen = std::collections::HashSet::with_capacity(paths.len());
    for path in paths {
        let parent = path
            .parent()
            .context("項目の親フォルダーを確認できません")?
            .canonicalize()
            .with_context(|| format!("親フォルダーを開けません: {}", path.display()))?;
        let source = parent.join(path.file_name().context("項目名を確認できません")?);
        let metadata = std::fs::symlink_metadata(&source)
            .with_context(|| format!("削除する項目を開けません: {}", path.display()))?;
        let link = is_link(&source, &metadata)?;
        if seen.insert(source.clone()) {
            sources.push((path.clone(), source, metadata.is_dir() && !link));
        }
    }
    let directories: std::collections::HashSet<&Path> = sources
        .iter()
        .filter(|(_, _, is_directory)| *is_directory)
        .map(|(_, identity, _)| identity.as_path())
        .collect();
    Ok(sources
        .iter()
        .filter(|(_, identity, _)| {
            !identity
                .ancestors()
                .skip(1)
                .any(|ancestor| directories.contains(ancestor))
        })
        .map(|(path, _, _)| path.clone())
        .collect())
}

#[cfg(target_os = "macos")]
fn macos_trash(paths: &[PathBuf], worker: &JobWorker) -> anyhow::Result<TransferOutcome> {
    use crate::operation_center::JobIssue;
    use std::{
        ffi::{CStr, CString, c_char},
        os::unix::ffi::OsStrExt,
    };

    unsafe extern "C" {
        fn skylis_trash_item(path: *const c_char, error: *mut c_char, capacity: usize) -> bool;
    }

    for (index, path) in paths.iter().enumerate() {
        if worker.is_cancelled() {
            return Ok(TransferOutcome::Aborted);
        }
        report_items(worker, paths.len(), index, Some(path));
        let path_bytes = CString::new(path.as_os_str().as_bytes())?;
        let mut error = [0 as c_char; 1024];
        if !unsafe { skylis_trash_item(path_bytes.as_ptr(), error.as_mut_ptr(), error.len()) } {
            let details = unsafe { CStr::from_ptr(error.as_ptr()) }.to_string_lossy();
            worker.issue(JobIssue {
                item: Some(path.to_string_lossy().into_owned()),
                message: if details.is_empty() {
                    "ゴミ箱へ移動できませんでした".into()
                } else {
                    details.into_owned()
                },
            });
        }
        report_items(worker, paths.len(), index + 1, Some(path));
    }
    Ok(TransferOutcome::Completed)
}

fn report_items(worker: &JobWorker, total: usize, done: usize, current: Option<&Path>) {
    use crate::operation_center::{JobProgress, ProgressMeasure, TotalState};
    worker.report(JobProgress {
        measure: ProgressMeasure::Measured {
            bytes_done: 0,
            bytes_total: TotalState::Unknown,
            items_done: done as u64,
            items_total: TotalState::Known(total as u64),
            bytes_per_sec: None,
            eta_seconds: None,
        },
        current_item: current.map(|path| path.to_string_lossy().into_owned()),
        ..JobProgress::default()
    });
}

pub(crate) fn transfer(
    paths: &[PathBuf],
    destination: &Path,
    kind: TransferKind,
    backend: JobBackend,
    worker: &mut JobWorker,
) -> TransferResult {
    (|| {
        let allow_same_location = backend == JobBackend::Builtin && kind == TransferKind::Copy;
        let prepared = prepare_with_options(paths, destination, allow_same_location)?;
        if worker.is_cancelled() {
            return Ok(TransferOutcome::Aborted);
        }
        if backend == JobBackend::Builtin {
            return builtin_transfer(&prepared, kind, worker);
        }
        #[cfg(windows)]
        {
            windows::transfer(&prepared, kind, worker)
        }
        #[cfg(target_os = "macos")]
        {
            if kind != TransferKind::Automatic {
                return macos_transfer(&prepared, kind);
            }

            let mut resolver = volume::Resolver::new(kind, &prepared.destination);
            let kinds: Vec<_> = prepared
                .paths
                .iter()
                .map(|path| resolver.resolve(path))
                .collect();
            worker.report_transfer_kind(kinds.iter().copied());
            let mut copy_paths = Vec::new();
            let mut move_paths = Vec::new();
            for (path, resolved) in prepared.paths.into_iter().zip(kinds) {
                match resolved {
                    TransferKind::Copy => copy_paths.push(path),
                    TransferKind::Move => move_paths.push(path),
                    TransferKind::Automatic => unreachable!(),
                }
            }
            for (batch_kind, batch_paths) in [
                (TransferKind::Copy, copy_paths),
                (TransferKind::Move, move_paths),
            ] {
                if batch_paths.is_empty() {
                    continue;
                }
                if worker.is_cancelled() {
                    return Ok(TransferOutcome::Aborted);
                }
                let batch = Prepared {
                    paths: batch_paths,
                    destination: prepared.destination.clone(),
                };
                if macos_transfer(&batch, batch_kind)? == TransferOutcome::Aborted {
                    return Ok(TransferOutcome::Aborted);
                }
            }
            Ok(TransferOutcome::Completed)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (prepared, kind);
            anyhow::bail!("このOSでは旧来のOS標準ファイル操作に対応していません")
        }
    })()
    .map_err(|error: anyhow::Error| format!("{error:#}"))
}

struct WorkerTransferObserver<'a> {
    worker: &'a JobWorker,
}

impl explorer_core::transfer::TransferObserver for WorkerTransferObserver<'_> {
    fn on_progress(&mut self, snapshot: explorer_core::transfer::progress::ProgressSnapshot) {
        let to_total = |bound: explorer_core::transfer::progress::TotalBound| match bound {
            explorer_core::transfer::progress::TotalBound::Counting { lower_bound } => {
                TotalState::Counting { lower_bound }
            }
            explorer_core::transfer::progress::TotalBound::Known(n) => TotalState::Known(n),
            explorer_core::transfer::progress::TotalBound::Unknown => TotalState::Unknown,
        };
        self.worker.report(JobProgress {
            measure: ProgressMeasure::Measured {
                bytes_done: snapshot.bytes_done,
                bytes_total: to_total(snapshot.bytes_total),
                items_done: snapshot.items_done,
                items_total: to_total(snapshot.items_total),
                bytes_per_sec: snapshot.bytes_per_sec,
                eta_seconds: snapshot.eta_seconds,
            },
            current_item: snapshot.current_item,
            hydrating_cloud_likely: snapshot.hydrating_cloud_likely,
            resolved_kind: None,
        });
    }

    fn on_issue(&mut self, issue: explorer_core::transfer::TransferIssue) {
        self.worker.issue(JobIssue {
            item: issue.item.map(|p| p.to_string_lossy().into_owned()),
            message: issue.message,
        });
    }

    fn on_prompt(
        &mut self,
        prompt: explorer_core::transfer::conflict::TransferPrompt,
    ) -> Option<explorer_core::transfer::conflict::PromptDecision> {
        use explorer_core::transfer::conflict::{
            PromptDecision, PromptDecisionAction, TransferPrompt,
        };
        let kind = match prompt {
            TransferPrompt::FileConflict {
                source,
                destination,
                scope,
                allow_replace,
                allow_apply_to_all,
            } => PromptKind::FileConflict {
                source,
                destination,
                conflict: match scope {
                    explorer_core::transfer::conflict::ConflictScope::FileOverwrite => {
                        ConflictKind::FileOverwrite
                    }
                    explorer_core::transfer::conflict::ConflictScope::DirectoryMerge => {
                        ConflictKind::DirectoryMerge
                    }
                    explorer_core::transfer::conflict::ConflictScope::TypeMismatch => {
                        ConflictKind::TypeMismatch
                    }
                },
                allow_replace,
                allow_apply_to_all,
            },
            TransferPrompt::ItemError { item, message } => PromptKind::ItemError { item, message },
            TransferPrompt::LinkBoundary { item, message } => {
                PromptKind::LinkBoundary { item, message }
            }
        };
        let response = self.worker.prompt(kind)?;
        let action = match response.action {
            PromptAction::Cancel => PromptDecisionAction::Cancel,
            PromptAction::Skip => PromptDecisionAction::Skip,
            PromptAction::Replace | PromptAction::Confirm => PromptDecisionAction::Replace,
            PromptAction::KeepBoth => PromptDecisionAction::KeepBoth,
            PromptAction::Retry => PromptDecisionAction::Retry,
        };
        Some(PromptDecision {
            action,
            apply_to_all: response.apply_to_all,
        })
    }
}

fn map_transfer_status(status: explorer_core::transfer::TransferStatus) -> TransferOutcome {
    match status {
        explorer_core::transfer::TransferStatus::Completed => TransferOutcome::Completed,
        explorer_core::transfer::TransferStatus::CompletedWithIssues => {
            TransferOutcome::CompletedWithIssues
        }
        explorer_core::transfer::TransferStatus::Aborted => TransferOutcome::Aborted,
    }
}

fn builtin_transfer(
    prepared: &Prepared,
    kind: TransferKind,
    worker: &JobWorker,
) -> anyhow::Result<TransferOutcome> {
    use explorer_core::transfer::{TransferItem, TransferMode};
    let mut resolver = volume::Resolver::new(kind, &prepared.destination);
    let mut resolved_kinds = Vec::with_capacity(prepared.paths.len());
    let mut items = Vec::with_capacity(prepared.paths.len());
    for path in &prepared.paths {
        let resolved = resolver.resolve(path);
        resolved_kinds.push(resolved);
        let mode = match resolved {
            TransferKind::Copy => TransferMode::Copy,
            TransferKind::Move => TransferMode::Move,
            TransferKind::Automatic => TransferMode::Copy,
        };
        items.push(TransferItem {
            source: path.clone(),
            mode,
        });
    }
    if kind == TransferKind::Automatic {
        worker.report_transfer_kind(resolved_kinds);
    }
    let mut observer = WorkerTransferObserver { worker };
    let summary = explorer_core::transfer::run_transfer(
        &items,
        &prepared.destination,
        worker.control_gate(),
        &mut observer,
    )
    .map_err(anyhow::Error::msg)?;
    worker.record_modified_directories(
        summary
            .modified_destinations
            .into_iter()
            .map(strip_windows_verbatim_prefix),
    );
    Ok(map_transfer_status(summary.status))
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        strip_windows_verbatim_prefix_impl(path)
    }
    #[cfg(not(windows))]
    {
        path
    }
}

#[cfg(any(windows, test))]
fn strip_windows_verbatim_prefix_impl(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            PathBuf::from(rest)
        } else {
            path
        }
    } else {
        path
    }
}

fn builtin_permanent_delete(
    paths: &[PathBuf],
    worker: &mut JobWorker,
) -> anyhow::Result<TransferOutcome> {
    let mut observer = WorkerTransferObserver { worker };
    let summary =
        explorer_core::transfer::run_permanent_delete(paths, worker.control_gate(), &mut observer)
            .map_err(anyhow::Error::msg)?;
    Ok(map_transfer_status(summary.status))
}

struct Prepared {
    paths: Vec<PathBuf>,
    destination: PathBuf,
}

pub(crate) fn validate_arguments(paths: &[PathBuf], destination: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(!paths.is_empty(), "コピー・移動する項目がありません");
    for path in paths.iter().map(PathBuf::as_path).chain(Some(destination)) {
        anyhow::ensure!(path.is_absolute(), "コピー・移動には絶対パスが必要です");
        anyhow::ensure!(
            !path.as_os_str().as_encoded_bytes().contains(&0),
            "パスに使用できない文字があります"
        );
    }
    Ok(())
}

/// Filesystem resolution is intentionally performed only on the transfer worker.
#[cfg(test)]
fn prepare(paths: &[PathBuf], destination: &Path) -> anyhow::Result<Prepared> {
    prepare_with_options(paths, destination, false)
}

fn prepare_with_options(
    paths: &[PathBuf],
    destination: &Path,
    allow_same_location: bool,
) -> anyhow::Result<Prepared> {
    validate_arguments(paths, destination)?;
    let target = destination
        .canonicalize()
        .with_context(|| format!("保存先を開けません: {}", destination.display()))?;
    anyhow::ensure!(target.is_dir(), "保存先はフォルダーを指定してください");
    let mut sources = Vec::with_capacity(paths.len());
    let mut seen = std::collections::HashSet::with_capacity(paths.len());
    for path in paths {
        let metadata = std::fs::symlink_metadata(path)
            .with_context(|| format!("項目を開けません: {}", path.display()))?;
        let link = is_link(path, &metadata)?;
        let name = path
            .file_name()
            .context("ドライブやファイルシステム全体はコピー・移動できません")?;
        let resolved = if link {
            let parent = path
                .parent()
                .context("項目の親フォルダーを確認できません")?
                .canonicalize()
                .with_context(|| format!("親フォルダーを開けません: {}", path.display()))?;
            parent.join(name)
        } else {
            path.canonicalize()
                .with_context(|| format!("項目を確認できません: {}", path.display()))?
        };
        let is_dir = metadata.is_dir() && !link;
        anyhow::ensure!(
            target != resolved && !(is_dir && target.starts_with(&resolved)),
            "フォルダー自身やその内部へコピー・移動できません: {}",
            path.display()
        );
        if !allow_same_location {
            let existing_path = target.join(name);
            if link {
                if std::fs::symlink_metadata(&existing_path).is_ok() {
                    anyhow::ensure!(
                        existing_path != resolved,
                        "同じ場所へコピー・移動することはできません: {}",
                        path.display()
                    );
                }
            } else if let Ok(existing) = existing_path.canonicalize() {
                anyhow::ensure!(
                    existing != resolved,
                    "同じ場所へコピー・移動することはできません: {}",
                    path.display()
                );
            }
        }
        if seen.insert(path.as_path()) {
            sources.push((path.clone(), resolved, is_dir, link));
        }
    }
    // A folder plus one of its children is one operation, not two. Keep symbolic links as
    // distinct entries even if they resolve to the same target as another selected item.
    let directories: std::collections::HashSet<&Path> = sources
        .iter()
        .filter(|(_, _, is_dir, parent_link)| *is_dir && !*parent_link)
        .map(|(_, parent, _, _)| parent.as_path())
        .collect();
    let paths = sources
        .iter()
        .filter(|(_, resolved, _, link)| {
            *link
                || !resolved
                    .ancestors()
                    .skip(1)
                    .any(|ancestor| directories.contains(ancestor))
        })
        .map(|(path, _, _, _)| path.clone())
        .collect();
    Ok(Prepared {
        paths,
        destination: destination.to_path_buf(),
    })
}

#[cfg(target_os = "macos")]
fn macos_transfer(prepared: &Prepared, kind: TransferKind) -> anyhow::Result<TransferOutcome> {
    // A fixed script receives paths only as argv: quoting and shell syntax in filenames cannot
    // become executable code. Finder preserves macOS metadata. Replacement stays disabled.
    // macOS may ask for Automation permission; denial is reported to the application.
    const SCRIPT: &str = r#"on run argv
        set destinationFolder to (POSIX file (item 1 of argv)) as alias
        set operationKind to item 2 of argv
        with timeout of 86400 seconds
        try
            repeat with sourcePath in (items 3 thru -1 of argv)
                set sourceItem to POSIX file (contents of sourcePath)
                tell application "Finder"
                    if operationKind is "copy" then
                        duplicate sourceItem to destinationFolder without replacing
                    else
                        move sourceItem to destinationFolder without replacing
                    end if
                end tell
            end repeat
            return "completed"
        on error errorText number errorNumber
            if errorNumber is -128 then return "aborted"
            error errorText number errorNumber
        end try
        end timeout
    end run"#;
    let output = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(SCRIPT)
        .arg("--")
        .arg(&prepared.destination)
        .arg(match kind {
            TransferKind::Copy => "copy",
            TransferKind::Move => "move",
            TransferKind::Automatic => unreachable!(),
        })
        .args(&prepared.paths)
        .output()
        .context("Finderのファイル操作を開始できません")?;
    anyhow::ensure!(
        output.status.success(),
        "Finderのファイル操作に失敗しました: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    match String::from_utf8_lossy(&output.stdout).trim() {
        "completed" => {
            // Do not claim Move succeeded if a volume/provider retained the original.
            // Never try to fix that by recursively deleting the source ourselves.
            if kind == TransferKind::Move {
                anyhow::ensure!(
                    prepared.paths.iter().all(|path| {
                        std::fs::symlink_metadata(path)
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    }),
                    "Finderの移動後も元の場所に項目が残っています。元と保存先を確認してください"
                );
            }
            Ok(TransferOutcome::Completed)
        }
        "aborted" => Ok(TransferOutcome::Aborted),
        _ => anyhow::bail!("Finderの操作結果を確認できません"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "skylis-transfer-{}-{timestamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn transfer_rejects_invalid_arguments() {
        let fixture = Fixture::new();
        assert!(validate_arguments(&[], &fixture.0).is_err());
        assert!(validate_arguments(&[PathBuf::from("relative")], &fixture.0).is_err());
        assert!(validate_arguments(&[fixture.0.join("bad\0name")], &fixture.0).is_err());
    }

    #[test]
    fn transfer_rejects_self_and_descendant_destinations_before_mutation() {
        let fixture = Fixture::new();
        let source = fixture.0.join("source");
        let nested = source.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let file = source.join("file.txt");
        std::fs::write(&file, "original").unwrap();
        assert!(prepare(std::slice::from_ref(&source), &source).is_err());
        assert!(prepare(std::slice::from_ref(&source), &nested).is_err());
        assert!(prepare(std::slice::from_ref(&file), &source).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "original");
    }

    #[test]
    fn transfer_validates_all_sources_before_accepting_a_batch() {
        let fixture = Fixture::new();
        let destination = fixture.0.join("destination");
        std::fs::create_dir(&destination).unwrap();
        let file = fixture.0.join("file.txt");
        std::fs::write(&file, "original").unwrap();
        assert!(prepare(&[file.clone(), fixture.0.join("missing")], &destination).is_err());
        assert!(!destination.join("file.txt").exists());
        let prepared = prepare(std::slice::from_ref(&file), &destination).unwrap();
        assert_eq!(prepared.paths, [file]);
    }

    #[test]
    fn name_surrogate_reparse_tags_distinguish_links_from_cloud_folders() {
        // Symlinks and mount points/junctions set the name-surrogate bit (0x2000_0000).
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
        assert!(is_name_surrogate_reparse_tag(IO_REPARSE_TAG_MOUNT_POINT));
        assert!(is_name_surrogate_reparse_tag(IO_REPARSE_TAG_SYMLINK));

        // Cloud Files On-Demand, OneDrive, ProjFS, AppExecLink, and non-reparse tags do not.
        const IO_REPARSE_TAG_DEDUP: u32 = 0x8000_0013;
        const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
        const IO_REPARSE_TAG_STORAGE_SYNC: u32 = 0x8000_001E;
        const IO_REPARSE_TAG_ONEDRIVE: u32 = 0x8000_0021;
        const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
        const IO_REPARSE_TAG_CLOUD_6: u32 = 0x9000_601A;
        const IO_REPARSE_TAG_PROJFS: u32 = 0x9000_001C;
        for tag in [
            0,
            IO_REPARSE_TAG_DEDUP,
            IO_REPARSE_TAG_APPEXECLINK,
            IO_REPARSE_TAG_STORAGE_SYNC,
            IO_REPARSE_TAG_ONEDRIVE,
            IO_REPARSE_TAG_CLOUD,
            IO_REPARSE_TAG_CLOUD_6,
            IO_REPARSE_TAG_PROJFS,
        ] {
            assert!(
                !is_name_surrogate_reparse_tag(tag),
                "unexpected name-surrogate classification for reparse tag {tag:#010x}"
            );
        }
    }

    #[test]
    fn transfer_deduplicates_nested_selection_and_allows_native_conflict_handling() {
        let fixture = Fixture::new();
        let source = fixture.0.join("source");
        let destination = fixture.0.join("destination");
        std::fs::create_dir_all(destination.join("source")).unwrap();
        std::fs::create_dir(&source).unwrap();
        let file = source.join("file.txt");
        std::fs::write(&file, "original").unwrap();
        let prepared = prepare(&[file, source.clone(), source.clone()], &destination).unwrap();
        assert_eq!(prepared.paths, [source]);
    }

    #[test]
    fn deletion_rejects_roots_relative_paths_and_traversal_before_mutation() {
        let fixture = Fixture::new();
        assert!(validate_delete_arguments(&[]).is_err());
        assert!(validate_delete_arguments(&[PathBuf::from("relative")]).is_err());
        assert!(validate_delete_arguments(&[fixture.0.join("bad\0name")]).is_err());
        assert!(validate_delete_arguments(&[fixture.0.join("..").join("outside")]).is_err());
        let root = fixture.0.ancestors().last().unwrap().to_path_buf();
        assert!(validate_delete_arguments(&[root]).is_err());
    }

    #[test]
    fn deletion_validates_every_item_and_deduplicates_parent_child_selection() {
        let fixture = Fixture::new();
        let parent = fixture.0.join("日本語のフォルダー");
        std::fs::create_dir(&parent).unwrap();
        let child = parent.join("keep.txt");
        std::fs::write(&child, "unchanged").unwrap();
        let sibling = fixture.0.join("日本語のフォルダー-extra.txt");
        std::fs::write(&sibling, "sibling").unwrap();
        assert!(prepare_deletion(&[child.clone(), fixture.0.join("missing")]).is_err());
        let prepared = prepare_deletion(&[
            child.clone(),
            parent.clone(),
            parent.clone(),
            sibling.clone(),
        ])
        .unwrap();
        assert_eq!(prepared, [parent, sibling.clone()]);
        assert_eq!(std::fs::read_to_string(&child).unwrap(), "unchanged");
        assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "sibling");
    }

    #[test]
    fn strip_windows_verbatim_prefix_normalizes_drive_and_unc_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix_impl(PathBuf::from(r"\\?\C:\Users\demo\sub")),
            PathBuf::from(r"C:\Users\demo\sub")
        );
        assert_eq!(
            strip_windows_verbatim_prefix_impl(PathBuf::from(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_windows_verbatim_prefix_impl(PathBuf::from(r"\\?\Volume{1234}\dir")),
            PathBuf::from(r"\\?\Volume{1234}\dir")
        );
        assert_eq!(
            strip_windows_verbatim_prefix_impl(PathBuf::from(r"C:\Users\demo\sub")),
            PathBuf::from(r"C:\Users\demo\sub")
        );
    }

    #[cfg(windows)]
    #[test]
    fn deletion_keeps_shell_paths_while_deduplicating_canonical_identities() {
        let fixture = Fixture::new();
        let path = fixture.0.join("日本語.txt");
        std::fs::write(&path, "unchanged").unwrap();
        let canonical = path.canonicalize().unwrap();
        assert_ne!(path, canonical);
        let prepared = prepare_deletion(&[path.clone(), canonical]).unwrap();
        assert_eq!(prepared, [path.clone()]);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "unchanged");
    }

    /// Read-only Shell integration: construction succeeds, but no deletion is queued.
    #[cfg(windows)]
    #[test]
    fn prepared_deletion_sources_can_be_opened_by_windows_shell() {
        use ::windows::{
            Win32::{
                System::Ole::{OleInitialize, OleUninitialize},
                UI::Shell::{IShellItem, SHCreateItemFromParsingName},
            },
            core::PCWSTR,
        };
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe {
                    OleUninitialize();
                }
            }
        }
        unsafe {
            OleInitialize(None).unwrap();
        }
        let _apartment = Apartment;
        let fixture = Fixture::new();
        let fixture_file = fixture.0.join("削除準備の確認.txt");
        std::fs::write(&fixture_file, "preserve this file").unwrap();
        let input = std::env::var_os("SKYLIS_DELETE_SHELL_SMOKE_PATH")
            .map(PathBuf::from)
            .unwrap_or(fixture_file.clone());
        for path in prepare_deletion(&[input]).unwrap() {
            let wide = crate::native_shell::windows_path_wide(&path).unwrap();
            let _: IShellItem =
                unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(fixture_file).unwrap(),
            "preserve this file"
        );
    }
}
