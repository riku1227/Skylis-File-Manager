//! Parsing, validation, and Finder Sync ticket verification for external open-URL events (`skylis://` and `file://`).
use serde::Deserialize;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_URLS_PER_BATCH: usize = 8;
const MAX_URL_BYTES: usize = 32 * 1024;
const FINDER_TICKET_PREFIX: &str = "handoff-";
const FINDER_TICKET_SUFFIX: &str = ".json";
const FINDER_TICKET_TTL_MS: u64 = 15_000;
const FINDER_TICKET_FUTURE_SKEW_MS: u64 = 5_000;
const FINDER_TICKET_MAX_BYTES: u64 = 64 * 1024;

static CLAIM_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalOpenRequest {
    pub path: PathBuf,
    pub selected_name: Option<String>,
    pub from_finder_switch: bool,
    pub handoff_token: Option<String>,
    pub finder_window: Option<PathBuf>,
}

#[derive(Deserialize)]
struct FinderHandoffTicket {
    version: u32,
    path: String,
    finder_window: String,
    created_at_ms: u64,
}

pub fn parse_open_url(raw: &str) -> Result<ExternalOpenRequest, String> {
    if raw.is_empty() || raw.len() > MAX_URL_BYTES || raw.as_bytes().contains(&0) {
        return Err("外部起動URLが空か、許容サイズまたは文字制限を超えています".into());
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return Err("外部起動URLの形式が不正です".into());
    };
    if scheme.eq_ignore_ascii_case("skylis") {
        parse_skylis_url(rest)
    } else if scheme.eq_ignore_ascii_case("file") {
        parse_file_url(rest)
    } else {
        Err(format!("未対応のURLスキームです: {scheme}"))
    }
}

/// Returns the sandboxed container `tmp` directory where `SkylisFinderSync.appex`
/// writes `FileManager.default.temporaryDirectory` tickets.
fn finder_sync_ticket_dir(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Containers")
        .join(crate::macos_finder_integration::FINDER_SYNC_BUNDLE_ID)
        .join("Data")
        .join("tmp")
}

/// Verifies and atomically consumes a single-use Finder Sync handoff ticket.
/// Only requests backed by a valid, fresh ticket written by `SkylisFinderSync.appex`
/// are allowed to trigger Finder tab closing (`from_finder_switch = true`).
pub fn verify_and_consume_finder_ticket(mut request: ExternalOpenRequest) -> ExternalOpenRequest {
    let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
        request.from_finder_switch = false;
        request.handoff_token = None;
        request.finder_window = None;
        return request;
    };
    let ticket_dir = finder_sync_ticket_dir(Path::new(&home));
    verify_finder_ticket_in_dir(request, &ticket_dir, current_unix_ms())
}

