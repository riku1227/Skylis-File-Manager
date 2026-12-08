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
use std::time::SystemTime;

/// Chunk size for streaming copies (1 MiB, aligned to both 4 KiB and 16 KiB pages).
pub const STREAM_CHUNK_BYTES: usize = 1024 * 1024;

/// Fingerprint used to verify that a source entry was not replaced or modified
/// before removing it at the end of a cross-volume Move.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileIdentity {
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub is_symlink: bool,
    pub is_dir: bool,
}

impl FileIdentity {
    pub fn from_metadata(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            #[cfg(unix)]
            dev: meta.dev(),
            #[cfg(unix)]
            ino: meta.ino(),
            len: meta.len(),
            modified: meta.modified().ok(),
            is_symlink: meta.file_type().is_symlink(),
            is_dir: meta.is_dir(),
        }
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
        // FILE_ATTRIBUTE_RECALL_ON_OPEN (0x00040000) | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS (0x00400000)
        const RECALL_MASK: u32 = 0x0004_0000 | 0x0040_0000;
        meta.file_attributes() & RECALL_MASK != 0
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        // SF_DATALESS = 0x40000000
        const SF_DATALESS: u32 = 0x4000_0000;
        meta.st_flags() & SF_DATALESS != 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = meta;
        false
    }
}

/// Returns the device/volume identifier for mount-boundary checks during recursive delete.
#[cfg(unix)]
pub fn device_id(meta: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.dev()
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
            if err.raw_os_error() == Some(libc::ENOTSUP) {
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
            if matches!(
                err.raw_os_error(),
                Some(libc::ENOSYS | libc::EOPNOTSUPP | libc::EINVAL)
            ) {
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
    // Fallback for FAT32/exFAT/FUSE filesystems that do not support RENAME_NOREPLACE / RENAME_EXCL.
    // For regular files, hard-link + unlink is atomic where supported; otherwise check symlink_metadata.
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    if fs::hard_link(source, destination).is_ok() {
        let _ = fs::remove_file(source);
        return Ok(());
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    fs::rename(source, destination)
}

/// Replaces `destination` with `source` ONLY after explicit user conflict approval.
pub fn rename_replace_approved(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
        // Clear read-only attribute on destination only after explicit replacement approval.
        clear_readonly_if_needed(destination);
        let src = windows_extended_path(source)?;
        let dst = windows_extended_path(destination)?;
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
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
        // ERROR_NOT_SAME_DEVICE = 17
        err.raw_os_error() == Some(17)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = err;
        false
    }
}

/// Copies a symlink itself (not its target) to `destination` without following it.
pub fn copy_symlink(source: &Path, destination: &Path) -> io::Result<()> {
    let target = fs::read_link(source)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, destination)
    }
    #[cfg(windows)]
    {
        let is_dir_link = fs::metadata(source).is_ok_and(|m| m.is_dir());
        if is_dir_link {
            std::os::windows::fs::symlink_dir(&target, destination)
        } else {
            std::os::windows::fs::symlink_file(&target, destination)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, destination);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlink copy unsupported on this platform",
        ))
    }
}

/// Attempts an APFS Copy-on-Write clone to a non-existent `staging_path` on macOS.
/// Returns `Ok(true)` if cloned, `Ok(false)` if unsupported / cross-volume (caller should fall back).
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
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EXDEV | libc::ENOTSUP | libc::EINVAL | libc::EPERM) => Ok(false),
        _ => Err(err),
    }
}

/// Copies regular file data from `source` to a new file at `staging_path`.
///
/// - On Windows: uses `CopyFile2` (creating `staging_path` exclusively via `COPY_FILE_FAIL_IF_EXISTS`,
///   avoiding the `HIDDEN` pre-creation conflict, preserving ADS, and checking `ControlGate` in the
///   progress callback).
/// - On macOS: tries APFS `clonefile` first; on cross-volume / non-APFS falls back to streaming copy
///   with pause/cancel checks and preserves permissions/timestamps.
/// - On Linux/other Unix: streaming copy with pause/cancel checks and preserves permissions/timestamps.
///
/// Returns `Ok(true)` if copied via instant CoW clone, `Ok(false)` if copied via I/O.
pub fn copy_regular_file_to_staging(
    source: &Path,
    staging_path: &Path,
    source_meta: &Metadata,
    gate: &ControlGate,
    progress: &ProgressTracker,
) -> io::Result<bool> {
    if !gate.check_or_wait() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }

    #[cfg(windows)]
    {
        let _ = source_meta;
        windows_copy_file2(source, staging_path, gate, progress)?;
        Ok(false)
    }

    #[cfg(target_os = "macos")]
    {
        if try_apfs_clone(source, staging_path)? {
            progress.record_logical_bytes(source_meta.len());
            return Ok(true);
        }
        streaming_copy_to_staging(source, staging_path, source_meta, gate, progress)?;
        Ok(false)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        streaming_copy_to_staging(source, staging_path, source_meta, gate, progress)?;
        Ok(false)
    }
}

