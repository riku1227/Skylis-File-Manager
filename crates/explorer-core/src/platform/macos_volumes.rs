//! macOS mounted volume enumeration using non-blocking `getfsstat(..., MNT_NOWAIT)`.
//!
//! Reads cached kernel mount entries (`f_mntonname`, `f_fstypename`, `f_flags`,
//! `f_fsid`, and block counts) without touching external or hung network disks.

use super::{DriveSpace, Place, PlaceIcon, VolumeId};
use std::{
    collections::HashSet,
    ffi::{CStr, OsStr},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const MAX_MOUNTS: usize = 512;
const VIRTUAL_FS_TYPES: &[&str] = &["devfs", "autofs", "nullfs", "synthfs", "volfs"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RawMount {
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub flags: u32,
    pub volume_id: VolumeId,
    pub cached_space: Option<DriveSpace>,
}

/// Non-blocking kernel snapshot for one browsable macOS volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacVolume {
    pub label: String,
    pub path: PathBuf,
    pub volume_id: VolumeId,
    pub is_root: bool,
    pub is_local: bool,
    pub cached_space: Option<DriveSpace>,
}

/// Classify display icon and eject/unmount eligibility separately from OS volume metadata.
///
/// - Boot root (`/`) is never ejectable.
/// - Network shares (`!is_local`) are unmountable without needing `NSURL` I/O.
/// - Local non-root volumes are ejectable only when macOS reports them as ejectable,
///   removable, or external (`is_internal == Some(false)`). Secondary internal APFS
///   volumes (`is_internal == Some(true)` and neither removable nor ejectable) remain
///   non-ejectable `PlaceIcon::Drive`.
pub fn classify_volume(
    is_root: bool,
    is_local: bool,
    is_internal: Option<bool>,
    is_removable: Option<bool>,
    is_ejectable: Option<bool>,
) -> (PlaceIcon, bool) {
    if is_root {
        return (PlaceIcon::Drive, false);
    }
    if !is_local {
        return (PlaceIcon::ExternalDrive, true);
    }
    let external_or_ejectable =
        is_ejectable == Some(true) || is_removable == Some(true) || is_internal == Some(false);
    if external_or_ejectable {
        (PlaceIcon::ExternalDrive, true)
    } else {
        (PlaceIcon::Drive, false)
    }
}

pub(super) fn drives() -> Vec<Place> {
    mounted_volumes()
        .unwrap_or_default()
        .into_iter()
        .map(|volume| {
            let icon = if volume.is_root {
                PlaceIcon::Drive
            } else {
                PlaceIcon::ExternalDrive
            };
            Place {
                label: volume.label,
                path: volume.path,
                icon,
            }
        })
        .collect()
}

/// Enumerate all browsable macOS volumes using `getfsstat(MNT_NOWAIT)`.
///
/// Returns an error if the kernel mount table cannot be read (or omits `/`) so
/// callers preserve the last known-good snapshot instead of treating all volumes
/// as unmounted.
pub fn mounted_volumes() -> std::io::Result<Vec<MacVolume>> {
    let mounts = read_mounts()?;
    if !mounts
        .iter()
        .any(|m| m.mount_point == Path::new("/") || m.flags & (libc::MNT_ROOTFS as u32) != 0)
    {
        return Err(std::io::Error::other(
            "getfsstat result omitted root volume",
        ));
    }
    let boot_name = boot_volume_name_in(Path::new("/Volumes"));
    Ok(collect_volumes(&mounts, boot_name))
}

/// Resolve cached non-blocking capacity for `path` from an existing `getfsstat`
/// volume list by longest matching mount-point prefix (never calls blocking `statfs`).
pub fn cached_space_for_path(volumes: &[MacVolume], path: &Path) -> Option<DriveSpace> {
    volumes
        .iter()
        .filter(|volume| path.starts_with(&volume.path))
        .max_by_key(|volume| volume.path.as_os_str().len())
        .and_then(|volume| volume.cached_space)
}

/// Look up the current kernel mount identifier for `path` without touching the disk.
pub fn volume_id_at(path: &Path) -> Option<VolumeId> {
    let mounts = read_mounts().ok()?;
    volume_id_in(&mounts, path)
}

pub(super) fn volume_id_in(mounts: &[RawMount], path: &Path) -> Option<VolumeId> {
    mounts
        .iter()
        .find(|mount| is_browsable_mount(mount) && mount.mount_point == path)
        .map(|mount| mount.volume_id)
}

fn read_mounts() -> std::io::Result<Vec<RawMount>> {
    // SAFETY: `getfsstat` with NULL buffer and size 0 returns the current mount count.
    let initial = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if initial < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if initial == 0 {
        return Err(std::io::Error::other("getfsstat returned zero mounts"));
    }
    if initial as usize >= MAX_MOUNTS {
        return Err(std::io::Error::other(
            "mounted volume count exceeds bounded limit",
        ));
    }
    let mut capacity = (initial as usize).saturating_add(8).min(MAX_MOUNTS);
    let mut raw = Vec::new();
    for _ in 0..3 {
        let mut buf: Vec<std::mem::MaybeUninit<libc::statfs>> =
            vec![std::mem::MaybeUninit::uninit(); capacity];
        let byte_len = capacity
            .checked_mul(std::mem::size_of::<libc::statfs>())
            .and_then(|bytes| libc::c_int::try_from(bytes).ok())
            .ok_or_else(|| std::io::Error::other("mount buffer size overflow"))?;
        // SAFETY: `buf` has space for `capacity` `statfs` structs (`byte_len` bytes).
        // `MNT_NOWAIT` reads cached kernel mount state without blocking on I/O.
        let count = unsafe {
            libc::getfsstat(
                buf.as_mut_ptr().cast::<libc::statfs>(),
                byte_len,
                libc::MNT_NOWAIT,
            )
        };
        if count < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if count == 0 {
            return Err(std::io::Error::other("getfsstat returned zero mounts"));
        }
        let count = count as usize;
        if count >= capacity {
            if capacity >= MAX_MOUNTS {
                return Err(std::io::Error::other(
                    "mounted volume count exceeded buffer limit",
                ));
            }
            capacity = capacity.saturating_mul(2).min(MAX_MOUNTS);
            continue;
        }
        raw.reserve(count);
        for slot in buf.into_iter().take(count) {
            // SAFETY: `getfsstat` initialized the first `count` elements.
            let stat = unsafe { slot.assume_init() };
            let mount_point = c_buf_to_path(&stat.f_mntonname);
            let fs_type = c_buf_to_string(&stat.f_fstypename);
            let volume_id = fsid_to_volume_id(stat.f_fsid);
            let cached_space = space_from_stat(&stat);
            raw.push(RawMount {
                mount_point,
                fs_type,
                flags: stat.f_flags,
                volume_id,
                cached_space,
            });
        }
        return Ok(raw);
    }
    Err(std::io::Error::other(
        "mount table kept growing during getfsstat",
    ))
}

fn fsid_to_volume_id(fsid: libc::fsid_t) -> VolumeId {
    const _: () = assert!(std::mem::size_of::<libc::fsid_t>() == std::mem::size_of::<[u8; 8]>());
    // SAFETY: `libc::fsid_t` is a `#[repr(C)]` 8-byte integer pair (`[i32; 2]`) with no padding.
    let bytes: [u8; 8] = unsafe { std::mem::transmute(fsid) };
    VolumeId(u64::from_ne_bytes(bytes))
}

fn space_from_stat(stat: &libc::statfs) -> Option<DriveSpace> {
    if stat.f_blocks == 0 || stat.f_bsize == 0 {
        return None;
    }
    let block = u64::from(stat.f_bsize);
    let total = stat.f_blocks.checked_mul(block)?;
    let available = stat.f_bavail.checked_mul(block)?;
    Some(DriveSpace { total, available })
}

fn c_buf_to_path(buf: &[libc::c_char]) -> PathBuf {
    // SAFETY: `statfs` strings from the kernel are NUL-terminated; clamp to `buf.len()`
    // so a malformed buffer without NUL cannot read out of bounds.
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    PathBuf::from(OsStr::from_bytes(&bytes[..len]))
}

fn c_buf_to_string(buf: &[libc::c_char]) -> String {
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
    if let Some(nul) = bytes.iter().position(|&b| b == 0) {
        CStr::from_bytes_with_nul(&bytes[..=nul])
            .ok()
            .and_then(|s| s.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Resolve the macOS boot volume's display name from the `/Volumes/<Name> -> /` symlink.
///
/// Uses `DirEntry::file_type()` (`dirent.d_type == DT_LNK` on macOS) so non-symlink
/// mount directories (including unresponsive SMB/NFS mounts) are never stated.
pub(super) fn boot_volume_name_in(volumes_dir: &Path) -> Option<String> {
    let mut names = Vec::new();
    let entries = std::fs::read_dir(volumes_dir).ok()?;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_symlink() {
            continue;
        }
        if std::fs::read_link(entry.path()).ok().as_deref() == Some(Path::new("/")) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.is_empty() {
                names.push(name);
            }
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    names.into_iter().next()
}

pub(super) fn collect_volumes(
    mounts: &[RawMount],
    boot_volume_name: Option<String>,
) -> Vec<MacVolume> {
    let root_label = boot_volume_name
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "/".into());

    let mut seen = HashSet::new();
    let mut root: Option<MacVolume> = None;
    let mut other: Vec<MacVolume> = Vec::new();

    for mount in mounts {
        if !is_browsable_mount(mount) {
            continue;
        }
        let is_root =
            mount.mount_point == Path::new("/") || mount.flags & (libc::MNT_ROOTFS as u32) != 0;
        let is_local = mount.flags & (libc::MNT_LOCAL as u32) != 0;
        let path = if is_root {
            PathBuf::from("/")
        } else {
            mount.mount_point.clone()
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        if is_root {
            root = Some(MacVolume {
                label: root_label.clone(),
                path,
                volume_id: mount.volume_id,
                is_root: true,
                is_local,
                cached_space: mount.cached_space,
            });
        } else {
            let label = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| path.display().to_string());
            other.push(MacVolume {
                label,
                path,
                volume_id: mount.volume_id,
                is_root: false,
                is_local,
                cached_space: mount.cached_space,
            });
        }
    }

    other.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut volumes = Vec::with_capacity(other.len() + 1);
    volumes.push(root.unwrap_or(MacVolume {
        label: root_label,
        path: PathBuf::from("/"),
        volume_id: VolumeId(0),
        is_root: true,
        is_local: true,
        cached_space: None,
    }));
    volumes.extend(other);
    volumes
}

fn is_browsable_mount(mount: &RawMount) -> bool {
    if !mount.mount_point.is_absolute() {
        return false;
    }
    if mount.mount_point == Path::new("/") {
        return true;
    }
    if mount.flags & (libc::MNT_DONTBROWSE as u32) != 0 {
        return false;
    }
    if mount.flags & (libc::MNT_SNAPSHOT as u32) != 0 {
        return false;
    }
    if VIRTUAL_FS_TYPES
        .iter()
        .any(|&fs| mount.fs_type.eq_ignore_ascii_case(fs))
    {
        return false;
    }
    if mount.mount_point.starts_with("/System/Volumes")
        || mount.mount_point.starts_with("/dev")
        || mount.mount_point.starts_with("/private/var")
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(path: &str, fs_type: &str, flags: u32, id: u64) -> RawMount {
        RawMount {
            mount_point: PathBuf::from(path),
            fs_type: fs_type.into(),
            flags,
            volume_id: VolumeId(id),
            cached_space: Some(DriveSpace {
                total: 1000,
                available: 400,
            }),
        }
    }

    #[test]
    fn filters_hidden_system_mounts_and_orders_root_then_other_volumes() {
        let local = libc::MNT_LOCAL as u32;
        let rootfs = libc::MNT_ROOTFS as u32;
        let dontbrowse = libc::MNT_DONTBROWSE as u32;
        let snapshot = libc::MNT_SNAPSHOT as u32;

        let mounts = vec![
            mount("/", "apfs", local | rootfs | snapshot, 1),
            mount("/dev", "devfs", local | dontbrowse, 2),
            mount("/System/Volumes/Data", "apfs", local | dontbrowse, 3),
            mount("/System/Volumes/VM", "apfs", local | dontbrowse, 4),
            mount("/Volumes/Recovery", "apfs", local | dontbrowse, 5),
            mount("/Volumes/TimeMachineSnap", "apfs", local | snapshot, 6),
            mount("/System/Volumes/Data/home", "autofs", dontbrowse, 7),
            mount("/private/var/run/cryptexd/mnt/foo", "apfs", local, 8),
            mount("/Volumes/外付けSSD", "exfat", local, 9),
            mount("/Volumes/Untitled", "exfat", local, 10),
            mount("/Volumes/My NAS", "smbfs", 0, 11),
            // Duplicate mount point should not appear twice.
            mount("/Volumes/Untitled", "exfat", local, 12),
        ];

        let volumes = collect_volumes(&mounts, Some("Macintosh HD".into()));
        let summary: Vec<_> = volumes
            .iter()
            .map(|v| {
                (
                    v.label.as_str(),
                    v.path.as_path(),
                    v.volume_id,
                    v.is_root,
                    v.is_local,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Macintosh HD", Path::new("/"), VolumeId(1), true, true),
                (
                    "My NAS",
                    Path::new("/Volumes/My NAS"),
                    VolumeId(11),
                    false,
                    false
                ),
                (
                    "Untitled",
                    Path::new("/Volumes/Untitled"),
                    VolumeId(10),
                    false,
                    true
                ),
                (
                    "外付けSSD",
                    Path::new("/Volumes/外付けSSD"),
                    VolumeId(9),
                    false,
                    true
                ),
            ]
        );
        assert_eq!(
            volume_id_in(&mounts, Path::new("/Volumes/Untitled")),
            Some(VolumeId(10))
        );
        assert_eq!(volume_id_in(&mounts, Path::new("/Volumes/Recovery")), None);
    }

    #[test]
    fn classifies_internal_external_dmg_and_network_volumes_separately() {
        // Boot root
        assert_eq!(
            classify_volume(true, true, Some(true), Some(false), Some(false)),
            (PlaceIcon::Drive, false)
        );
        // Secondary internal APFS volume: visible, not ejectable
        assert_eq!(
            classify_volume(false, true, Some(true), Some(false), Some(false)),
            (PlaceIcon::Drive, false)
        );
        // Local volume with unavailable metadata: conservative, not ejectable
        assert_eq!(
            classify_volume(false, true, None, None, None),
            (PlaceIcon::Drive, false)
        );
        // External USB SSD (isInternal == false, even when removable/ejectable are false)
        assert_eq!(
            classify_volume(false, true, Some(false), Some(false), Some(false)),
            (PlaceIcon::ExternalDrive, true)
        );
        // Removable SD/USB stick
        assert_eq!(
            classify_volume(false, true, Some(false), Some(true), Some(false)),
            (PlaceIcon::ExternalDrive, true)
        );
        // Mounted DMG disk image
        assert_eq!(
            classify_volume(false, true, Some(true), Some(false), Some(true)),
            (PlaceIcon::ExternalDrive, true)
        );
        // Mounted SMB/NFS network share
        assert_eq!(
            classify_volume(false, false, None, None, None),
            (PlaceIcon::ExternalDrive, true)
        );
    }

    #[test]
    fn falls_back_to_slash_root_when_mounts_and_boot_name_are_missing() {
        let volumes = collect_volumes(&[], None);
        assert_eq!(volumes.len(), 1);
        assert_eq!(volumes[0].label, "/");
        assert_eq!(volumes[0].path, PathBuf::from("/"));
        assert!(volumes[0].is_root);
    }

    #[test]
    fn boot_volume_name_resolves_only_root_symlink() {
        let temp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/", temp.path().join("Macintosh HD")).unwrap();
        std::os::unix::fs::symlink("/tmp", temp.path().join("OtherLink")).unwrap();
        std::fs::create_dir(temp.path().join("Untitled")).unwrap();

        assert_eq!(
            boot_volume_name_in(temp.path()),
            Some("Macintosh HD".into())
        );
    }

    #[test]
    fn cached_space_for_path_matches_longest_mount_ancestor_including_network_home() {
        let local = libc::MNT_LOCAL as u32;
        let rootfs = libc::MNT_ROOTFS as u32;
        let mounts = vec![
            RawMount {
                mount_point: PathBuf::from("/"),
                fs_type: "apfs".into(),
                flags: local | rootfs,
                volume_id: VolumeId(1),
                cached_space: Some(DriveSpace {
                    total: 500,
                    available: 200,
                }),
            },
            RawMount {
                mount_point: PathBuf::from("/Volumes/NetHomes"),
                fs_type: "smbfs".into(),
                flags: 0,
                volume_id: VolumeId(2),
                cached_space: Some(DriveSpace {
                    total: 9000,
                    available: 4000,
                }),
            },
        ];
        let volumes = collect_volumes(&mounts, Some("Macintosh HD".into()));
        assert_eq!(
            cached_space_for_path(&volumes, Path::new("/Users/alice")),
            Some(DriveSpace {
                total: 500,
                available: 200,
            })
        );
        assert_eq!(
            cached_space_for_path(&volumes, Path::new("/Volumes/NetHomes/alice")),
            Some(DriveSpace {
                total: 9000,
                available: 4000,
            })
        );
    }

    #[test]
    fn live_macos_volumes_include_root_capacity_id_and_exclude_nobrowse_mounts() {
        let volumes = mounted_volumes().expect("getfsstat should succeed on live macOS");
        assert!(!volumes.is_empty());
        assert_eq!(volumes[0].path, PathBuf::from("/"));
        assert!(volumes[0].is_root);
        assert!(
            volumes[0].cached_space.is_some_and(|s| s.total > 0),
            "volumes={volumes:?}"
        );
        assert_eq!(volume_id_at(Path::new("/")), Some(volumes[0].volume_id));
        assert!(
            volumes
                .iter()
                .all(|v| !v.path.starts_with("/System/Volumes"))
        );
        assert!(
            volumes
                .iter()
                .all(|v| v.path != Path::new("/Volumes/Recovery"))
        );
        assert!(volumes.iter().all(|v| v.path != Path::new("/dev")));
    }
}
