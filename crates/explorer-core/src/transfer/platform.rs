//! OS-specific low-level filesystem primitives for the built-in transfer engine.
//!
//! All publication primitives default to exclusive (no-overwrite) semantics.
//! Replacement happens only when explicitly requested after conflict approval.

use super::control::ControlGate;
use super::progress::ProgressTracker;
use std::fs::{self, Metadata, OpenOptions};
use std::io;
#[cfg(not(windows))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Chunk size for streaming copies (1 MiB, aligned to both 4 KiB and 16 KiB pages).
pub const STREAM_CHUNK_BYTES: usize = 1024 * 1024;

/// Maximum open-FD recursion depth for Unix FD-based recursive deletion
/// (stays safely under macOS default `RLIMIT_NOFILE = 256`).
#[cfg(target_os = "macos")]
pub const MAX_DELETE_FD_DEPTH: usize = 128;
#[cfg(all(unix, not(target_os = "macos")))]
pub const MAX_DELETE_FD_DEPTH: usize = 256;

/// Fingerprint used to verify that a source entry was not replaced or modified
/// before removing it at the end of a cross-volume Move, and to detect same-entity transfers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileIdentity {
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
    #[cfg(windows)]
    pub volume_serial: u32,
    #[cfg(windows)]
    pub file_index: u64,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub is_symlink: bool,
    pub is_dir: bool,
    pub link_target: Option<PathBuf>,
}

impl FileIdentity {
    pub fn from_path(path: &Path, meta: &Metadata) -> Option<Self> {
        let is_symlink = is_link(path, meta).unwrap_or_else(|_| meta.file_type().is_symlink());
        let link_target = if is_symlink {
            fs::read_link(path).ok()
        } else {
            None
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                dev: meta.dev(),
                ino: meta.ino(),
                len: meta.len(),
                modified: meta.modified().ok(),
                is_symlink,
                is_dir: meta.is_dir(),
                link_target,
            })
        }
        #[cfg(windows)]
        {
            let (volume_serial, file_index) = windows_file_id(path)?;
            Some(Self {
                volume_serial,
                file_index,
                len: meta.len(),
                modified: meta.modified().ok(),
                is_symlink,
                is_dir: meta.is_dir(),
                link_target,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Some(Self {
                len: meta.len(),
                modified: meta.modified().ok(),
                is_symlink,
                is_dir: meta.is_dir(),
                link_target,
            })
        }
    }

    /// Returns `true` if `self` and `other` point to the exact same filesystem object.
    pub fn same_object(&self, other: &Self) -> bool {
        #[cfg(unix)]
        {
            self.dev == other.dev && self.ino == other.ino
        }
        #[cfg(windows)]
        {
            self.volume_serial == other.volume_serial && self.file_index == other.file_index
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = other;
            false
        }
    }

    /// Strict verification for Stage 3 source deletion: requires both known mtime and exact match.
    pub fn verified_unchanged(&self, current: &Self) -> bool {
        if self.modified.is_none() || current.modified.is_none() {
            return false;
        }
        self == current
    }
}