pub(crate) fn verify_finder_ticket_in_dir(
    mut request: ExternalOpenRequest,
    ticket_dir: &Path,
    now_ms: u64,
) -> ExternalOpenRequest {
    request.from_finder_switch = false;
    request.finder_window = None;

    let Some(token) = request.handoff_token.take() else {
        return request;
    };
    if !is_valid_handoff_token(&token) {
        return request;
    }

    let ticket_path = ticket_dir.join(format!(
        "{FINDER_TICKET_PREFIX}{token}{FINDER_TICKET_SUFFIX}"
    ));
    let Ok(meta) = std::fs::symlink_metadata(&ticket_path) else {
        return request;
    };
    if !meta.file_type().is_file() || meta.len() > FINDER_TICKET_MAX_BYTES {
        let _ = std::fs::remove_file(&ticket_path);
        return request;
    }

    // Atomically claim exclusive ownership via rename before reading so concurrent
    // deliveries or replays cannot both consume the same ticket.
    let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
    let claimed_path = ticket_dir.join(format!(
        "{FINDER_TICKET_PREFIX}{token}.claimed-{}-{seq}",
        std::process::id()
    ));
    if std::fs::rename(&ticket_path, &claimed_path).is_err() {
        return request;
    }

    let raw = std::fs::read_to_string(&claimed_path);
    let removed = std::fs::remove_file(&claimed_path).is_ok();
    if !removed {
        return request;
    }
    let Ok(raw) = raw else {
        return request;
    };
    let Ok(ticket) = serde_json::from_str::<FinderHandoffTicket>(&raw) else {
        return request;
    };
    if ticket.version != 1 {
        return request;
    }
    if now_ms.saturating_sub(ticket.created_at_ms) > FINDER_TICKET_TTL_MS
        || ticket.created_at_ms > now_ms.saturating_add(FINDER_TICKET_FUTURE_SKEW_MS)
    {
        return request;
    }
    if validate_posix_absolute_path(&ticket.path).is_err()
        || validate_posix_absolute_path(&ticket.finder_window).is_err()
    {
        return request;
    }

    let req_norm = normalize_posix_path(&request.path);
    let ticket_path_norm = normalize_posix_path(Path::new(&ticket.path));
    if req_norm != ticket_path_norm {
        return request;
    }

    let window_norm = normalize_posix_path(Path::new(&ticket.finder_window));
    if !Path::new(&req_norm).starts_with(Path::new(&window_norm)) {
        return request;
    }

    request.from_finder_switch = true;
    request.finder_window = Some(PathBuf::from(ticket.finder_window));
    request
}

/// Resolves files, non-directory symlinks, and macOS bundle packages into `(parent, selected_name)`.
pub fn resolve_target(mut request: ExternalOpenRequest) -> ExternalOpenRequest {
    if request.selected_name.is_some() {
        return request;
    }
    let treat_as_item = match std::fs::symlink_metadata(&request.path) {
        Ok(meta) if meta.file_type().is_symlink() => std::fs::metadata(&request.path)
            .map(|m| !m.is_dir() || is_macos_package_path(&request.path))
            .unwrap_or(true),
        Ok(meta) => !meta.is_dir() || is_macos_package_path(&request.path),
        Err(_) => false,
    };
    if treat_as_item {
        if let (Some(parent), Some(name)) = (
            request.path.parent().map(Path::to_path_buf),
            request
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned),
        ) {
            if !name.is_empty() {
                request.path = parent;
                request.selected_name = Some(name);
            }
        }
    }
    request
}

fn is_macos_package_path(path: &Path) -> bool {
    #[cfg(any(target_os = "macos", test))]
    {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "app"
                | "appex"
                | "bundle"
                | "framework"
                | "kext"
                | "pkg"
                | "playground"
                | "plugin"
                | "rtfd"
                | "xcodeproj"
                | "xcworkspace"
        )
    }
    #[cfg(not(any(target_os = "macos", test)))]
    {
        let _ = path;
        false
    }
}

fn parse_skylis_url(rest: &str) -> Result<ExternalOpenRequest, String> {
    let without_fragment = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (authority_and_path, query) = without_fragment
        .split_once('?')
        .ok_or("Skylis URLにパラメーターがありません")?;
    let host = authority_and_path
        .split_once('/')
        .map_or(authority_and_path, |(h, _)| h);

    let is_switch = if host.eq_ignore_ascii_case("switch") {
        true
    } else if host.eq_ignore_ascii_case("open") {
        false
    } else {
        return Err(format!("未対応のSkylis URLアクションです: {host}"));
    };

    let mut path_value: Option<String> = None;
    let mut select_value: Option<String> = None;
    let mut token_value: Option<String> = None;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key == "path" {
            if path_value.is_some() {
                return Err("Skylis URLのpathパラメーターが重複しています".into());
            }
            path_value = Some(percent_decode(value)?);
        } else if key == "select" {
            if select_value.is_some() {
                return Err("Skylis URLのselectパラメーターが重複しています".into());
            }
            let decoded = percent_decode(value)?;
            if !decoded.is_empty() {
                validate_select_name(&decoded)?;
                select_value = Some(decoded);
            }
        } else if key == "token" && is_switch {
            if token_value.is_some() {
                return Err("Skylis URLのtokenパラメーターが重複しています".into());
            }
            let decoded = percent_decode(value)?;
            if !decoded.is_empty() {
                if !is_valid_handoff_token(&decoded) {
                    return Err("Skylis URLのtokenパラメーターが不正です".into());
                }
                token_value = Some(decoded);
            }
        }
    }

    let raw_path = path_value.ok_or("Skylis URLにpathパラメーターがありません")?;
    validate_posix_absolute_path(&raw_path)?;

    // `from_finder_switch` stays false until `verify_and_consume_finder_ticket`
    // confirms a single-use ticket written by `SkylisFinderSync.appex`.
    Ok(ExternalOpenRequest {
        path: PathBuf::from(raw_path),
        selected_name: select_value,
        from_finder_switch: false,
        handoff_token: token_value,
        finder_window: None,
    })
}

