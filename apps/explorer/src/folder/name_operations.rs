//! Atomic, no-overwrite name operations, executed only by a worker.
use std::path::{Path, PathBuf};

use crate::naming::Preset;
pub(super) use crate::naming::{NewItem, validate_name};
const MAX_NEW_ITEM_ATTEMPTS: u32 = 1000;

/// Probe only the six patterns, including names the current listing may hide.
/// A preview is never a reservation. Recheck exclusively on creation.
pub(super) fn item_previews(
    parent: &Path,
    kind: NewItem,
    cancelled: impl Fn() -> bool,
) -> Vec<(Preset, String)> {
    let time = chrono::Local::now().naive_local();
    let mut rows = Vec::new();
    for (preset, _) in Preset::ALL {
        if let Some(name) = preview_name(parent, kind, preset.pattern(kind), time, &cancelled) {
            rows.push((preset, name));
        } else if cancelled() {
            return Vec::new();
        }
    }
    rows
}

pub(super) fn preview_name(
    parent: &Path,
    kind: NewItem,
    pattern: &str,
    time: chrono::NaiveDateTime,
    cancelled: impl Fn() -> bool,
) -> Option<String> {
    let parent_name = parent.file_name().and_then(|name| name.to_str());
    for n in 1..=MAX_NEW_ITEM_ATTEMPTS {
        if cancelled() {
            return None;
        }
        let name = crate::naming::candidate(kind, pattern, parent_name, time, n).ok()?;
        match std::fs::symlink_metadata(parent.join(&name)) {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(name),
            Err(_) => return None,
        }
    }
    None
}

fn create_exclusive(target: &Path, kind: NewItem) -> std::io::Result<()> {
    let result = match kind {
        NewItem::Folder => std::fs::create_dir(target),
        NewItem::Text => std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map(drop),
    };
    // Windows can report access denied when CREATE_NEW encounters a directory.
    // Only probe after failure, and preserve genuine permission errors.
    #[cfg(windows)]
    if kind == NewItem::Text
        && result
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
        && std::fs::symlink_metadata(target).is_ok_and(|entry| entry.is_dir())
    {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    result
}

pub(super) fn create_previewed_item(
    parent: &Path,
    kind: NewItem,
    name: &str,
) -> Result<PathBuf, String> {
    validate_name(name)?;
    let target = parent.join(name);
    match create_exclusive(&target, kind) {
        Ok(()) => Ok(target),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "「{name}」はすでに存在します。候補を選び直してください"
        )),
        Err(error) => Err(format!("作成できませんでした: {error}")),
    }
}

/// Creates `kind` under `parent` with the first free default name. Each attempt is an
/// exclusive create, so an item that appears concurrently is skipped, never overwritten.
#[cfg(test)]
pub(super) fn create_new_item(parent: &Path, kind: NewItem) -> Result<PathBuf, String> {
    create_from_pattern(parent, kind, kind.standard())
}

pub(super) fn create_from_pattern(
    parent: &Path,
    kind: NewItem,
    pattern: &str,
) -> Result<PathBuf, String> {
    let time = chrono::Local::now().naive_local();
    let parent_name = parent.file_name().and_then(|name| name.to_str());
    for n in 1..=MAX_NEW_ITEM_ATTEMPTS {
        let target = parent.join(crate::naming::candidate(
            kind,
            pattern,
            parent_name,
            time,
            n,
        )?);
        match create_exclusive(&target, kind) {
            Ok(()) => return Ok(target),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("作成できませんでした: {error}")),
        }
    }
    Err("作成できませんでした: 既定の名前がすべて使用されています".into())
}

pub(super) fn rename(source: &Path, name: &str) -> Result<PathBuf, String> {
    validate_name(name)?;
    let target = source
        .parent()
        .ok_or("この項目の名前は変更できません")?
        .join(name);
    if source == target {
        // The item may have disappeared while its inline editor stayed open.
        // Validate on this worker even for a no-op, without following links.
        return std::fs::symlink_metadata(source)
            .map(|_| target)
            .map_err(|error| format!("元の項目を確認できませんでした: {error}"));
    }
    rename_exclusive(source, &target)
        .map(|_| target)
        .map_err(|error| format!("操作できませんでした: {error}"))
}