#[cfg(not(windows))]
fn streaming_copy_to_staging(
    source: &Path,
    staging_path: &Path,
    source_meta: &Metadata,
    gate: &ControlGate,
    progress: &ProgressTracker,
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
        dst_opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut writer = dst_opts.open(staging_path)?;

    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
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
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    // Preserve modified timestamp before applying restrictive permissions.
    if let Ok(modified) = source_meta.modified() {
        let _ = writer.set_modified(modified);
    }
    writer.flush()?;

    // Apply source permissions (preserving executable bits; stripping setuid/setgid for safety).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = source_meta.permissions().mode() & 0o0777;
        let _ = writer.set_permissions(fs::Permissions::from_mode(mode));
    }

    Ok(())
}

/// Restores directory mtime and read-only permissions ONLY for directories newly created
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
            FILE_ATTRIBUTE_READONLY, SetFileAttributesW,
        };
        if source_meta.file_attributes() & FILE_ATTRIBUTE_READONLY != 0 {
            if let Ok(wide) = windows_extended_path(dst_dir) {
                unsafe {
                    SetFileAttributesW(wide.as_ptr(), source_meta.file_attributes());
                }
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

/// Removes a file or symlink, clearing read-only attribute if needed (only called for approved deletions).
pub fn remove_file_or_link(path: &Path) -> io::Result<()> {
    clear_readonly_if_needed(path);
    #[cfg(windows)]
    {
        // On Windows, directory symlinks/junctions are removed with remove_dir.
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.is_dir()
        {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

/// Removes an empty directory, clearing read-only attribute if needed.
pub fn remove_empty_dir(path: &Path) -> io::Result<()> {
    clear_readonly_if_needed(path);
    fs::remove_dir(path)
}

fn clear_readonly_if_needed(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

/// Ensures a newly created directory is writable while children are being populated.
pub fn ensure_writable_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::symlink_metadata(path) {
            let mode = meta.permissions().mode();
            if mode & 0o200 == 0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
            }
        }
    }
    #[cfg(windows)]
    {
        clear_readonly_if_needed(path);
    }
}

/// Verifies that no component below `root` is a symlink/junction redirect.
pub fn check_relative_link_boundary(root: &Path, relative: &Path) -> io::Result<()> {
    use std::path::Component;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                current.push(name);
                match fs::symlink_metadata(&current) {
                    Ok(meta) => {
                        if is_link(&current, &meta)? {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                format!("宛先パスにリンクが含まれています: {}", current.display()),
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

#[cfg(windows)]
fn windows_extended_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL byte in path",
        ));
    }
    // Already verbatim (\\?\) or device path (\\.\)
    if wide.len() >= 4
        && wide[0] == b'\\' as u16
        && wide[1] == b'\\' as u16
        && (wide[2] == b'?' as u16 || wide[2] == b'.' as u16)
        && wide[3] == b'\\' as u16
    {
        let mut out = wide;
        out.push(0);
        return Ok(out);
    }
    // UNC path \\server\share -> \\?\UNC\server\share
    if wide.len() >= 2 && wide[0] == b'\\' as u16 && wide[1] == b'\\' as u16 {
        let mut out: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
        out.extend_from_slice(&wide[2..]);
        out.push(0);
        return Ok(out);
    }
    let mut out: Vec<u16> = r"\\?\".encode_utf16().collect();
    out.extend_from_slice(&wide);
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
fn windows_copy_file2(
    source: &Path,
    staging_path: &Path,
    gate: &ControlGate,
    progress: &ProgressTracker,
) -> io::Result<()> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::S_OK;
    use windows_sys::Win32::Storage::FileSystem::{
        COPYFILE2_CALLBACK_CHUNK_FINISHED, COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE,
        COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE,
        CopyFile2,
    };
    const COPY_FILE_FAIL_IF_EXISTS: u32 = 0x0000_0001;
    const COPY_FILE_COPY_SYMLINK: u32 = 0x0000_0800;

    struct CopyCtx<'a> {
        gate: &'a ControlGate,
        progress: &'a ProgressTracker,
        last_bytes: u64,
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
            }
            COPYFILE2_PROGRESS_CONTINUE
        }));
        res.unwrap_or(COPYFILE2_PROGRESS_CANCEL)
    }

    let src = windows_extended_path(source)?;
    let dst = windows_extended_path(staging_path)?;
    let mut ctx = CopyCtx {
        gate,
        progress,
        last_bytes: 0,
    };
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_COPY_SYMLINK,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(callback),
        pvCallbackContext: (&mut ctx as *mut CopyCtx<'_>).cast(),
    };

    let hr = unsafe { CopyFile2(src.as_ptr(), dst.as_ptr(), &params) };
    if hr != S_OK {
        if gate.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        return Err(io::Error::from_raw_os_error(hr & 0xFFFF));
    }
    Ok(())
}

/// Creates a unique staging path inside `parent` without pre-creating the file on disk
/// (so both Windows `CopyFile2(FAIL_IF_EXISTS)` and macOS `clonefile` can create it exclusively).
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

/// RAII guard for an owned staging file path that removes it on drop unless disarmed on publish.
pub struct StagingGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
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