fn parse_file_url(rest: &str) -> Result<ExternalOpenRequest, String> {
    let without_fragment = rest.split_once('#').map_or(rest, |(before, _)| before);
    let without_query = without_fragment
        .split_once('?')
        .map_or(without_fragment, |(before, _)| before);

    let encoded_path = if let Some(after_slash) = without_query.strip_prefix('/') {
        format!("/{after_slash}")
    } else if let Some((host, after_slash)) = without_query.split_once('/') {
        if !host.eq_ignore_ascii_case("localhost") {
            return Err("リモートホストのfile URLは開けません".into());
        }
        format!("/{after_slash}")
    } else {
        return Err("file URLのパスが不正です".into());
    };

    let decoded = percent_decode(&encoded_path)?;
    validate_posix_absolute_path(&decoded)?;

    Ok(ExternalOpenRequest {
        path: PathBuf::from(decoded),
        selected_name: None,
        from_finder_switch: false,
        handoff_token: None,
        finder_window: None,
    })
}

fn is_valid_handoff_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn normalize_posix_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() && raw.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn validate_posix_absolute_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.as_bytes().contains(&0) {
        return Err("パスが空か、使用できない文字を含んでいます".into());
    }
    if !path.starts_with('/') {
        return Err("絶対パスのみ指定できます".into());
    }
    if Path::new(path)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("パスに親ディレクトリ参照は含められません".into());
    }
    Ok(())
}

fn validate_select_name(name: &str) -> Result<(), String> {
    if name.as_bytes().contains(&0)
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
    {
        return Err("選択対象の名前が不正です".into());
    }
    Ok(())
}