fn rename_exclusive(source: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let source: Vec<_> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let target: Vec<_> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        // No REPLACE_EXISTING flag: collision detection and rename are one OS operation.
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                source.as_ptr(),
                target.as_ptr(),
                0,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        use std::{
            ffi::CString,
            os::unix::{ffi::OsStrExt, fs::MetadataExt},
        };
        let source_c = CString::new(source.as_os_str().as_bytes())?;
        let target_c = CString::new(target.as_os_str().as_bytes())?;
        if unsafe { libc::renamex_np(source_c.as_ptr(), target_c.as_ptr(), libc::RENAME_EXCL) } != 0
        {
            let err = std::io::Error::last_os_error();
            let same_case_fold_name = matches!(
                (
                    source.file_name().and_then(|n| n.to_str()),
                    target.file_name().and_then(|n| n.to_str()),
                ),
                (Some(a), Some(b)) if a != b && a.to_lowercase() == b.to_lowercase()
            );
            let same_inode = err.kind() == std::io::ErrorKind::AlreadyExists
                && same_case_fold_name
                && source.parent() == target.parent()
                && matches!(
                    (
                        std::fs::symlink_metadata(source),
                        std::fs::symlink_metadata(target),
                    ),
                    (Ok(src), Ok(dst)) if src.dev() == dst.dev() && src.ino() == dst.ino()
                );
            if same_inode {
                if unsafe { libc::rename(source_c.as_ptr(), target_c.as_ptr()) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (source, target);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "このOSの名前変更は未対応です",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn naming_text_skips_a_directory_but_never_substitutes_a_previewed_name() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path();
        let taken = parent.join("制作_001.txt");
        std::fs::create_dir(&taken).unwrap();
        let path = create_from_pattern(parent, NewItem::Text, "制作_{NUMBER}").unwrap();
        assert_eq!(path, parent.join("制作_002.txt"));
        assert!(path.is_file());
        let error = create_previewed_item(parent, NewItem::Text, "制作_001.txt").unwrap_err();
        assert!(error.contains("選び直し"), "{error}");
        assert!(taken.is_dir());
        assert_eq!(std::fs::read_dir(parent).unwrap().count(), 2);
    }

    #[test]
    fn naming_previews_skip_taken_names_and_create_only_the_displayed_name() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("制作_{DATE}");
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(parent.join("新しいフォルダー"), "keep").unwrap();
        std::fs::create_dir(parent.join("制作_{DATE}_001")).unwrap();
        let rows = item_previews(&parent, NewItem::Folder, || false);
        assert_eq!(rows.len(), Preset::ALL.len());
        assert_eq!(rows[0].1, "新しいフォルダー (2)");
        assert_eq!(rows[5].1, "制作_{DATE}_002");
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 2);
        std::fs::write(parent.join(&rows[0].1), "raced").unwrap();
        assert!(create_previewed_item(&parent, NewItem::Folder, &rows[0].1).is_err());
        assert!(!parent.join("新しいフォルダー (3)").exists());
        assert_eq!(std::fs::read(parent.join(&rows[0].1)).unwrap(), b"raced");
        for ix in [2, 5] {
            let name = &rows[ix].1;
            let path = create_previewed_item(&parent, NewItem::Folder, name).unwrap();
            assert_eq!(path, parent.join(name));
            assert!(path.is_dir());
        }
        assert!(item_previews(&parent, NewItem::Folder, || true).is_empty());
    }

    #[test]
    fn naming_text_previews_include_extension_and_never_truncate_a_racing_file() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("資料");
        std::fs::create_dir_all(parent.join("資料_001.txt")).unwrap();
        std::fs::write(parent.join("新しいテキスト ドキュメント.txt"), "original").unwrap();
        let rows = item_previews(&parent, NewItem::Text, || false);
        assert_eq!(rows.len(), Preset::ALL.len());
        assert!(rows.iter().all(|(_, name)| name.ends_with(".txt")));
        assert_eq!(rows[0].1, "新しいテキスト ドキュメント (2).txt");
        assert!(rows[4].1.ends_with("_メモ.txt"));
        assert_eq!(rows[5].1, "資料_002.txt");
        let path = create_previewed_item(&parent, NewItem::Text, &rows[4].1).unwrap();
        assert_eq!(path, parent.join(&rows[4].1));
        assert!(path.is_file() && std::fs::read(path).unwrap().is_empty());
        std::fs::write(parent.join(&rows[5].1), "keep").unwrap();
        assert!(create_previewed_item(&parent, NewItem::Text, &rows[5].1).is_err());
        assert_eq!(std::fs::read(parent.join(&rows[5].1)).unwrap(), b"keep");
        assert!(!parent.join("資料_003.txt").exists());
    }

    #[test]
    fn naming_uses_first_free_number_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("制作_001.txt"), "keep").unwrap();
        let path = create_from_pattern(root, NewItem::Text, "制作_{NUMBER}").unwrap();
        assert_eq!(path, root.join("制作_002.txt"));
        assert_eq!(std::fs::read(root.join("制作_001.txt")).unwrap(), b"keep");
        assert!(create_from_pattern(root, NewItem::Folder, "../escape").is_err());
    }
    #[test]
    fn rejects_path_traversal_and_windows_ambiguous_names() {
        for name in [
            "",
            ".",
            "..",
            "../escape",
            "a/b",
            "a\\b",
            "a:b",
            "NUL.txt",
            "con",
            "LPT9",
            "name.",
            "name ",
            "a\0b",
        ] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        assert!(validate_name("日本語の名前.txt").is_ok());
    }
    #[test]
    fn create_and_rename_never_overwrite() {
        let root = std::env::temp_dir().join(format!(
            "skylis-names-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let first = root.join("first.txt");
        std::fs::write(&first, "keep").unwrap();
        let other = root.join("other.txt");
        std::fs::write(&other, "").unwrap();
        assert!(rename(&other, "first.txt").is_err());
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "keep");
        assert!(other.exists());
        let renamed = rename(&other, "new.txt").unwrap();
        assert!(renamed.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_items_take_the_next_free_default_name_without_overwriting() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("skylis-new-{}-{unique}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let folder = create_new_item(&root, NewItem::Folder).unwrap();
        assert_eq!(folder, root.join("新しいフォルダー"));
        assert!(folder.is_dir());
        std::fs::write(root.join("新しいテキスト ドキュメント.txt"), "keep").unwrap();
        let text = create_new_item(&root, NewItem::Text).unwrap();
        assert_eq!(text, root.join("新しいテキスト ドキュメント (2).txt"));
        assert!(text.is_file());
        assert_eq!(
            std::fs::read_to_string(root.join("新しいテキスト ドキュメント.txt")).unwrap(),
            "keep"
        );
        let second = create_new_item(&root, NewItem::Folder).unwrap();
        assert_eq!(second, root.join("新しいフォルダー (2)"));
        assert!(create_new_item(&root.join("missing"), NewItem::Folder).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_only_rename_changes_spelling_without_replacing_content() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("skylis-case-{}-{unique}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let source = root.join("CaseStudy.txt");
        std::fs::write(&source, "preserve case-only rename content").unwrap();
        let target = rename(&source, "casestudy.TXT").unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "preserve case-only rename content"
        );
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("casestudy.TXT")]);
        assert!(root.is_absolute() && root.starts_with(std::env::temp_dir()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unchanged_name_does_not_report_success_for_a_missing_source() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let missing = std::env::temp_dir().join(format!(
            "skylis-missing-{}-{unique}.txt",
            std::process::id()
        ));
        let name = missing.file_name().unwrap().to_str().unwrap();
        assert!(rename(&missing, name).is_err());
    }
}