/// Returns `true` if `path` is a symlink or (on Windows) a name-surrogate reparse point
/// (symlink / junction). Cloud Files placeholders (OneDrive/iCloud/Dropbox) are NOT links.
pub fn is_link(path: &Path, meta: &Metadata) -> io::Result<bool> {
    if meta.file_type().is_symlink() {
        return Ok(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            return Ok(false);
        }
        let tag = windows_reparse_tag(path)?;
        Ok(tag & 0x2000_0000 != 0)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Returns `true` if `path` is a cloud placeholder (e.g. OneDrive `RECALL_ON_DATA_ACCESS`
/// or macOS `SF_DATALESS`).
pub fn is_cloud_placeholder(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const RECALL_MASK: u32 = 0x0004_0000 | 0x0040_0000;
        meta.file_attributes() & RECALL_MASK != 0
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        meta.st_flags() & SF_DATALESS != 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = meta;
        false
    }
}

/// Returns `true` if `path` is a mounted volume root or bind-mount boundary (e.g. `/Volumes/USB`).
pub fn is_mount_point(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return true;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(meta), Ok(parent_meta)) =
            (fs::symlink_metadata(path), fs::symlink_metadata(parent))
        else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        if meta.dev() != parent_meta.dev() {
            return true;
        }
        #[cfg(target_os = "linux")]
        if let (Some(m1), Some(m2)) = (linux_mount_id(path), linux_mount_id(parent))
            && m1 != m2
        {
            return true;
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        false
    }
}

#[cfg(target_os = "linux")]
fn linux_mount_id(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stx: libc::statx = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::statx(
            libc::AT_FDCWD,
            cpath.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT,
            libc::STATX_MNT_ID,
            &mut stx,
        )
    };
    if rc == 0 && (stx.stx_mask & libc::STATX_MNT_ID) != 0 {
        Some(stx.stx_mnt_id)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_fd_mount_id(fd: libc::c_int) -> Option<u64> {
    let mut stx: libc::statx = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::statx(
            fd,
            c"".as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_NO_AUTOMOUNT,
            libc::STATX_MNT_ID,
            &mut stx,
        )
    };
    if rc == 0 && (stx.stx_mask & libc::STATX_MNT_ID) != 0 {
        Some(stx.stx_mnt_id)
    } else {
        None
    }
}

/// Exclusive atomic rename that NEVER overwrites an existing destination.
/// Returns `ErrorKind::AlreadyExists` if `destination` already exists.
pub fn rename_exclusive(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let src = windows_extended_path(source)?;
        let dst = windows_extended_path(destination)?;
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let src = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in source path"))?;
        let dst = CString::new(destination.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in destination path")
        })?;
        let rc = unsafe { libc::renamex_np(src.as_ptr(), dst.as_ptr(), libc::RENAME_EXCL) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            let raw = err.raw_os_error();
            if matches!(raw, Some(libc::ENOTSUP | libc::EOPNOTSUPP)) {
                return unix_exclusive_rename_fallback(source, destination);
            }
            if raw == Some(libc::EINVAL)
                && fs::symlink_metadata(source).is_ok()
                && !destination.starts_with(source)
            {
                return unix_exclusive_rename_fallback(source, destination);
            }
            return Err(err);
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let src = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in source path"))?;
        let dst = CString::new(destination.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in destination path")
        })?;
        let rc = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                src.as_ptr(),
                libc::AT_FDCWD,
                dst.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc != 0 {
            let err = io::Error::last_os_error();
            let raw = err.raw_os_error();
            if matches!(raw, Some(libc::ENOSYS | libc::EOPNOTSUPP)) {
                return unix_exclusive_rename_fallback(source, destination);
            }
            // Linux vfat/exfat/cifs/fuse frequently return EINVAL for RENAME_NOREPLACE.
            // Only fall back when source exists and destination is not a descendant of source.
            if raw == Some(libc::EINVAL)
                && fs::symlink_metadata(source).is_ok()
                && !destination.starts_with(source)
            {
                return unix_exclusive_rename_fallback(source, destination);
            }
            return Err(err);
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        if fs::symlink_metadata(destination).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        fs::rename(source, destination)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_exclusive_rename_fallback(source: &Path, destination: &Path) -> io::Result<()> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    match fs::hard_link(source, destination) {
        Ok(()) => {
            if let Err(err) = fs::remove_file(source) {
                let _ = fs::remove_file(destination);
                return Err(err);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists || is_cross_device_error(&err) => {
            Err(err)
        }
        Err(err)
            if matches!(
                err.raw_os_error(),
                Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EINVAL)
            ) =>
        {
            // Filesystems like FAT32/exFAT/SMB lack both RENAME_NOREPLACE and hard links.
            if fs::symlink_metadata(destination).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination already exists",
                ));
            }
            fs::rename(source, destination)
        }
        Err(err) => Err(err),
    }
}

/// Replaces `destination` with `source` ONLY after explicit user conflict approval.
pub fn rename_replace_approved(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
        windows_clear_readonly_attr(destination);
        let src = windows_extended_path(source)?;
        let dst = windows_extended_path(destination)?;
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        macos_clear_immutable_flags_no_follow(destination);
        fs::rename(source, destination)
    }
}

/// Returns `true` when an `io::Error` indicates a cross-device / cross-volume rename (`EXDEV`).
pub fn is_cross_device_error(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::EXDEV)
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = err;
        false
    }
}

/// Copies a symlink itself (not its target) to `destination` without following it.
/// On Windows, NTFS junctions (`IO_REPARSE_TAG_MOUNT_POINT`) are explicitly rejected
/// rather than silently converted into symlinks or failing with privilege errors.
pub fn copy_symlink(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        if let Ok(tag) = windows_reparse_tag(source)
            && tag == IO_REPARSE_TAG_MOUNT_POINT
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "NTFSジャンクションの複製には対応していません",
            ));
        }
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        let target = fs::read_link(source)?;
        let is_dir_link = fs::symlink_metadata(source)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0);
        if is_dir_link {
            std::os::windows::fs::symlink_dir(&target, destination)
        } else {
            std::os::windows::fs::symlink_file(&target, destination)
        }
    }
    #[cfg(unix)]
    {
        let target = fs::read_link(source)?;
        std::os::unix::fs::symlink(&target, destination)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, destination);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlink copy unsupported on this platform",
        ))
    }
}

