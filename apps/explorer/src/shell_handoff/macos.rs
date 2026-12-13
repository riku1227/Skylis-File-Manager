//! macOS Finder tab handoff: verifies the front Finder window target matches
//! the opened folder before closing only that active tab via AppleScript.
use std::path::Path;
#[cfg(target_os = "macos")]
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseOutcome {
    Closed,
    Retained,
    PermissionDenied,
    Uncertain,
}

pub(crate) fn normalize_posix_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() && raw.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
pub(crate) fn paths_match(expected: &Path, actual: &Path) -> bool {
    let exp_norm = normalize_posix_path(expected);
    let act_norm = normalize_posix_path(actual);
    if exp_norm == act_norm {
        return true;
    }
    let exp_canon = std::fs::canonicalize(expected)
        .ok()
        .map(|p| normalize_posix_path(&p));
    let act_canon = std::fs::canonicalize(actual)
        .ok()
        .map(|p| normalize_posix_path(&p));
    match (exp_canon, act_canon) {
        (Some(a), Some(b)) => a == b,
        (Some(a), None) => a == act_norm,
        (None, Some(b)) => exp_norm == b,
        (None, None) => false,
    }
}

pub(crate) fn classify_osascript_result(
    status_ok: bool,
    stdout: &str,
    stderr: &str,
) -> CloseOutcome {
    if status_ok {
        match stdout.trim() {
            "closed" => CloseOutcome::Closed,
            "mismatch" | "no_window" | "virtual_view" | "minimized" => CloseOutcome::Retained,
            _ => CloseOutcome::Uncertain,
        }
    } else if stderr.contains("-1743") || stderr.contains("Not authorized to send Apple events") {
        CloseOutcome::PermissionDenied
    } else {
        CloseOutcome::Uncertain
    }
}

#[cfg(target_os = "macos")]
const CLOSE_MATCHING_FINDER_TAB_SCRIPT: &str = r#"use framework "Foundation"
use scripting additions

on normalizeNFC(str)
    return ((current application's NSString's stringWithString:str)'s precomposedStringWithCanonicalMapping()) as text
end normalizeNFC

on run argv
    set expected1 to my normalizeNFC(item 1 of argv)
    set expected2 to my normalizeNFC(item 2 of argv)
    tell application id "com.apple.finder"
        if (count of Finder windows) = 0 then return "no_window"
        set frontWin to front Finder window
        if collapsed of frontWin then return "minimized"
        try
            set frontPath to POSIX path of (target of frontWin as alias)
        on error
            return "virtual_view"
        end try
        if (length of frontPath) > 1 and frontPath ends with "/" then
            set frontPath to text 1 thru -2 of frontPath
        end if
        set frontNorm to my normalizeNFC(frontPath)
        considering case
            if frontNorm is expected1 or frontNorm is expected2 then
                close frontWin
                return "closed"
            end if
        end considering
        return "mismatch"
    end tell
end run"#;

#[cfg(target_os = "macos")]
pub(crate) fn close_matching_finder_tab(target: &Path, cancel: &AtomicBool) -> CloseOutcome {
    if cancel.load(Ordering::Acquire) {
        return CloseOutcome::Retained;
    }
    let expected1 = normalize_posix_path(target);
    let expected2 = std::fs::canonicalize(target)
        .map(|p| normalize_posix_path(&p))
        .unwrap_or_else(|_| expected1.clone());

    let Ok(mut child) = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(CLOSE_MATCHING_FINDER_TAB_SCRIPT)
        .arg("--")
        .arg(&expected1)
        .arg(&expected2)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return CloseOutcome::Uncertain;
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return CloseOutcome::Retained;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut stdout);
                }
                if let Some(mut err) = child.stderr.take() {
                    let _ = err.read_to_string(&mut stderr);
                }
                return classify_osascript_result(status.success(), &stdout, &stderr);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return CloseOutcome::Uncertain;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return CloseOutcome::Uncertain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn normalizes_trailing_slashes_while_preserving_root() {
        assert_eq!(normalize_posix_path(Path::new("/")), "/");
        assert_eq!(normalize_posix_path(Path::new("///")), "/");
        assert_eq!(
            normalize_posix_path(Path::new("/Users/riku/Downloads/")),
            "/Users/riku/Downloads"
        );
    }

    #[test]
    fn matches_equivalent_and_canonical_paths() {
        assert!(paths_match(
            Path::new("/Users/riku/Downloads"),
            Path::new("/Users/riku/Downloads/")
        ));
        assert!(!paths_match(
            Path::new("/Users/riku/Downloads"),
            Path::new("/Users/riku/Documents")
        ));
        let dir = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        assert!(paths_match(dir.path(), &canonical));
        let with_slash = PathBuf::from(format!("{}/", dir.path().display()));
        assert!(paths_match(&with_slash, &canonical));
    }

    #[test]
    fn classifies_osascript_outcomes() {
        assert_eq!(
            classify_osascript_result(
                true, "closed
", ""
            ),
            CloseOutcome::Closed
        );
        assert_eq!(
            classify_osascript_result(
                true,
                "mismatch
",
                ""
            ),
            CloseOutcome::Retained
        );
        assert_eq!(
            classify_osascript_result(
                true,
                "no_window
",
                ""
            ),
            CloseOutcome::Retained
        );
        assert_eq!(
            classify_osascript_result(
                true,
                "virtual_view
",
                ""
            ),
            CloseOutcome::Retained
        );
        assert_eq!(
            classify_osascript_result(
                false,
                "",
                "execution error: Not authorized to send Apple events to Finder. (-1743)"
            ),
            CloseOutcome::PermissionDenied
        );
        assert_eq!(
            classify_osascript_result(false, "", "some other error"),
            CloseOutcome::Uncertain
        );
    }
}
