//! One bounded, application-wide service for folder-size scans.
use explorer_core::{CancelToken, FolderSizeProgress, FolderSizeStatus, scan_folder_size};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::Duration,
};

#[derive(Clone, Debug)]
pub(crate) enum SizeUpdateKind {
    Progress(FolderSizeProgress),
    Complete(FolderSizeProgress),
    Failed(String),
    ManualOnly,
}

pub(crate) struct SizeUpdate {
    pub path: PathBuf,
    pub generation: u64,
    pub kind: SizeUpdateKind,
}

pub(crate) struct SizeRequest {
    pub path: PathBuf,
    pub generation: u64,
    pub cancel: CancelToken,
    pub automatic: bool,
    pub updates: async_channel::Sender<SizeUpdate>,
}

struct Pending {
    jobs: VecDeque<SizeRequest>,
    workers: usize,
}
struct Service {
    pending: Mutex<Pending>,
    wake: Condvar,
}

/// Called on the UI thread: only bounded queue bookkeeping, no filesystem work.
pub(crate) fn request(request: SizeRequest) -> Result<(), String> {
    static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();
    let service = SERVICE.get_or_init(|| {
        let service = Arc::new(Service {
            pending: Mutex::new(Pending {
                jobs: VecDeque::new(),
                workers: 0,
            }),
            wake: Condvar::new(),
        });
        for index in 0..2 {
            let worker = service.clone();
            if std::thread::Builder::new()
                .name(format!("folder-size-{index}"))
                .spawn(move || worker.run())
                .is_ok()
            {
                service
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .workers += 1;
            }
        }
        service
    });
    let mut pending = service.pending.lock().unwrap_or_else(|e| e.into_inner());
    pending
        .jobs
        .retain(|job| !job.cancel.is_cancelled() && !job.updates.is_closed());
    if pending.workers == 0 {
        return Err("サイズ計算ワーカーを開始できませんでした".into());
    }
    if pending.jobs.len() >= 128 {
        return Err("サイズ計算の待機数が上限に達しました。後でもう一度お試しください".into());
    }
    if request.automatic {
        pending.jobs.push_back(request);
    } else {
        pending.jobs.push_front(request);
    }
    service.wake.notify_one();
    Ok(())
}

fn deliver(request: &SizeRequest, mut update: SizeUpdate) {
    loop {
        if request.cancel.is_cancelled() {
            return;
        }
        match request.updates.try_send(update) {
            Ok(()) | Err(async_channel::TrySendError::Closed(_)) => return,
            Err(async_channel::TrySendError::Full(pending)) => {
                update = pending;
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl Service {
    fn run(&self) {
        loop {
            let request = {
                let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(job) = pending.jobs.pop_front() {
                        break job;
                    }
                    pending = self.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
                }
            };
            if request.cancel.is_cancelled() || request.updates.is_closed() {
                continue;
            }
            let emit = |kind| SizeUpdate {
                path: request.path.clone(),
                generation: request.generation,
                kind,
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if request.automatic && !automatic_allowed(&request.path) {
                    deliver(&request, emit(SizeUpdateKind::ManualOnly));
                    return;
                }
                let result = scan_folder_size(&request.path, &request.cancel, |progress| {
                    if request.cancel.is_cancelled() || request.updates.is_closed() {
                        return false;
                    }
                    // Progress can be coalesced/dropped under UI pressure; final totals cannot.
                    let _ = request
                        .updates
                        .try_send(emit(SizeUpdateKind::Progress(progress)));
                    true
                });
                if request.cancel.is_cancelled() {
                    return;
                }
                let kind = match result {
                    Ok(result) if result.status == FolderSizeStatus::Complete => {
                        SizeUpdateKind::Complete(result.progress)
                    }
                    Ok(_) => return,
                    Err(error) => SizeUpdateKind::Failed(error.to_string()),
                };
                deliver(&request, emit(kind));
            }));
            if outcome.is_err() {
                deliver(
                    &request,
                    emit(SizeUpdateKind::Failed(
                        "サイズ計算の処理に失敗しました。再試行してください".into(),
                    )),
                );
            }
        }
    }
}

/// Worker-only volume policy. Network/removable/cloud/link roots need explicit activation.
fn automatic_allowed(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::{
            os::windows::fs::MetadataExt,
            path::{Component, Prefix},
        };
        let drive = match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
                _ => return false,
            },
            _ => return false,
        };
        if !path.is_absolute() {
            return false;
        }
        let root: Vec<u16> = format!("{}:\\", drive as char)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // DRIVE_FIXED = 3. This query stays on the worker even for mapped drives.
        if unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) } != 3 {
            return false;
        }
        // Reject reparse points (0x400), offline (0x1000), recall-on-open (0x40000),
        // and recall-on-data-access (0x400000) so cloud placeholders are never hydrated.
        const DISALLOWED_ATTRIBUTES: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;
        for ancestor in path.ancestors() {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            let Ok(metadata) = std::fs::symlink_metadata(ancestor) else {
                return false;
            };
            if !metadata.is_dir() || metadata.file_attributes() & DISALLOWED_ATTRIBUTES != 0 {
                return false;
            }
        }
        true
    }
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        if !path.is_absolute() {
            return false;
        }
        let Ok(path_c) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(path_c.as_ptr(), &mut stats) } != 0
            || stats.f_flags & libc::MNT_LOCAL as u32 == 0
        {
            return false;
        }
        for ancestor in path.ancestors() {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            let Ok(metadata) = std::fs::symlink_metadata(ancestor) else {
                return false;
            };
            if metadata.file_type().is_symlink() {
                return false;
            }
        }
        // File-provider/cloud roots need user initiation even when backed by a local volume.
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if is_macos_cloud_path(path, home.as_deref()) {
            return false;
        }
        true
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = path;
        false
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_normalized_components(path: &Path) -> Option<Vec<String>> {
    use std::path::Component;
    let mut components = Vec::new();
    let mut rooted = false;
    for component in path.components() {
        match component {
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => {
                components.pop();
            }
            Component::Normal(part) => {
                components.push(part.to_string_lossy().to_lowercase());
            }
            Component::Prefix(_) => return None,
        }
    }
    if !rooted {
        return None;
    }
    // Strip APFS data-volume firmlink prefix `/System/Volumes/Data` (case-insensitively).
    while components.len() >= 3
        && components[0] == "system"
        && components[1] == "volumes"
        && components[2] == "data"
    {
        components.drain(..3);
    }
    Some(components)
}