/// Attempts an APFS Copy-on-Write clone to a non-existent `staging_path` on macOS.
/// Clears `UF_IMMUTABLE | UF_APPEND` on the cloned staging file so subsequent rename/publish succeeds.
#[cfg(target_os = "macos")]
pub fn try_apfs_clone(source: &Path, staging_path: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    const CLONE_NOFOLLOW: libc::c_int = 0x0001;
    const CLONE_NOOWNERCOPY: libc::c_int = 0x0002;

    unsafe extern "C" {
        fn clonefile(
            src: *const libc::c_char,
            dst: *const libc::c_char,
            flags: libc::c_int,
        ) -> libc::c_int;
    }

    let src = CString::new(source.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in source path"))?;
    let dst = CString::new(staging_path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in staging path"))?;

    let rc = unsafe {
        clonefile(
            src.as_ptr(),
            dst.as_ptr(),
            CLONE_NOFOLLOW | CLONE_NOOWNERCOPY,
        )
    };
    if rc == 0 {
        // Clear immutable/append flags on staging so rename(2) does not fail with EPERM.
        macos_clear_immutable_flags_no_follow(staging_path);
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EXDEV | libc::ENOTSUP | libc::EINVAL | libc::EPERM) => Ok(false),
        _ => Err(err),
    }
}

/// Copies regular file data from `source` to a new file at `guard.path()`, arming `guard`
/// ONLY after exclusive creation succeeds so `Drop` can never delete a pre-existing file.
///
/// When `durable_sync` is `true` (e.g. cross-volume Move), flushes and syncs data to storage
/// before returning so the source is never deleted before the destination is durable.
pub fn copy_regular_file_to_staging(
    source: &Path,
    guard: &mut StagingGuard,
    source_meta: &Metadata,
    durable_sync: bool,
    gate: &ControlGate,
    progress: &ProgressTracker,
    on_progress: &mut dyn FnMut(),
) -> io::Result<bool> {
    if !gate.check_or_wait() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }

    #[cfg(windows)]
    {
        windows_copy_file2(
            source,
            guard,
            source_meta.len(),
            durable_sync,
            gate,
            progress,
            on_progress,
        )?;
        Ok(false)
    }

    #[cfg(target_os = "macos")]
    {
        if try_apfs_clone(source, guard.path())? {
            guard.arm();
            progress.record_logical_bytes(source_meta.len());
            on_progress();
            return Ok(true);
        }
        streaming_copy_to_staging(
            source,
            guard,
            source_meta,
            durable_sync,
            gate,
            progress,
            on_progress,
        )?;
        Ok(false)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        streaming_copy_to_staging(
            source,
            guard,
            source_meta,
            durable_sync,
            gate,
            progress,
            on_progress,
        )?;
        Ok(false)
    }
}

#[cfg(not(windows))]
fn streaming_copy_to_staging(
    source: &Path,
    guard: &mut StagingGuard,
    source_meta: &Metadata,
    durable_sync: bool,
    gate: &ControlGate,
    progress: &ProgressTracker,
    on_progress: &mut dyn FnMut(),
) -> io::Result<()> {
    let mut src_opts = OpenOptions::new();
    src_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        src_opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut reader = src_opts.open(source)?;

    let mut dst_opts = OpenOptions::new();
    dst_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Restrict staging file to owner-only while copying/paused so private files never leak.
        dst_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut writer = dst_opts.open(guard.path())?;
    // Exclusive creation succeeded; we now own this staging file.
    guard.arm();

    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut last_emit = Instant::now();
    loop {
        if !gate.check_or_wait() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let mut written = 0;
        while written < read {
            if !gate.check_or_wait() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            match writer.write(&buf[written..read]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write whole buffer",
                    ));
                }
                Ok(n) => {
                    written += n;
                    progress.record_io_bytes(n as u64);
                    if last_emit.elapsed() >= Duration::from_millis(100) {
                        on_progress();
                        last_emit = Instant::now();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    // Flush data BEFORE restoring metadata and restrictive permissions.
    writer.flush()?;

    // On macOS, copy ACL + STAT + XATTR via fcopyfile(COPYFILE_METADATA), then clear
    // UF_IMMUTABLE | UF_APPEND on the staging FD so rename(2) cannot fail with EPERM.
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        const COPYFILE_ACL: u32 = 1 << 0;
        const COPYFILE_STAT: u32 = 1 << 1;
        const COPYFILE_XATTR: u32 = 1 << 2;
        const COPYFILE_METADATA: u32 = COPYFILE_ACL | COPYFILE_STAT | COPYFILE_XATTR;
        unsafe extern "C" {
            fn fcopyfile(
                from: libc::c_int,
                to: libc::c_int,
                state: *mut libc::c_void,
                flags: u32,
            ) -> libc::c_int;
        }
        let rc = unsafe {
            fcopyfile(
                reader.as_raw_fd(),
                writer.as_raw_fd(),
                std::ptr::null_mut(),
                COPYFILE_METADATA,
            )
        };
        if rc != 0 {
            let err = io::Error::last_os_error();
            // Non-APFS targets (exFAT/SMB) may reject ACL/xattr; ignore ENOTSUP/EPERM/EINVAL.
            if !matches!(
                err.raw_os_error(),
                Some(libc::ENOTSUP | libc::EPERM | libc::EINVAL | libc::EACCES)
            ) {
                return Err(err);
            }
        }
        macos_clear_immutable_flags_fd(writer.as_raw_fd());
    }

    if let Ok(modified) = source_meta.modified() {
        let _ = writer.set_modified(modified);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = source_meta.permissions().mode() & 0o0777;
        let _ = writer.set_permissions(fs::Permissions::from_mode(mode));
    }

    if durable_sync {
        writer.sync_all()?;
    }

    Ok(())
}

/// Syncs a parent directory on Unix after an atomic rename during cross-volume Move.
pub fn sync_parent_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(f) = fs::File::open(dir) {
            let _ = f.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// Restores directory mtime and safe attributes ONLY for directories newly created
/// by the current transfer job. Never call on merged pre-existing directories.
pub fn finalize_new_directory(dst_dir: &Path, source_meta: &Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(modified) = source_meta.modified() {
            let _ = set_path_mtime_unix(dst_dir, modified);
        }
        let mode = source_meta.permissions().mode() & 0o0777;
        let _ = fs::set_permissions(dst_dir, fs::Permissions::from_mode(mode));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
            SetFileAttributesW,
        };
        if let Ok(modified) = source_meta.modified() {
            let _ = windows_set_dir_mtime(dst_dir, modified);
        }
        const COPYABLE_ATTRS: u32 =
            FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_ARCHIVE;
        let attrs = source_meta.file_attributes() & COPYABLE_ATTRS;
        if attrs != 0
            && let Ok(wide) = windows_extended_path(dst_dir)
        {
            unsafe {
                SetFileAttributesW(wide.as_ptr(), attrs);
            }
        }
    }
}

