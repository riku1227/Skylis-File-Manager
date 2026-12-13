//! macOS Finder tab handoff: captures the exact originating Finder window ID on
//! request arrival, then verifies that same window ID still displays the expected
//! folder before closing it via AppleScript.
use std::path::Path;
#[cfg(target_os = "macos")]
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Maximum elapsed time from Finder Sync ticket creation to window-ID capture
/// where `front Finder window` is still trusted when multiple Finder windows
/// display the exact same folder.
const AMBIGUOUS_MULTI_WINDOW_MAX_AGE_MS: u64 = 1_500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseOutcome {
    Closed,
    Retained,
    PermissionDenied,
    Uncertain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureOutcome {
    Identified { window_id: i64, match_count: usize },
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

pub(crate) fn classify_capture_result(
    status_ok: bool,
    stdout: &str,
    stderr: &str,
) -> CaptureOutcome {
    if status_ok {
        let trimmed = stdout.trim();
        if let Some(rest) = trimmed.strip_prefix("id:") {
            if let Some((id_str, count_str)) = rest.split_once(':') {
                if let (Ok(window_id), Ok(match_count)) =
                    (id_str.parse::<i64>(), count_str.parse::<usize>())
                {
                    if match_count >= 1 {
                        return CaptureOutcome::Identified {
                            window_id,
                            match_count,
                        };
                    }
                }
            }
            return CaptureOutcome::Uncertain;
        }
        match trimmed {
            "mismatch" | "no_window" | "virtual_view" | "minimized" => CaptureOutcome::Retained,
            _ => CaptureOutcome::Uncertain,
        }
    } else if stderr.contains("-1743") || stderr.contains("Not authorized to send Apple events") {
        CaptureOutcome::PermissionDenied
    } else {
        CaptureOutcome::Uncertain
    }
}

pub(crate) fn resolve_captured_window(
    capture: CaptureOutcome,
    ticket_created_at_ms: Option<u64>,
    captured_at_ms: u64,
) -> Result<i64, CloseOutcome> {
    match capture {
        CaptureOutcome::Identified {
            window_id,
            match_count,
        } => {
            if match_count > 1 {
                let Some(created_at_ms) = ticket_created_at_ms else {
                    return Err(CloseOutcome::Retained);
                };
                if captured_at_ms.saturating_sub(created_at_ms) > AMBIGUOUS_MULTI_WINDOW_MAX_AGE_MS
                {
                    return Err(CloseOutcome::Retained);
                }
            }
            Ok(window_id)
        }
        CaptureOutcome::Retained => Err(CloseOutcome::Retained),
        CaptureOutcome::PermissionDenied => Err(CloseOutcome::PermissionDenied),
        CaptureOutcome::Uncertain => Err(CloseOutcome::Uncertain),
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
const CAPTURE_FINDER_WINDOW_SCRIPT: &str = r#"use framework "Foundation"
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
        set matched to false
        considering case
            if frontNorm is expected1 or frontNorm is expected2 then
                set matched to true
            end if
        end considering
        if not matched then return "mismatch"
        set winId to id of frontWin
        set matchCount to 0
        repeat with w in Finder windows
            try
                if not (collapsed of w) then
                    set wPath to POSIX path of (target of w as alias)
                    if (length of wPath) > 1 and wPath ends with "/" then
                        set wPath to text 1 thru -2 of wPath
                    end if
                    set wNorm to my normalizeNFC(wPath)
                    considering case
                        if wNorm is expected1 or wNorm is expected2 then
                            set matchCount to matchCount + 1
                        end if
                    end considering
                end if
            end try
        end repeat
        return "id:" & (winId as text) & ":" & (matchCount as text)
    end tell
end run"#;

#[cfg(target_os = "macos")]
const CLOSE_FINDER_WINDOW_BY_ID_SCRIPT: &str = r#"use framework "Foundation"
use scripting additions

on normalizeNFC(str)
    return ((current application's NSString's stringWithString:str)'s precomposedStringWithCanonicalMapping()) as text
end normalizeNFC

on run argv
    set targetId to (item 1 of argv) as integer
    set expected1 to my normalizeNFC(item 2 of argv)
    set expected2 to my normalizeNFC(item 3 of argv)
    tell application id "com.apple.finder"
        if not (exists Finder window id targetId) then return "no_window"
        set targetWin to Finder window id targetId
        if collapsed of targetWin then return "minimized"
        try
            set winPath to POSIX path of (target of targetWin as alias)
        on error
            return "virtual_view"
        end try
        if (length of winPath) > 1 and winPath ends with "/" then
            set winPath to text 1 thru -2 of winPath
        end if
        set winNorm to my normalizeNFC(winPath)
        considering case
            if winNorm is expected1 or winNorm is expected2 then
                close targetWin
                return "closed"
            end if
        end considering
        return "mismatch"
    end tell
end run"#;

#[cfg(target_os = "macos")]
fn run_osascript(
    script: &str,
    args: &[&str],
    cancel: &AtomicBool,
) -> Option<(bool, String, String)> {
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.arg("-e").arg(script).arg("--");
    for arg in args {
        cmd.arg(arg);
    }
    let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Some((false, String::new(), "spawn_failed".into()));
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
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
                return Some((status.success(), stdout, stderr));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Some((false, String::new(), "timeout".into()));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Some((false, String::new(), "wait_error".into()));
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn capture_finder_window(target: &Path, cancel: &AtomicBool) -> (CaptureOutcome, u64) {
    let expected1 = normalize_posix_path(target);
    let expected2 = std::fs::canonicalize(target)
        .map(|p| normalize_posix_path(&p))
        .unwrap_or_else(|_| expected1.clone());
    let outcome = match run_osascript(
        CAPTURE_FINDER_WINDOW_SCRIPT,
        &[&expected1, &expected2],
        cancel,
    ) {
        Some((ok, stdout, stderr)) => classify_capture_result(ok, &stdout, &stderr),
        None => CaptureOutcome::Retained,
    };
    let captured_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    (outcome, captured_at_ms)
}

#[cfg(target_os = "macos")]
pub(crate) fn close_finder_window_by_id(
    window_id: i64,
    target: &Path,
    cancel: &AtomicBool,
) -> CloseOutcome {
    let id_str = window_id.to_string();
    let expected1 = normalize_posix_path(target);
    let expected2 = std::fs::canonicalize(target)
        .map(|p| normalize_posix_path(&p))
        .unwrap_or_else(|_| expected1.clone());
    match run_osascript(
        CLOSE_FINDER_WINDOW_BY_ID_SCRIPT,
        &[&id_str, &expected1, &expected2],
        cancel,
    ) {
        Some((ok, stdout, stderr)) => classify_osascript_result(ok, &stdout, &stderr),
        None => CloseOutcome::Retained,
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
    fn classifies_capture_results_and_guards_ambiguous_multi_window() {
        assert_eq!(
            classify_capture_result(
                true, "id:42:1
", ""
            ),
            CaptureOutcome::Identified {
                window_id: 42,
                match_count: 1
            }
        );
        assert_eq!(
            classify_capture_result(
                true, "id:99:2
", ""
            ),
            CaptureOutcome::Identified {
                window_id: 99,
                match_count: 2
            }
        );
        assert_eq!(
            classify_capture_result(
                true,
                "mismatch
",
                ""
            ),
            CaptureOutcome::Retained
        );
        assert_eq!(
            classify_capture_result(
                true,
                "minimized
",
                ""
            ),
            CaptureOutcome::Retained
        );
        assert_eq!(
            classify_capture_result(false, "", "Not authorized to send Apple events (-1743)"),
            CaptureOutcome::PermissionDenied
        );

        let created = 1_700_000_000_000u64;
        // Unique match is always accepted regardless of startup latency.
        assert_eq!(
            resolve_captured_window(
                CaptureOutcome::Identified {
                    window_id: 42,
                    match_count: 1
                },
                Some(created),
                created + 5_000
            ),
            Ok(42)
        );
        // Multiple windows showing same folder: accepted on prompt capture, retained if stale.
        assert_eq!(
            resolve_captured_window(
                CaptureOutcome::Identified {
                    window_id: 99,
                    match_count: 2
                },
                Some(created),
                created + 200
            ),
            Ok(99)
        );
        assert_eq!(
            resolve_captured_window(
                CaptureOutcome::Identified {
                    window_id: 99,
                    match_count: 2
                },
                Some(created),
                created + AMBIGUOUS_MULTI_WINDOW_MAX_AGE_MS + 1
            ),
            Err(CloseOutcome::Retained)
        );
        assert_eq!(
            resolve_captured_window(
                CaptureOutcome::Identified {
                    window_id: 99,
                    match_count: 2
                },
                None,
                created + 100
            ),
            Err(CloseOutcome::Retained)
        );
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
                true,
                "minimized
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
