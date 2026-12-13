//! macOS Finder Sync extension status and System Settings helpers.
pub const FINDER_SYNC_BUNDLE_ID: &str = "dev.skylis.file-manager.finder-sync";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExtensionState {
    Enabled,
    Disabled,
    NotInstalled,
    #[default]
    Unknown,
}

pub fn parse_pluginkit_status(stdout: &str, bundle_id: &str) -> ExtensionState {
    for line in stdout.lines() {
        let trimmed = line.trim_start_matches(['+', '-', '!', ' ', '\t']);
        let matches_id = trimmed == bundle_id
            || trimmed.starts_with(&format!("{bundle_id}("))
            || trimmed.starts_with(&format!("{bundle_id} "))
            || trimmed.starts_with(&format!("{bundle_id}\t"));
        if !matches_id {
            continue;
        }
        return match line.as_bytes().first().copied() {
            Some(b'+') => ExtensionState::Enabled,
            Some(b'-') | Some(b' ') | Some(b'\t') => ExtensionState::Disabled,
            _ => ExtensionState::Unknown,
        };
    }
    ExtensionState::NotInstalled
}

pub fn query_extension_state() -> ExtensionState {
    #[cfg(target_os = "macos")]
    {
        let Ok(output) = std::process::Command::new("/usr/bin/pluginkit")
            .args(["-m", "-i", FINDER_SYNC_BUNDLE_ID])
            .output()
        else {
            return ExtensionState::Unknown;
        };
        if !output.status.success() {
            return ExtensionState::Unknown;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_pluginkit_status(&stdout, FINDER_SYNC_BUNDLE_ID)
    }
    #[cfg(not(target_os = "macos"))]
    {
        ExtensionState::Unknown
    }
}

pub fn set_extension_enabled(enabled: bool) -> Result<ExtensionState, String> {
    #[cfg(target_os = "macos")]
    {
        let election = if enabled { "use" } else { "ignore" };
        let output = std::process::Command::new("/usr/bin/pluginkit")
            .args(["-e", election, "-i", FINDER_SYNC_BUNDLE_ID])
            .output()
            .map_err(|e| format!("pluginkit の実行に失敗しました: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            return Err(if detail.is_empty() {
                "Finder拡張の切り替えに失敗しました。Skylis.app を一度起動して登録されたか確認してください。".into()
            } else {
                format!("Finder拡張の切り替えに失敗しました: {detail}")
            });
        }
        Ok(query_extension_state())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = enabled;
        Err("Finder連携は macOS 専用です".into())
    }
}

pub fn open_login_items_settings() -> Result<String, String> {
    open_system_settings(
        "x-apple.systempreferences:com.apple.LoginItems-Settings.extension",
        "ログイン項目と機能拡張の設定を開きました。",
    )
}

pub fn open_automation_settings() -> Result<String, String> {
    open_system_settings(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation",
        "オートメーションの設定を開きました。",
    )
}

fn open_system_settings(url: &str, ok_message: &str) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/open")
            .arg(url)
            .output()
            .map_err(|e| format!("システム設定を開けませんでした: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "システム設定を開けませんでした ({})",
                output.status
            ));
        }
        Ok(ok_message.into())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (url, ok_message);
        Err("macOS 専用の操作です".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pluginkit_output_states() {
        assert_eq!(
            parse_pluginkit_status(
                "+    dev.skylis.file-manager.finder-sync(0.1.0)
",
                FINDER_SYNC_BUNDLE_ID
            ),
            ExtensionState::Enabled
        );
        assert_eq!(
            parse_pluginkit_status(
                "-    dev.skylis.file-manager.finder-sync(0.1.0)
",
                FINDER_SYNC_BUNDLE_ID
            ),
            ExtensionState::Disabled
        );
        assert_eq!(
            parse_pluginkit_status(
                "     dev.skylis.file-manager.finder-sync(0.1.0)
",
                FINDER_SYNC_BUNDLE_ID
            ),
            ExtensionState::Disabled
        );
        assert_eq!(
            parse_pluginkit_status("", FINDER_SYNC_BUNDLE_ID),
            ExtensionState::NotInstalled
        );
        assert_eq!(
            parse_pluginkit_status(
                "+    dev.skylis.file-manager.finder-sync.other(0.1.0)
",
                FINDER_SYNC_BUNDLE_ID
            ),
            ExtensionState::NotInstalled
        );
    }
}