#[cfg(unix)]
fn set_path_mtime_unix(path: &Path, modified: SystemTime) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let duration = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let ts = libc::timespec {
        tv_sec: duration.as_secs() as libc::time_t,
        tv_nsec: duration.subsec_nanos() as libc::c_long,
    };
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        ts,
    ];
    let cpath = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in path"))?;
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            cpath.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Removes a file or symlink/junction without ever modifying symlink targets.
pub fn remove_file_or_link(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        windows_clear_readonly_attr(path);
        // Check FILE_ATTRIBUTE_DIRECTORY directly so directory symlinks and junctions
        // are always removed via remove_dir (Metadata::is_dir returns false for symlinks).
        if let Ok(meta) = fs::symlink_metadata(path)
            && (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return fs::remove_dir(path);
        }
    }
    #[cfg(target_os = "macos")]
    {
        macos_clear_immutable_flags_no_follow(path);
    }
    fs::remove_file(path)
}

/// Removes an empty directory without following symlinks.
pub fn remove_empty_dir(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        windows_clear_readonly_attr(path);
    }
    #[cfg(target_os = "macos")]
    {
        macos_clear_immutable_flags_no_follow(path);
    }
    fs::remove_dir(path)
}

#[cfg(target_os = "macos")]
fn macos_clear_immutable_flags_no_follow(path: &Path) {
    use std::ffi::CString;
    use std::os::macos::fs::MetadataExt;
    use std::os::unix::ffi::OsStrExt;
    const UF_IMMUTABLE: u32 = 0x0000_0002;
    const UF_APPEND: u32 = 0x0000_0004;
    const LOCK_MASK: u32 = UF_IMMUTABLE | UF_APPEND;
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.file_type().is_symlink()
        && meta.st_flags() & LOCK_MASK != 0
        && let Ok(cpath) = CString::new(path.as_os_str().as_bytes())
    {
        unsafe {
            libc::chflags(cpath.as_ptr(), meta.st_flags() & !LOCK_MASK);
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_clear_immutable_flags_fd(fd: libc::c_int) {
    const UF_IMMUTABLE: u32 = 0x0000_0002;
    const UF_APPEND: u32 = 0x0000_0004;
    const LOCK_MASK: u32 = UF_IMMUTABLE | UF_APPEND;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } == 0 && (st.st_flags & LOCK_MASK) != 0 {
        unsafe {
            libc::fchflags(fd, st.st_flags & !LOCK_MASK);
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_clear_immutable_flags_at(dir_fd: libc::c_int, name_cstr: &std::ffi::CStr, st_flags: u32) {
    const UF_IMMUTABLE: u32 = 0x0000_0002;
    const UF_APPEND: u32 = 0x0000_0004;
    const LOCK_MASK: u32 = UF_IMMUTABLE | UF_APPEND;
    if (st_flags & LOCK_MASK) == 0 {
        return;
    }
    let fd = unsafe {
        libc::openat(
            dir_fd,
            name_cstr.as_ptr(),
            libc::O_EVTONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd >= 0 {
        macos_clear_immutable_flags_fd(fd);
        unsafe {
            libc::close(fd);
        }
    }
}

/// Ensures a newly created directory is writable while children are being populated.
/// Never follows symlinks.
pub fn ensure_writable_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.is_dir()
            && !meta.file_type().is_symlink()
        {
            let mode = meta.permissions().mode();
            if mode & 0o200 == 0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
            }
        }
    }
    #[cfg(windows)]
    {
        windows_clear_readonly_attr(path);
    }
}

/// Verifies that no intermediate parent component below `root` is a symlink/junction redirect.
/// The final component is NOT rejected here so normal file/symlink conflict resolution can handle it.
pub fn check_parent_link_boundary(root: &Path, relative: &Path) -> io::Result<()> {
    use std::path::Component;
    let Some(parent_rel) = relative.parent() else {
        return Ok(());
    };
    let mut current = root.to_path_buf();
    for component in parent_rel.components() {
        match component {
            Component::Normal(name) => {
                current.push(name);
                match fs::symlink_metadata(&current) {
                    Ok(meta) => {
                        if is_link(&current, &meta)? {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                format!(
                                    "宛先パスの中間にリンクが含まれています: {}",
                                    current.display()
                                ),
                            ));
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e),
                }
            }
            Component::CurDir => continue,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "相対パスに不正な要素が含まれています",
                ));
            }
        }
    }
    Ok(())
}

