use std::{
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

fn temp_path(path: &Path) -> PathBuf {
    let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(format!(".{pid}.{seq}.tmp"));
    path.with_file_name(name)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "保存先がありません")
    })?;
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)?;
    }
    write_via(path, &temp_path(path), bytes)
}

fn write_via(path: &Path, temporary: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Only clean up a file we created. PIDs can be reused after a crash.
    let mut file = std::fs::File::create_new(temporary)?;
    let write = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace_file(temporary, path)
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    write
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: owned NUL-terminated wide paths remain valid for the duration of MoveFileExW.
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_temporary_file_is_never_overwritten_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let temporary = temp_path(&path);
        std::fs::write(&temporary, b"other").unwrap();
        std::fs::write(&path, b"previous").unwrap();
        assert_eq!(
            write_via(&path, &temporary, b"new").unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(temporary).unwrap(), b"other");
        assert_eq!(std::fs::read(path).unwrap(), b"previous");
    }

    #[test]
    fn write_atomic_creates_replaces_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("data.conf");
        write_atomic(&path, b"first").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn write_atomic_cleans_up_temp_file_on_replace_failure() {
        let dir = tempfile::tempdir().unwrap();
        let target_dir = dir.path().join("occupied");
        std::fs::create_dir(&target_dir).unwrap();
        assert!(write_atomic(&target_dir, b"payload").is_err());
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("occupied")]);
    }

    #[test]
    fn temp_path_is_unique_across_consecutive_calls() {
        let path = Path::new("/tmp/skylis/settings.conf");
        let first = temp_path(path);
        let second = temp_path(path);
        assert_ne!(first, second);
        let pid = std::process::id().to_string();
        assert!(first.to_string_lossy().contains(&pid));
        assert!(second.to_string_lossy().contains(&pid));
    }
}
