//! Windows pCloud Drive detection. All probes run on the prefetch worker.

use std::{
    fs::{self, File, OpenOptions},
    io,
    mem::size_of_val,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
            FILE_NAME_OPENED, FILE_TYPE_DISK, GetDriveTypeW, GetFileInformationByHandle,
            GetFileType, GetFinalPathNameByHandleW, GetVolumeInformationW, QueryDosDeviceW,
            VOLUME_NAME_DOS,
        },
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    },
    core::w,
};

const DRIVE_REMOVABLE: u32 = 2;

fn drive_root(root: &str) -> Option<u8> {
    match root.as_bytes() {
        [letter, b':', b'\\' | b'/'] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

fn configured_drive() -> Option<u8> {
    let mut drive = [0u16; 4];
    let mut bytes = size_of_val(&drive) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\pCloud"),
            w!("SyncDrive"),
            RRF_RT_REG_SZ,
            null_mut(),
            drive.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS || bytes as usize != size_of_val(&drive) || drive[3] != 0 {
        return None;
    }
    drive_root(&String::from_utf16(&drive[..3]).ok()?)
}

// Inspect the original spelling before Path::components can discard ".".
fn path_drive(path: &Path, directory: bool) -> Option<u8> {
    let raw = path.to_str()?;
    let path = match raw.strip_prefix(r"\\?\") {
        Some(verbatim) if verbatim.contains('/') => return None,
        Some(verbatim) => verbatim,
        None => raw,
    };
    let drive = drive_root(path.get(..3)?)?;
    let tail = &path[3..];
    if directory && tail.is_empty() {
        return Some(drive);
    }
    let tail = if directory {
        tail.strip_suffix(['\\', '/']).unwrap_or(tail)
    } else {
        tail
    };
    // Also rejects ADS, DOS device names, dot segments and trailing spaces/dots.
    tail.split(['\\', '/'])
        .all(|name| crate::naming::validate_name(name).is_ok())
        .then_some(drive)
}

fn wide_string(buffer: &[u16]) -> Option<String> {
    let end = buffer.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&buffer[..end]).ok()
}

// The Windows client exposes \Device\{GUID}#n#n. Never pin the per-mount
// identifier. Physical USB volumes, SUBST aliases and redirectors have other
// targets even if a stale SyncDrive and a reused volume label both match.
fn virtual_device(target: &str) -> bool {
    let Some((id, indices)) = target
        .strip_prefix(r"\Device\{")
        .and_then(|s| s.split_once("}#"))
    else {
        return false;
    };
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
        && indices.split_once('#').is_some_and(|(a, b)| {
            [a, b]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn matches_volume(kind: u32, label: &str, filesystem: &str) -> bool {
    kind == DRIVE_REMOVABLE
        && label.eq_ignore_ascii_case("pCloud Drive")
        && filesystem.eq_ignore_ascii_case("exFAT")
}

fn mounted_serial(drive: u8) -> Option<u32> {
    if drive != configured_drive()? {
        return None;
    }
    let name = [u16::from(drive), b':' as u16, 0];
    let mut target = [0u16; 512];
    if unsafe { QueryDosDeviceW(name.as_ptr(), target.as_mut_ptr(), target.len() as u32) } == 0 {
        return None;
    }
    let device = wide_string(&target)?;
    if !virtual_device(&device) {
        return None;
    }
    let root = [name[0], name[1], b'\\' as u16, 0];
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    let mut label = [0u16; 261];
    let mut filesystem = [0u16; 261];
    let mut serial = 0;
    if unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            &mut serial,
            null_mut(),
            null_mut(),
            filesystem.as_mut_ptr(),
            filesystem.len() as u32,
        )
    } == 0
    {
        return None;
    }
    matches_volume(kind, &wide_string(&label)?, &wide_string(&filesystem)?).then_some(serial)
}

fn plain_entry(attributes: u32, directory: bool) -> bool {
    // pCloud can report zero for ordinary files instead of FILE_ATTRIBUTE_NORMAL.
    attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) == 0
        && (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory
}

fn checked_volume(path: &Path, directory: bool) -> Option<u32> {
    let serial = mounted_serial(path_drive(path, directory)?)?;
    // Check from the root down so an existing junction is never traversed
    // while probing the next component.
    let ancestors: Vec<_> = path.ancestors().collect();
    for (index, entry) in ancestors.iter().enumerate().rev() {
        let attributes = fs::symlink_metadata(entry).ok()?.file_attributes();
        if !plain_entry(attributes, directory || index != 0) {
            return None;
        }
    }
    Some(serial)
}

pub(super) fn is_pcloud_directory(path: &Path) -> bool {
    checked_volume(path, true).is_some()
}

fn same_path(input: &Path, opened: &str) -> bool {
    let Some(path) = input.to_str() else {
        return false;
    };
    let Some(opened) = opened.strip_prefix(r"\\?\") else {
        return false;
    };
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.replace('/', "\\").eq_ignore_ascii_case(opened)
}

pub(super) fn open_regular(path: &Path) -> io::Result<File> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let serial = checked_volume(path, false).ok_or_else(denied)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)?;
    let handle = file.as_raw_handle();
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return Err(denied());
    }

    // Recheck the opened object before any reads, even if the drive or an
    // ancestor was replaced while opening. pCloud's NT device path can differ
    // from QueryDosDeviceW's target, so compare the DOS path and volume serial.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwVolumeSerialNumber != serial || !plain_entry(info.dwFileAttributes, false) {
        return Err(denied());
    }
    let mut name = vec![0u16; path.as_os_str().len() + 5]; // \\?\ prefix and NUL
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            name.as_mut_ptr(),
            name.len() as u32,
            VOLUME_NAME_DOS | FILE_NAME_OPENED,
        )
    } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= name.len() || !wide_string(&name).is_some_and(|opened| same_path(path, &opened)) {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opened_path_must_stay_on_the_same_drive_in_the_same_directory() {
        let path = Path::new("s:/写真/a.png");
        assert!(same_path(path, r"\\?\S:\写真\a.png"));
        assert!(!same_path(path, r"\\?\T:\写真\a.png"));
        assert!(!same_path(path, r"\\?\S:\写真2\a.png"));
        assert!(!same_path(path, r"\\?\UNC\host\写真\a.png"));
    }

    #[test]
    fn requires_an_absolute_disk_path_with_unambiguous_components() {
        assert_eq!(drive_root(r"s:\"), Some(b'S'));
        assert_eq!(drive_root(r"S:\other"), None);
        assert_eq!(path_drive(Path::new(r"S:\"), true), Some(b'S'));
        assert_eq!(
            path_drive(Path::new(r"\\?\s:\写真\a.png"), false),
            Some(b'S')
        );
        assert_eq!(path_drive(Path::new("F:/photos/"), true), Some(b'F'));
        for path in [
            r"\\host\share\a.png",
            r"\\?\UNC\host\share\a.png",
            r"\\.\S:\a.png",
            r"S:photo.png",
            r"\photo.png",
            r"S:\..\a.png",
            r"S:\.\a.png",
            r"S:\a.jpg:stream",
            r"S:\NUL.png",
            r"S:\folder. \a.png",
            r"\\?\S:\folder/a.png",
        ] {
            assert_eq!(path_drive(Path::new(path), false), None, "{path}");
            assert_eq!(path_drive(Path::new(path), true), None, "{path}");
        }
        assert_eq!(path_drive(Path::new(r"S:\"), false), None);
        assert_eq!(path_drive(Path::new(r"S:\a.png\"), false), None);
    }

    #[test]
    fn rejects_other_devices_and_lookalike_volumes() {
        assert!(virtual_device(
            r"\Device\{12345678-abcd-4567-8901-123456789abc}#0#1"
        ));
        for name in [
            r"\Device\HarddiskVolume3",
            r"\Device\Mup",
            r"\??\D:\folder",
            r"\Device\{bogus}#0#0",
        ] {
            assert!(!virtual_device(name));
        }
        assert!(matches_volume(2, "pCloud Drive", "EXFAT"));
        assert!(!matches_volume(2, "pCloud Drive backup", "exFAT"));
        assert!(!matches_volume(2, "pCloud Drive", "NTFS"));
        assert!(!matches_volume(4, "pCloud Drive", "exFAT"));
    }

    #[test]
    fn accepts_zero_file_attributes_but_no_redirects_or_devices() {
        assert!(plain_entry(0, false));
        assert!(!plain_entry(0, true));
        assert!(plain_entry(FILE_ATTRIBUTE_DIRECTORY, true));
        assert!(!plain_entry(FILE_ATTRIBUTE_DIRECTORY, false));
        assert!(!plain_entry(FILE_ATTRIBUTE_DEVICE, false));
        assert!(!plain_entry(FILE_ATTRIBUTE_REPARSE_POINT, false));
        assert!(!plain_entry(
            FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY,
            true
        ));
    }

    #[test]
    #[ignore = "requires a mounted pCloud Drive; optionally set SKYLIS_PCLOUD_TEST_FILE"]
    fn live_pcloud_mount() {
        let drive = configured_drive().expect("missing pCloud SyncDrive");
        let root = format!("{}:\\", char::from(drive));
        assert!(is_pcloud_directory(Path::new(&root)));
        assert!(open_regular(Path::new(&root)).is_err());
        if let Some(path) = std::env::var_os("SKYLIS_PCLOUD_TEST_FILE") {
            let path = Path::new(&path);
            assert!(is_pcloud_directory(path.parent().unwrap()));
            let file = open_regular(path).expect("open pCloud file read-only");
            assert!(file.metadata().unwrap().is_file());
        }
    }
}