/// FD-based recursive delete on Unix using batched `readdir` + `rewinddir` (safe on APFS),
/// `openat(O_DIRECTORY | O_NOFOLLOW)`, `fstat` (`st_dev` + Linux `stx_mnt_id` mount boundary),
/// macOS `fchflags` immutable clearing, and bounded FD recursion depth.
#[cfg(unix)]
pub fn unix_delete_dir_fd_based(
    dir_path: &Path,
    gate: &ControlGate,
    on_issue: &mut impl FnMut(PathBuf, String),
) -> UnixDeleteOutcome {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(cpath) = CString::new(dir_path.as_os_str().as_bytes()) else {
        on_issue(
            dir_path.to_path_buf(),
            "パスにNUL文字が含まれています".into(),
        );
        return UnixDeleteOutcome::RetainedWithIssues;
    };
    let fd = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::NotFound {
            return UnixDeleteOutcome::Removed;
        }
        on_issue(
            dir_path.to_path_buf(),
            format!("フォルダーを開けません: {err}"),
        );
        return UnixDeleteOutcome::RetainedWithIssues;
    }

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        on_issue(
            dir_path.to_path_buf(),
            format!("フォルダー情報を取得できません: {err}"),
        );
        return UnixDeleteOutcome::RetainedWithIssues;
    }
    let root_dev = st.st_dev;
    #[cfg(target_os = "linux")]
    let root_mnt_id = linux_fd_mount_id(fd);
    #[cfg(not(target_os = "linux"))]
    let root_mnt_id: Option<u64> = None;

    #[cfg(target_os = "macos")]
    macos_clear_immutable_flags_fd(fd);

    if (st.st_mode & 0o200) == 0 {
        unsafe {
            libc::fchmod(fd, (st.st_mode & 0o7777) | 0o700);
        }
    }

    let child_outcome =
        unix_delete_dir_children_fd(fd, dir_path, root_dev, root_mnt_id, gate, 0, on_issue);
    match child_outcome {
        UnixDeleteOutcome::Aborted => UnixDeleteOutcome::Aborted,
        UnixDeleteOutcome::RetainedWithIssues => UnixDeleteOutcome::RetainedWithIssues,
        UnixDeleteOutcome::Removed => match remove_empty_dir(dir_path) {
            Ok(()) => UnixDeleteOutcome::Removed,
            Err(e) if e.kind() == io::ErrorKind::NotFound => UnixDeleteOutcome::Removed,
            Err(e) => {
                on_issue(
                    dir_path.to_path_buf(),
                    format!("フォルダーを削除できません: {e}"),
                );
                UnixDeleteOutcome::RetainedWithIssues
            }
        },
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnixDeleteOutcome {
    Removed,
    RetainedWithIssues,
    Aborted,
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn unix_delete_dir_children_fd(
    dir_fd: libc::c_int,
    dir_path: &Path,
    root_dev: libc::dev_t,
    root_mnt_id: Option<u64>,
    gate: &ControlGate,
    depth: usize,
    on_issue: &mut impl FnMut(PathBuf, String),
) -> UnixDeleteOutcome {
    use std::collections::HashSet;
    use std::ffi::{CStr, CString, OsStr};
    use std::os::unix::ffi::OsStrExt;

    const BATCH_SIZE: usize = 512;

    if depth >= MAX_DELETE_FD_DEPTH {
        unsafe { libc::close(dir_fd) };
        on_issue(
            dir_path.to_path_buf(),
            "フォルダーの階層が深すぎます".into(),
        );
        return UnixDeleteOutcome::RetainedWithIssues;
    }

    let dir_ptr = unsafe { libc::fdopendir(dir_fd) };
    if dir_ptr.is_null() {
        let err = io::Error::last_os_error();
        unsafe { libc::close(dir_fd) };
        on_issue(
            dir_path.to_path_buf(),
            format!("フォルダーを読み取れません: {err}"),
        );
        return UnixDeleteOutcome::RetainedWithIssues;
    }

    let mut had_error = false;
    let mut aborted = false;
    // Track entries that failed deletion so rewinddir never loops infinitely on them.
    let mut failed_names: HashSet<Vec<u8>> = HashSet::new();

    loop {
        if !gate.check_or_wait() {
            aborted = true;
            break;
        }

        // Collect a bounded batch BEFORE calling unlinkat so APFS/ext4 directory mutation
        // never causes readdir to skip entries.
        let mut batch: Vec<CString> = Vec::new();
        let mut saw_more = false;
        loop {
            set_errno(0);
            let entry = unsafe { libc::readdir(dir_ptr) };
            if entry.is_null() {
                let err = io::Error::last_os_error();
                if err.raw_os_error().unwrap_or(0) != 0 {
                    had_error = true;
                    on_issue(
                        dir_path.to_path_buf(),
                        format!("フォルダー内の項目を読み取れません: {err}"),
                    );
                }
                break;
            }
            let name_cstr = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let name_bytes = name_cstr.to_bytes();
            if name_bytes == b"." || name_bytes == b".." || failed_names.contains(name_bytes) {
                continue;
            }
            if batch.len() >= BATCH_SIZE {
                saw_more = true;
                break;
            }
            batch.push(name_cstr.to_owned());
        }

        if batch.is_empty() {
            break;
        }

        let mut made_progress = false;
        for name_cstr in batch {
            if !gate.check_or_wait() {
                aborted = true;
                break;
            }
            let name_bytes = name_cstr.as_bytes();
            let child_path = dir_path.join(OsStr::from_bytes(name_bytes));

            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe {
                libc::fstatat(
                    dir_fd,
                    name_cstr.as_ptr(),
                    &mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::NotFound {
                    had_error = true;
                    failed_names.insert(name_bytes.to_vec());
                    on_issue(child_path, format!("項目を確認できません: {err}"));
                } else {
                    made_progress = true;
                }
                continue;
            }

            let is_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
            if !is_dir {
                #[cfg(target_os = "macos")]
                macos_clear_immutable_flags_at(dir_fd, &name_cstr, st.st_flags);

                if unsafe { libc::unlinkat(dir_fd, name_cstr.as_ptr(), 0) } != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::NotFound {
                        had_error = true;
                        failed_names.insert(name_bytes.to_vec());
                        on_issue(child_path, format!("削除できません: {err}"));
                    } else {
                        made_progress = true;
                    }
                } else {
                    made_progress = true;
                }
                continue;
            }

            if st.st_dev != root_dev {
                had_error = true;
                failed_names.insert(name_bytes.to_vec());
                on_issue(
                    child_path,
                    "別のマウントポイント配下は自動削除しません".into(),
                );
                continue;
            }

            let child_fd = unsafe {
                libc::openat(
                    dir_fd,
                    name_cstr.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if child_fd < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::NotFound {
                    had_error = true;
                    failed_names.insert(name_bytes.to_vec());
                    on_issue(child_path, format!("サブフォルダーを開けません: {err}"));
                } else {
                    made_progress = true;
                }
                continue;
            }

            let mut child_st: libc::stat = unsafe { std::mem::zeroed() };
            let fstat_ok = unsafe { libc::fstat(child_fd, &mut child_st) } == 0;
            let same_mount = fstat_ok && child_st.st_dev == root_dev && {
                #[cfg(target_os = "linux")]
                {
                    match (root_mnt_id, linux_fd_mount_id(child_fd)) {
                        (Some(r), Some(c)) => r == c,
                        _ => true,
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = root_mnt_id;
                    true
                }
            };
            if !same_mount {
                unsafe { libc::close(child_fd) };
                had_error = true;
                failed_names.insert(name_bytes.to_vec());
                on_issue(
                    child_path,
                    "別のマウントポイント配下は自動削除しません".into(),
                );
                continue;
            }

            #[cfg(target_os = "macos")]
            macos_clear_immutable_flags_fd(child_fd);

            if (child_st.st_mode & 0o200) == 0 {
                unsafe {
                    libc::fchmod(child_fd, (child_st.st_mode & 0o7777) | 0o700);
                }
            }

            match unix_delete_dir_children_fd(
                child_fd,
                &child_path,
                root_dev,
                root_mnt_id,
                gate,
                depth + 1,
                on_issue,
            ) {
                UnixDeleteOutcome::Aborted => {
                    aborted = true;
                    break;
                }
                UnixDeleteOutcome::RetainedWithIssues => {
                    had_error = true;
                    failed_names.insert(name_bytes.to_vec());
                }
                UnixDeleteOutcome::Removed => {
                    if unsafe { libc::unlinkat(dir_fd, name_cstr.as_ptr(), libc::AT_REMOVEDIR) }
                        != 0
                    {
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::NotFound {
                            had_error = true;
                            failed_names.insert(name_bytes.to_vec());
                            on_issue(child_path, format!("フォルダーを削除できません: {err}"));
                        } else {
                            made_progress = true;
                        }
                    } else {
                        made_progress = true;
                    }
                }
            }
        }

        if aborted || !made_progress || (!saw_more && failed_names.is_empty()) {
            if !aborted && made_progress {
                // Rewind once more to catch any entries shifted by unlinkat.
                unsafe { libc::rewinddir(dir_ptr) };
                continue;
            }
            break;
        }
        unsafe { libc::rewinddir(dir_ptr) };
    }

    unsafe {
        libc::closedir(dir_ptr);
    }

    if aborted {
        UnixDeleteOutcome::Aborted
    } else if had_error {
        UnixDeleteOutcome::RetainedWithIssues
    } else {
        UnixDeleteOutcome::Removed
    }
}

#[cfg(unix)]
fn set_errno(val: libc::c_int) {
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location() = val;
    }
    #[cfg(target_os = "macos")]
    unsafe {
        *libc::__error() = val;
    }
}

#[cfg(windows)]
fn windows_file_id(path: &Path) -> Option<(u32, u64)> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileInformationByHandle,
    };

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return None;
    }
    let file_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    Some((info.dwVolumeSerialNumber, file_index))
}