#[cfg(any(target_os = "macos", test))]
fn is_macos_cloud_path(path: &Path, home: Option<&Path>) -> bool {
    let Some(parts) = macos_normalized_components(path) else {
        return false;
    };
    let is_cloud_library = |rest: &[String]| {
        rest.len() >= 2
            && rest[0] == "library"
            && (rest[1] == "cloudstorage" || rest[1] == "mobile documents")
    };
    if let Some(home_parts) = home.and_then(macos_normalized_components)
        && !home_parts.is_empty()
        && parts.starts_with(&home_parts)
        && is_cloud_library(&parts[home_parts.len()..])
    {
        return true;
    }
    parts.len() >= 4 && parts[0] == "users" && is_cloud_library(&parts[2..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn automatic_sizes_never_probe_unc_or_relative_paths() {
        for path in [
            r"\\wsl.localhost\Ubuntu\home",
            r"\\server\share\folder",
            r"\\?\UNC\server\share",
            "relative",
            r"C:relative",
        ] {
            assert!(!automatic_allowed(Path::new(path)));
        }
    }

    #[test]
    fn macos_cloud_exclusion_handles_case_firmlinks_and_missing_home() {
        let home = Some(Path::new("/Users/Alice"));
        for blocked in [
            "/Users/Alice/Library/CloudStorage",
            "/Users/Alice/Library/CloudStorage/GoogleDrive/My Drive",
            "/Users/alice/library/cloudstorage/OneDrive",
            "/Users/ALICE/LIBRARY/MOBILE DOCUMENTS/com~apple~CloudDocs",
            "/System/Volumes/Data/Users/Alice/Library/CloudStorage/Dropbox",
            "/system/volumes/data/users/alice/library/mobile documents/iCloud",
            "/Users/Alice/Documents/../Library/CloudStorage/Box",
        ] {
            assert!(
                is_macos_cloud_path(Path::new(blocked), home),
                "expected cloud path to be excluded: {blocked}"
            );
        }

        // Custom HOME outside /Users still matches case-insensitively and across firmlinks.
        let custom_home = Some(Path::new("/System/Volumes/Data/opt/homes/Alice"));
        assert!(is_macos_cloud_path(
            Path::new("/opt/homes/alice/library/cloudstorage/drive"),
            custom_home
        ));
        assert!(is_macos_cloud_path(
            Path::new("/System/Volumes/Data/opt/homes/ALICE/Library/Mobile Documents/Docs"),
            custom_home
        ));

        // When HOME is unset, standard `/Users/<user>/Library/...` cloud paths are still caught.
        for blocked in [
            "/Users/bob/Library/CloudStorage/OneDrive",
            "/Users/bob/library/mobile documents/iCloud",
            "/System/Volumes/Data/Users/bob/library/cloudstorage",
        ] {
            assert!(
                is_macos_cloud_path(Path::new(blocked), None),
                "expected cloud path to be excluded without HOME: {blocked}"
            );
        }

        // Non-cloud paths and similarly named siblings are not excluded.
        for allowed in [
            "/Users/Alice/Documents",
            "/Users/Alice/Library/Caches",
            "/Users/Alice/Library/CloudStorageBackup/file",
            "/Users/Alice/Projects/Library/CloudStorage",
            "/System/Volumes/Data/Users/Alice/Desktop",
        ] {
            assert!(
                !is_macos_cloud_path(Path::new(allowed), home),
                "expected local path not to be excluded: {allowed}"
            );
        }
    }
}
