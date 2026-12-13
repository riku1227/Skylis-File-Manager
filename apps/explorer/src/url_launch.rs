//! Parsing and validation for external open-URL events (`skylis://` and `file://`).
use std::path::{Component, Path, PathBuf};

pub const MAX_URLS_PER_BATCH: usize = 8;
const MAX_URL_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalOpenRequest {
    pub path: PathBuf,
    pub selected_name: Option<String>,
    pub from_finder_switch: bool,
    pub finder_window: Option<PathBuf>,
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

    let from_finder_switch = if host.eq_ignore_ascii_case("switch") {
        true
    } else if host.eq_ignore_ascii_case("open") {
        false
    } else {
        return Err(format!("未対応のSkylis URLアクションです: {host}"));
    };

    let mut path_value: Option<String> = None;
    let mut select_value: Option<String> = None;
    let mut finder_window_value: Option<String> = None;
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
        } else if key == "finder_window" {
            if finder_window_value.is_some() {
                return Err("Skylis URLのfinder_windowパラメーターが重複しています".into());
            }
            let decoded = percent_decode(value)?;
            if !decoded.is_empty() {
                validate_posix_absolute_path(&decoded)?;
                finder_window_value = Some(decoded);
            }
        }
    }

    let raw_path = path_value.ok_or("Skylis URLにpathパラメーターがありません")?;
    validate_posix_absolute_path(&raw_path)?;

    Ok(ExternalOpenRequest {
        path: PathBuf::from(raw_path),
        selected_name: select_value,
        from_finder_switch,
        finder_window: finder_window_value.map(PathBuf::from),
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
        finder_window: None,
    })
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

    #[test]
    fn parses_skylis_switch_and_open_with_unicode_spaces_and_literal_plus() {
        let req = parse_open_url(
            "skylis://switch?path=%2FUsers%2Friku%2F%E8%B3%87%E6%96%99+2026%2Fmy%20folder&select=%E8%A6%8B%E7%A9%8D%E3%82%8A%20(1)+final.pdf&finder_window=%2FUsers%2Friku%2F%E8%B3%87%E6%96%99%2B2026",
        )
        .unwrap();
        assert!(req.from_finder_switch);
        assert_eq!(req.path, PathBuf::from("/Users/riku/資料+2026/my folder"));
        assert_eq!(req.selected_name.as_deref(), Some("見積り (1)+final.pdf"));
        assert_eq!(
            req.finder_window,
            Some(PathBuf::from("/Users/riku/資料+2026"))
        );

        let open = parse_open_url("SKYLIS://OPEN?path=%2Ftmp%2Fwork").unwrap();
        assert!(!open.from_finder_switch);
        assert_eq!(open.path, PathBuf::from("/tmp/work"));
        assert_eq!(open.selected_name, None);
        assert_eq!(open.finder_window, None);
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
    fn rejects_invalid_paths_select_traversal_nul_and_oversized_urls() {
        assert!(parse_open_url("").is_err());
        assert!(parse_open_url("https://example.com").is_err());
        assert!(parse_open_url("skylis://unknown?path=%2Ftmp").is_err());
        assert!(parse_open_url("skylis://switch?path=relative%2Fdir").is_err());
        assert!(parse_open_url("skylis://switch?path=%2Ftmp%2F..%2Fetc").is_err());
        assert!(
            parse_open_url("skylis://switch?path=%2Ftmp&finder_window=%2Ftmp%2F..%2Fetc").is_err()
        );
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
            finder_window: None,
        });
        assert_eq!(resolved_file.path, dir.path());
        assert_eq!(resolved_file.selected_name.as_deref(), Some("note.txt"));

        let resolved_app = resolve_target(ExternalOpenRequest {
            path: app_bundle,
            selected_name: None,
            from_finder_switch: true,
            finder_window: Some(dir.path().to_path_buf()),
        });
        assert_eq!(resolved_app.path, dir.path());
        assert_eq!(resolved_app.selected_name.as_deref(), Some("Demo.app"));

        let resolved_dir = resolve_target(ExternalOpenRequest {
            path: dir.path().to_path_buf(),
            selected_name: None,
            from_finder_switch: false,
            finder_window: None,
        });
        assert_eq!(resolved_dir.path, dir.path());
        assert_eq!(resolved_dir.selected_name, None);
    }
}