#[cfg(windows)]
fn windows_clear_readonly_attr(path: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_READONLY, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
    };
    let Ok(wide) = windows_extended_path(path) else {
        return;
    };
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_READONLY) != 0 {
        unsafe {
            SetFileAttributesW(wide.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY);
        }
    }
}

#[cfg(windows)]
fn windows_set_dir_mtime(path: &Path, modified: SystemTime) -> io::Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, SetFileTime,
    };
    const UNIX_TO_WIN_SECS: u64 = 11_644_473_600;
    let dur = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = dur
        .as_secs()
        .saturating_add(UNIX_TO_WIN_SECS)
        .saturating_mul(10_000_000)
        .saturating_add((dur.subsec_nanos() / 100) as u64);
    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let dir = OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if unsafe { SetFileTime(dir.as_raw_handle(), std::ptr::null(), std::ptr::null(), &ft) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn windows_reparse_tag(path: &Path) -> io::Result<u32> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };

    let file = OpenOptions::new()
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
        return Err(io::Error::last_os_error());
    }
    Ok(if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        info.ReparseTag
    } else {
        0
    })
}

/// Converts any path to a normalized extended-length UTF-16 NUL-terminated path (`\\?\...` or `\\?\UNC\...`)
/// via `GetFullPathNameW` so relative paths, `/` separators, and `.`/`..` components are never corrupted.
#[cfg(windows)]
fn windows_extended_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;

    let mut raw: Vec<u16> = path.as_os_str().encode_wide().collect();
    if raw.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL byte in path",
        ));
    }
    if raw.len() >= 4
        && raw[0] == b'\\' as u16
        && raw[1] == b'\\' as u16
        && (raw[2] == b'?' as u16 || raw[2] == b'.' as u16)
        && raw[3] == b'\\' as u16
    {
        raw.push(0);
        return Ok(raw);
    }
    raw.push(0);

    let needed =
        unsafe { GetFullPathNameW(raw.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut()) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut full = vec![0u16; needed as usize];
    let written = unsafe {
        GetFullPathNameW(
            raw.as_ptr(),
            full.len() as u32,
            full.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    if written == 0 || written as usize >= full.len() {
        return Err(io::Error::last_os_error());
    }
    full.truncate(written as usize);

    if full.len() >= 4
        && full[0] == b'\\' as u16
        && full[1] == b'\\' as u16
        && (full[2] == b'?' as u16 || full[2] == b'.' as u16)
        && full[3] == b'\\' as u16
    {
        full.push(0);
        return Ok(full);
    }
    if full.len() >= 2 && full[0] == b'\\' as u16 && full[1] == b'\\' as u16 {
        let mut out: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
        out.extend_from_slice(&full[2..]);
        out.push(0);
        return Ok(out);
    }
    let mut out: Vec<u16> = r"\\?\".encode_utf16().collect();
    out.extend_from_slice(&full);
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
fn windows_copy_file2(
    source: &Path,
    guard: &mut StagingGuard,
    expected_len: u64,
    durable_sync: bool,
    gate: &ControlGate,
    progress: &ProgressTracker,
    on_progress: &mut dyn FnMut(),
) -> io::Result<()> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::S_OK;
    use windows_sys::Win32::Storage::FileSystem::{
        COPYFILE2_CALLBACK_CHUNK_FINISHED, COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE,
        COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE,
        CopyFile2,
    };
    const COPY_FILE_FAIL_IF_EXISTS: u32 = 0x0000_0001;

    struct CopyCtx<'a> {
        gate: &'a ControlGate,
        progress: &'a ProgressTracker,
        on_progress: &'a mut dyn FnMut(),
        last_bytes: u64,
        last_emit: Instant,
    }

    unsafe extern "system" fn callback(
        message: *const COPYFILE2_MESSAGE,
        context: *const c_void,
    ) -> COPYFILE2_MESSAGE_ACTION {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if message.is_null() || context.is_null() {
                return COPYFILE2_PROGRESS_CONTINUE;
            }
            let ctx = unsafe { &mut *(context as *mut CopyCtx<'_>) };
            if !ctx.gate.check_or_wait() {
                return COPYFILE2_PROGRESS_CANCEL;
            }
            let msg = unsafe { &*message };
            if msg.Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
                let transferred = unsafe { msg.Info.ChunkFinished.uliTotalBytesTransferred };
                let delta = transferred.saturating_sub(ctx.last_bytes);
                ctx.last_bytes = transferred;
                ctx.progress.record_io_bytes(delta);
                if ctx.last_emit.elapsed() >= Duration::from_millis(100) {
                    (ctx.on_progress)();
                    ctx.last_emit = Instant::now();
                }
            }
            COPYFILE2_PROGRESS_CONTINUE
        }));
        res.unwrap_or(COPYFILE2_PROGRESS_CANCEL)
    }

    let src = windows_extended_path(source)?;
    let dst = windows_extended_path(guard.path())?;
    let mut ctx = CopyCtx {
        gate,
        progress,
        on_progress,
        last_bytes: 0,
        last_emit: Instant::now(),
    };
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(callback),
        pvCallbackContext: (&mut ctx as *mut CopyCtx<'_>).cast(),
    };

    let hr = unsafe { CopyFile2(src.as_ptr(), dst.as_ptr(), &params) };
    if hr != S_OK {
        if gate.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let hr_u32 = hr as u32;
        if (hr_u32 & 0xFFFF_0000) == 0x8007_0000 {
            return Err(io::Error::from_raw_os_error((hr_u32 & 0xFFFF) as i32));
        }
        return Err(io::Error::other(format!(
            "CopyFile2 HRESULT 0x{hr_u32:08x}"
        )));
    }
    // CopyFile2 succeeded with COPY_FILE_FAIL_IF_EXISTS; we now exclusively own this staging file.
    guard.arm();

    if durable_sync {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_READONLY, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
            SetFileAttributesW,
        };

        struct ReadonlyRestoreGuard<'a> {
            wide_path: &'a [u16],
            restore_attrs: Option<u32>,
        }

        impl Drop for ReadonlyRestoreGuard<'_> {
            fn drop(&mut self) {
                if let Some(attrs) = self.restore_attrs {
                    unsafe {
                        SetFileAttributesW(self.wide_path.as_ptr(), attrs);
                    }
                }
            }
        }

        // Clear FILE_ATTRIBUTE_READONLY only if present so FlushFileBuffers can open for write,
        // and always restore it via RAII regardless of sync_all() outcome.
        let pre_attrs = unsafe { GetFileAttributesW(dst.as_ptr()) };
        let mut _ro_guard = ReadonlyRestoreGuard {
            wide_path: &dst,
            restore_attrs: None,
        };
        if pre_attrs != INVALID_FILE_ATTRIBUTES && (pre_attrs & FILE_ATTRIBUTE_READONLY) != 0 {
            if unsafe { SetFileAttributesW(dst.as_ptr(), pre_attrs & !FILE_ATTRIBUTE_READONLY) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            _ro_guard.restore_attrs = Some(pre_attrs);
        }

        let extended_dst = PathBuf::from(std::ffi::OsString::from_wide(
            &dst[..dst.len().saturating_sub(1)],
        ));
        let file = OpenOptions::new().write(true).open(&extended_dst)?;
        file.sync_all()?;
        drop(file);
    }

    if expected_len > ctx.last_bytes {
        let remainder = expected_len - ctx.last_bytes;
        if ctx.last_bytes == 0 {
            progress.record_logical_bytes(remainder);
        } else {
            progress.record_io_bytes(remainder);
        }
    }
    Ok(())
}

/// Creates a unique staging path inside `parent` without pre-creating the file on disk.
pub fn unique_staging_path(parent: &Path, seq: u64) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    parent.join(format!(
        ".skylis-copy-{}-{stamp:x}-{seq}.tmp",
        std::process::id()
    ))
}

/// RAII guard for an owned staging file path. Starts **unarmed** and is armed ONLY after
/// exclusive creation succeeds, preventing `Drop` from ever deleting a pre-existing file.
pub struct StagingGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingGuard {
    pub fn unarmed(path: PathBuf) -> Self {
        Self { path, armed: false }
    }

    pub fn arm(&mut self) {
        self.armed = true;
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = remove_file_or_link(&self.path);
        }
    }
}