/// RFC 3986 percent-decoding without turning literal `+` into spaces.
fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("URLエンコードが不正です".into());
            }
            let hi = hex_value(bytes[i + 1]).ok_or("URLエンコードが不正です")?;
            let lo = hex_value(bytes[i + 2]).ok_or("URLエンコードが不正です")?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "URLのUTF-8デコードに失敗しました".into())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn resolves_finder_sync_container_tmp_directory() {
        let home = Path::new("/Users/test");
        assert_eq!(
            finder_sync_ticket_dir(home),
            home.join("Library/Containers/dev.skylis.file-manager.finder-sync/Data/tmp")
        );
    }

    #[test]
    fn parses_skylis_switch_and_open_without_trusting_url_finder_window() {
        let req = parse_open_url(&format!(
            "skylis://switch?path=%2FUsers%2Friku%2F%E8%B3%87%E6%96%99+2026%2Fmy%20folder&select=%E8%A6%8B%E7%A9%8D%E3%82%8A%20(1)+final.pdf&finder_window=%2FUsers%2Friku%2FDesktop&token={SAMPLE_TOKEN}"
        ))
        .unwrap();
        assert!(!req.from_finder_switch);
        assert_eq!(req.handoff_token.as_deref(), Some(SAMPLE_TOKEN));
        assert_eq!(req.path, PathBuf::from("/Users/riku/資料+2026/my folder"));
        assert_eq!(req.selected_name.as_deref(), Some("見積り (1)+final.pdf"));
        assert_eq!(req.finder_window, None);

        let open = parse_open_url(&format!(
            "SKYLIS://OPEN?path=%2Ftmp%2Fwork&token={SAMPLE_TOKEN}"
        ))
        .unwrap();
        assert!(!open.from_finder_switch);
        assert_eq!(open.handoff_token, None);
        assert_eq!(open.path, PathBuf::from("/tmp/work"));
        assert_eq!(open.selected_name, None);
        assert_eq!(open.finder_window, None);
    }

    #[test]
    fn verifies_single_use_finder_ticket_atomically_and_rejects_replay_expiry_or_decoupled_window()
    {
        let dir = tempfile::tempdir().unwrap();
        let ticket_path = dir.path().join(format!("handoff-{SAMPLE_TOKEN}.json"));
        let now_ms = 1_700_000_000_000u64;

        // 1. Valid ticket (selected subfolder inside finder_window) -> verified & atomically consumed.
        std::fs::write(
            &ticket_path,
            format!(
                r#"{{"version":1,"path":"/Users/riku/Downloads/Sub","finder_window":"/Users/riku/Downloads","created_at_ms":{}}}"#,
                now_ms - 500
            ),
        )
        .unwrap();
        let req = parse_open_url(&format!(
            "skylis://switch?path=%2FUsers%2Friku%2FDownloads%2FSub&token={SAMPLE_TOKEN}"
        ))
        .unwrap();
        let verified = verify_finder_ticket_in_dir(req.clone(), dir.path(), now_ms);
        assert!(verified.from_finder_switch);
        assert_eq!(
            verified.finder_window,
            Some(PathBuf::from("/Users/riku/Downloads"))
        );
        assert!(!ticket_path.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        // 2. Replay of the same URL fails to enable Finder close.
        let replayed = verify_finder_ticket_in_dir(req, dir.path(), now_ms);
        assert!(!replayed.from_finder_switch);
        assert_eq!(replayed.finder_window, None);

        // 3. Concurrent deliveries of the same ticket allow at most one winner.
        std::fs::write(
            &ticket_path,
            format!(
                r#"{{"version":1,"path":"/Users/riku/Downloads","finder_window":"/Users/riku/Downloads","created_at_ms":{}}}"#,
                now_ms - 100
            ),
        )
        .unwrap();
        let req_a = parse_open_url(&format!(
            "skylis://switch?path=%2FUsers%2Friku%2FDownloads&token={SAMPLE_TOKEN}"
        ))
        .unwrap();
        let req_b = req_a.clone();
        let dir_a = dir.path().to_path_buf();
        let dir_b = dir.path().to_path_buf();
        let h_a = std::thread::spawn(move || verify_finder_ticket_in_dir(req_a, &dir_a, now_ms));
        let h_b = std::thread::spawn(move || verify_finder_ticket_in_dir(req_b, &dir_b, now_ms));
        let res_a = h_a.join().unwrap();
        let res_b = h_b.join().unwrap();
        assert_eq!(
            usize::from(res_a.from_finder_switch) + usize::from(res_b.from_finder_switch),
            1
        );

        // 4. Expired ticket fails.
        std::fs::write(
            &ticket_path,
            format!(
                r#"{{"version":1,"path":"/Users/riku/Downloads","finder_window":"/Users/riku/Downloads","created_at_ms":{}}}"#,
                now_ms - FINDER_TICKET_TTL_MS - 1
            ),
        )
        .unwrap();
        let expired_req = parse_open_url(&format!(
            "skylis://switch?path=%2FUsers%2Friku%2FDownloads&token={SAMPLE_TOKEN}"
        ))
        .unwrap();
        let expired = verify_finder_ticket_in_dir(expired_req, dir.path(), now_ms);
        assert!(!expired.from_finder_switch);
        assert!(!ticket_path.exists());

        // 5. Decoupled finder_window (not ancestor of path) fails.
        std::fs::write(
            &ticket_path,
            format!(
                r#"{{"version":1,"path":"/tmp/work","finder_window":"/Users/riku/Desktop","created_at_ms":{}}}"#,
                now_ms - 100
            ),
        )
        .unwrap();
        let decoupled_req = parse_open_url(&format!(
            "skylis://switch?path=%2Ftmp%2Fwork&token={SAMPLE_TOKEN}"
        ))
        .unwrap();
        let decoupled = verify_finder_ticket_in_dir(decoupled_req, dir.path(), now_ms);
        assert!(!decoupled.from_finder_switch);
        assert_eq!(decoupled.finder_window, None);

        // 6. External skylis://switch without token opens path without closing Finder.
        let external = parse_open_url("skylis://switch?path=%2Ftmp%2Fwork").unwrap();
        let external = verify_finder_ticket_in_dir(external, dir.path(), now_ms);
        assert!(!external.from_finder_switch);
        assert_eq!(external.path, PathBuf::from("/tmp/work"));
    }

    #[test]
    fn parses_local_file_urls_and_rejects_remote_hosts() {
        let local = parse_open_url("file:///Users/riku/My%20Docs/").unwrap();
        assert!(!local.from_finder_switch);
        assert_eq!(local.path, PathBuf::from("/Users/riku/My Docs/"));

        let localhost = parse_open_url("file://localhost/Users/riku/Work?ignored=1#frag").unwrap();
        assert_eq!(localhost.path, PathBuf::from("/Users/riku/Work"));

        assert!(parse_open_url("file://evil.example/Users/riku").is_err());
    }

    #[test]
    fn rejects_invalid_paths_select_traversal_token_nul_and_oversized_urls() {
        assert!(parse_open_url("").is_err());
        assert!(parse_open_url("https://example.com").is_err());
        assert!(parse_open_url("skylis://unknown?path=%2Ftmp").is_err());
        assert!(parse_open_url("skylis://switch?path=relative%2Fdir").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp%2F..%2Fetc").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp&token=not-a-valid-token").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp%00bad").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp&select=..%2Fsecret").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp&select=..").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp&select=a%2Fb").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp&path=%2Fvar").is_err());
        let huge = format!("skylis://open?path=%2F{}", "a".repeat(MAX_URL_BYTES));
        assert!(parse_open_url(&huge).is_err());
    }

    #[test]
    fn resolve_target_splits_regular_file_and_app_package_into_parent_and_selection() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hello").unwrap();
        let app_bundle = dir.path().join("Demo.app");
        std::fs::create_dir(&app_bundle).unwrap();

        let resolved_file = resolve_target(ExternalOpenRequest {
            path: file,
            selected_name: None,
            from_finder_switch: false,
            handoff_token: None,
            finder_window: None,
        });
        assert_eq!(resolved_file.path, dir.path());
        assert_eq!(resolved_file.selected_name.as_deref(), Some("note.txt"));

        let resolved_app = resolve_target(ExternalOpenRequest {
            path: app_bundle,
            selected_name: None,
            from_finder_switch: true,
            handoff_token: None,
            finder_window: Some(dir.path().to_path_buf()),
        });
        assert_eq!(resolved_app.path, dir.path());
        assert_eq!(resolved_app.selected_name.as_deref(), Some("Demo.app"));

        let resolved_dir = resolve_target(ExternalOpenRequest {
            path: dir.path().to_path_buf(),
            selected_name: None,
            from_finder_switch: false,
            handoff_token: None,
            finder_window: None,
        });
        assert_eq!(resolved_dir.path, dir.path());
        assert_eq!(resolved_dir.selected_name, None);
    }
}
