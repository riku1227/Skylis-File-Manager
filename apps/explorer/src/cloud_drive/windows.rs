//! Windows drive identity for opt-in prefetch. Only drive_letter is UI-safe.

use crate::settings_data::DriveId;
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_NAME_OPENED, FILE_TYPE_DISK, GetDriveTypeW, GetFileInformationByHandle, GetFileType,
    GetFinalPathNameByHandleW, GetVolumeInformationW, QueryDosDeviceW, VOLUME_NAME_DOS,
};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

fn drive_root(root: &str) -> Option<u8> {
    match root.as_bytes() {
        [letter, b':', b'\\' | b'/'] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

/// Lexical filter only. A matching letter is never sufficient to start reading.
pub(crate) fn drive_letter(path: &Path) -> Option<u8> {
    path_drive(path, true)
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

// Require a device itself. SUBST targets another DOS path and mapped shares
// include a redirector path. Device names (including mount GUIDs) can change.
fn direct_device(target: &str) -> bool {
    let Some(name) = target.strip_prefix(r"\Device\") else {
        return false;
    };
    !name.is_empty()
        && !name.contains(['\\', '/'])
        && !["Mup", "LanmanRedirector", "WebDavRedirector"]
            .iter()
            .any(|redirector| name.eq_ignore_ascii_case(redirector))
}

fn volume_id(letter: u8, serial: u32, kind: u32, label: &str, filesystem: &str) -> Option<DriveId> {
    if !matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE)
        || filesystem.trim().is_empty()
        || (serial == 0 && label.trim().is_empty())
    {
        return None;
    }
    // Persisted FNV-1a over stable volume properties. The separator cannot
    // occur in either NUL-terminated string returned by Windows.
    let fingerprint = kind
        .to_le_bytes()
        .into_iter()
        .chain(label.bytes())
        .chain([0])
        .chain(filesystem.bytes())
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    Some(DriveId {
        letter,
        serial,
        fingerprint,
    })
}

fn mounted_drive(drive: u8) -> Option<DriveId> {
    let name = [u16::from(drive), b':' as u16, 0];
    let mut target = [0u16; 512];
    if unsafe { QueryDosDeviceW(name.as_ptr(), target.as_mut_ptr(), target.len() as u32) } == 0 {
        return None;
    }
    let device = wide_string(&target)?;
    if !direct_device(&device) {
        return None;
    }
    let root = [name[0], name[1], b'\\' as u16, 0];
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    if !matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE) {
        return None;
    }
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
    volume_id(
        drive,
        serial,
        kind,
        &wide_string(&label)?,
        &wide_string(&filesystem)?,
    )
}

fn plain_entry(attributes: u32, directory: bool) -> bool {
    // Virtual drives may report zero for ordinary files.
    attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) == 0
        && (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory
}

fn check_entries(path: &Path, directory: bool) -> Option<()> {
    // Check from the root down so an existing junction is never traversed
    // while probing the next component.
    let ancestors: Vec<_> = path.ancestors().collect();
    for (index, entry) in ancestors.iter().enumerate().rev() {
        let attributes = fs::symlink_metadata(entry).ok()?.file_attributes();
        if !plain_entry(attributes, directory || index != 0) {
            return None;
        }
    }
    Some(())
}

pub(crate) fn probe(path: &Path) -> Option<DriveId> {
    let id = mounted_drive(drive_letter(path)?)?;
    check_entries(path, true)?;
    Some(id)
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

pub(crate) fn open_regular(path: &Path, expected: DriveId) -> io::Result<File> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    if path_drive(path, false) != Some(expected.letter)
        || mounted_drive(expected.letter) != Some(expected)
    {
        return Err(denied());
    }
    check_entries(path, false).ok_or_else(denied)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)?;
    let handle = file.as_raw_handle();
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return Err(denied());
    }

    // Recheck the opened object before any reads, even if the drive or an
    // ancestor was replaced while opening. A virtual drive's NT path can differ
    // from QueryDosDeviceW's target, so compare the DOS path and volume serial.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwVolumeSerialNumber != expected.serial || !plain_entry(info.dwFileAttributes, false) {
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
        assert_eq!(drive_letter(Path::new(r"S:\")), Some(b'S'));
        assert_eq!(
            path_drive(Path::new(r"\\?\s:\写真\a.png"), false),
            Some(b'S')
        );
        assert_eq!(drive_letter(Path::new("F:/photos/")), Some(b'F'));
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
            assert_eq!(drive_letter(Path::new(path)), None, "{path}");
        }
        assert_eq!(path_drive(Path::new(r"S:\"), false), None);
        assert_eq!(path_drive(Path::new(r"S:\a.png\"), false), None);
    }

    #[test]
    fn requires_a_direct_device_without_subst_or_redirectors() {
        assert!(direct_device(r"\Device\HarddiskVolume3"));
        assert!(direct_device(
            r"\Device\{12345678-abcd-4567-8901-123456789abc}#0#1"
        ));
        for name in [
            r"\Device\",
            r"\Device\HarddiskVolume3\folder",
            r"\Device\Mup",
            r"\Device\Mup\host\share",
            r"\Device\LanmanRedirector\;X:123\host\share",
            r"\??\D:\folder",
            r"\??\UNC\host\share",
        ] {
            assert!(!direct_device(name), "{name}");
        }
    }

    #[test]
    fn persisted_fingerprint_distinguishes_mounts_with_the_same_serial() {
        let id = |kind, label, fs| volume_id(b'F', 42, kind, label, fs).unwrap();
        let photos = id(DRIVE_FIXED, "Photos", "NTFS");
        assert_eq!(photos.fingerprint, 0xa0f51ab5bd42d2f8);
        assert_ne!(photos, id(DRIVE_REMOVABLE, "Photos", "NTFS"));
        assert_ne!(photos, id(DRIVE_FIXED, "Other", "NTFS"));
        assert_ne!(photos, id(DRIVE_FIXED, "Photos", "exFAT"));
        assert!(volume_id(b'F', 42, 4, "Photos", "NTFS").is_none());
        assert!(volume_id(b'F', 42, DRIVE_FIXED, "Photos", "").is_none());
        assert!(volume_id(b'F', 0, DRIVE_REMOVABLE, "", "exFAT").is_none());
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
    fn local_file_requires_the_exact_probed_drive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("写真.png");
        fs::write(&path, b"test").unwrap();
        let id = probe(dir.path()).unwrap();
        assert_eq!(probe(dir.path().ancestors().last().unwrap()), Some(id));
        assert_eq!(probe(&path), None);
        assert!(open_regular(dir.path(), id).is_err());
        assert_eq!(
            io::read_to_string(open_regular(&path, id).unwrap()).unwrap(),
            "test"
        );
        for other in [
            DriveId {
                letter: if id.letter == b'Z' { b'Y' } else { b'Z' },
                ..id
            },
            DriveId {
                serial: id.serial ^ 1,
                ..id
            },
            DriveId {
                fingerprint: id.fingerprint ^ 1,
                ..id
            },
        ] {
            assert_eq!(
                open_regular(&path, other).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    #[ignore = "requires SKYLIS_CLOUD_TEST_FILE pointing to a file on a mounted cloud drive"]
    fn live_cloud_drive_mount() {
        let path = std::env::var_os("SKYLIS_CLOUD_TEST_FILE").unwrap();
        let path = Path::new(&path);
        let root = path.ancestors().last().unwrap();
        let id = probe(root).expect("identify drive root");
        assert_eq!(probe(path.parent().unwrap()), Some(id));
        assert!(open_regular(root, id).is_err());
        let file = open_regular(path, id).expect("open mounted file read-only");
        assert!(file.metadata().unwrap().is_file());
    }
}
