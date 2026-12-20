//! Small versioned preferences; no UI types or unbounded configuration parsing.
use std::path::{Path, PathBuf};

pub const MAX_PINS: usize = 32;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    Light,
    Dark,
    #[default]
    System,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PCloudPrefetch {
    Off,
    #[default]
    Nearby,
    Extended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub naming: crate::naming::Naming,
    pub show_hidden: bool,
    pub restore_tabs: bool,
    pub theme: ThemePreference,
    pub compact: bool,
    pub group_downloads: bool,
    pub auto_gallery: bool,
    pub pcloud_prefetch: PCloudPrefetch,
    pub automatic_sizes: bool,
    pub high_refresh_rate: bool,
    pub smooth_scroll: bool,
    pub performance_overlay: bool,
    pub use_legacy_os_io: bool,
    pub macos_close_finder_on_switch: bool,
    pub tab_bar_left_spacer: bool,
    pub pinned_folders: Vec<PathBuf>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            naming: Default::default(),
            show_hidden: false,
            restore_tabs: true,
            theme: ThemePreference::System,
            compact: false,
            group_downloads: true,
            auto_gallery: true,
            pcloud_prefetch: PCloudPrefetch::default(),
            automatic_sizes: false,
            high_refresh_rate: true,
            smooth_scroll: true,
            performance_overlay: false,
            use_legacy_os_io: false,
            macos_close_finder_on_switch: true,
            tab_bar_left_spacer: true,
            pinned_folders: Vec::new(),
        }
    }
}
impl Settings {
    pub fn decode(text: &str) -> Result<Self, String> {
        if text.len() > 16_384 {
            return Err("設定ファイルが大きすぎます".into());
        }
        let mut settings = Self::default();
        let mut version = false;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (key, value) = line.split_once('=').ok_or("設定ファイルの形式が不正です")?;
            let boolean = || match value {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err("設定値が不正です"),
            };
            match key {
                "naming" => {
                    settings.naming = crate::naming::Naming::decode(value).unwrap_or_default()
                }
                "show_hidden" => settings.show_hidden = boolean()?,
                "restore_tabs" => settings.restore_tabs = boolean()?,
                "version" if value == "1" => version = true,
                "version" => return Err("未対応の設定バージョンです".into()),
                "theme" => {
                    settings.theme = match value {
                        "light" => ThemePreference::Light,
                        "dark" => ThemePreference::Dark,
                        "system" => ThemePreference::System,
                        _ => return Err("テーマ設定が不正です".into()),
                    }
                }
                "compact" => settings.compact = boolean()?,
                "group_downloads" => settings.group_downloads = boolean()?,
                "auto_gallery" => settings.auto_gallery = boolean()?,
                "pcloud_prefetch" => {
                    settings.pcloud_prefetch = match value {
                        "off" => PCloudPrefetch::Off,
                        "nearby" => PCloudPrefetch::Nearby,
                        "extended" => PCloudPrefetch::Extended,
                        _ => return Err("pCloudの画像先読み設定が不正です".into()),
                    }
                }
                "automatic_sizes" => settings.automatic_sizes = boolean()?,
                "high_refresh_rate" => settings.high_refresh_rate = boolean()?,
                "smooth_scroll" => settings.smooth_scroll = boolean()?,
                "performance_overlay" => settings.performance_overlay = boolean()?,
                "use_legacy_os_io" => settings.use_legacy_os_io = boolean()?,
                "macos_close_finder_on_switch" => {
                    settings.macos_close_finder_on_switch = boolean()?
                }
                "tab_bar_left_spacer" => settings.tab_bar_left_spacer = boolean()?,
                // Version 1 files may contain the retired progress presentation options.
                "file_transfer_engine" | "activity_display" => (),
                "pin" => {
                    let path = decode_pin(value)?;
                    if !settings.pinned_folders.iter().any(|p| same_pin(p, &path)) {
                        if settings.pinned_folders.len() == MAX_PINS {
                            return Err("ピン留めは32件までです".into());
                        }
                        settings.pinned_folders.push(path);
                    }
                }
                _ => (),
            }
        }
        if !version {
            return Err("設定バージョンがありません".into());
        }
        Ok(settings)
    }
    pub fn encode(&self) -> String {
        let theme = match self.theme {
            ThemePreference::Light => "light",
            ThemePreference::Dark => "dark",
            ThemePreference::System => "system",
        };
        let mut text = format!(
            "version=1\ntheme={theme}\ncompact={}\ngroup_downloads={}\nauto_gallery={}\nautomatic_sizes={}\nhigh_refresh_rate={}\nsmooth_scroll={}\nperformance_overlay={}\n",
            self.compact,
            self.group_downloads,
            self.auto_gallery,
            self.automatic_sizes,
            self.high_refresh_rate,
            self.smooth_scroll,
            self.performance_overlay
        );
        let prefetch = match self.pcloud_prefetch {
            PCloudPrefetch::Off => "off",
            PCloudPrefetch::Nearby => "nearby",
            PCloudPrefetch::Extended => "extended",
        };
        text.push_str(&format!("pcloud_prefetch={prefetch}\n"));
        text.push_str(&format!("restore_tabs={}\n", self.restore_tabs));
        text.push_str(&format!("use_legacy_os_io={}\n", self.use_legacy_os_io));
        text.push_str(&format!(
            "macos_close_finder_on_switch={}\n",
            self.macos_close_finder_on_switch
        ));
        text.push_str(&format!("show_hidden={}\n", self.show_hidden));
        text.push_str(&format!(
            "tab_bar_left_spacer={}\n",
            self.tab_bar_left_spacer
        ));
        if self.naming != Default::default() {
            text.push_str("naming=");
            text.push_str(
                &serde_json::to_string(&self.naming)
                    .expect("naming preferences contain only strings, enums and flags"),
            );
            text.push('\n');
        }
        for path in &self.pinned_folders {
            text.push_str("pin=");
            for byte in path.to_string_lossy().as_bytes() {
                use std::fmt::Write;
                let _ = write!(text, "{byte:02x}");
            }
            text.push('\n');
        }
        text
    }
    pub fn toggle_pin(&mut self, path: &Path) -> Result<(), String> {
        if let Some(index) = self.pinned_folders.iter().position(|p| same_pin(p, path)) {
            self.pinned_folders.remove(index);
            return Ok(());
        }
        if !path.is_absolute()
            || path
                .to_str()
                .is_none_or(|p| p.contains('\0') || p.len() > 4096)
        {
            return Err("このパスはピン留めできません".into());
        }
        if self.pinned_folders.len() >= MAX_PINS {
            return Err("ピン留めは32件までです".into());
        }
        self.pinned_folders.push(path.to_path_buf());
        if self.encode().len() > 16_384 {
            self.pinned_folders.pop();
            return Err("ピン留めするパスが長すぎます".into());
        }
        Ok(())
    }
}

pub fn same_pin(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn decode_pin(value: &str) -> Result<PathBuf, String> {
    if value.len() % 2 != 0 || value.len() > 8192 || !value.is_ascii() {
        return Err("ピン留め設定が不正です".into());
    }
    let bytes: Result<Vec<_>, _> = (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16))
        .collect();
    let text = String::from_utf8(bytes.map_err(|_| "ピン留め設定が不正です")?)
        .map_err(|_| "ピン留め設定が不正です")?;
    let path = PathBuf::from(&text);
    if !path.is_absolute() || text.contains('\0') {
        return Err("ピン留めには絶対パスが必要です".into());
    }
    Ok(path)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcloud_prefetch_defaults_to_nearby_and_roundtrips_on_all_platforms() {
        let legacy = Settings::decode("version=1\nauto_gallery=false\n").unwrap();
        assert_eq!(legacy.pcloud_prefetch, PCloudPrefetch::Nearby);
        assert!(!legacy.auto_gallery);
        for (mode, key) in [
            (PCloudPrefetch::Off, "off"),
            (PCloudPrefetch::Nearby, "nearby"),
            (PCloudPrefetch::Extended, "extended"),
        ] {
            let settings = Settings {
                pcloud_prefetch: mode,
                ..legacy.clone()
            };
            let saved = settings.encode();
            assert!(saved.contains(&format!("pcloud_prefetch={key}\n")));
            assert_eq!(Settings::decode(&saved).unwrap(), settings);
        }
        assert!(Settings::decode("version=1\npcloud_prefetch=invalid\n").is_err());
    }

    #[test]
    fn naming_roundtrips_and_bad_data_preserves_other_preferences() {
        let mut value = Settings::decode("version=1\nshow_hidden=true\nnaming=bad\n").unwrap();
        assert!(value.show_hidden);
        assert_eq!(value.naming, crate::naming::Naming::default());
        value.naming.folders.custom = Some("制作={DATE}".into());
        value.naming.folders.preset = crate::naming::Preset::Date;
        value.naming.text.custom = Some("メモ_{NUMBER}".into());
        value.naming.text.customized = true;
        assert_eq!(Settings::decode(&value.encode()).unwrap(), value);
    }
    #[test]
    fn naming_imports_only_one_old_pattern_per_kind() {
        use crate::naming::NewItem::*;
        let json = r#"{"folders":{"items":[{"pattern":"新しいフォルダー"},{"pattern":"非選択"},{"pattern":"作業_{NUMBER}"}],"default":2},"text":{"items":[{"pattern":"新しいテキスト ドキュメント"},{"pattern":"{DATE}_メモ"}],"default":0}}"#;
        let value = Settings::decode(&format!("version=1\nnaming={json}\n")).unwrap();
        assert_eq!(value.naming.folders.pattern(Folder), "作業_{NUMBER}");
        assert_eq!(value.naming.text.pattern(Text), Text.standard());
        assert_eq!(value.naming.text.custom.as_deref(), Some("{DATE}_メモ"));
        let saved = value.encode();
        assert!(!saved.contains("items") && !saved.contains("非選択"));
        assert_eq!(Settings::decode(&saved).unwrap(), value);
    }
    #[test]
    fn retired_progress_modes_are_ignored_on_load_and_omitted_on_save() {
        for engine in ["os_integrated", "os_dialog"] {
            for display in ["status_bar", "window"] {
                let value = Settings::decode(&format!(
                    "version=1\nfile_transfer_engine={engine}\nactivity_display={display}\nshow_hidden=true\n"
                ))
                .unwrap();
                assert!(value.show_hidden);
                let saved = value.encode();
                assert!(!saved.contains("file_transfer_engine="));
                assert!(!saved.contains("activity_display="));
                assert_eq!(Settings::decode(&saved).unwrap(), value);
            }
        }
    }

    #[test]
    fn use_legacy_os_io_defaults_false_roundtrips_and_coexists_with_retired_keys() {
        let missing = Settings::decode("version=1\ntheme=system\n").unwrap();
        assert!(!missing.use_legacy_os_io);

        let enabled = Settings::decode(
            "version=1\nfile_transfer_engine=os_integrated\nuse_legacy_os_io=true\n",
        )
        .unwrap();
        assert!(enabled.use_legacy_os_io);
        let saved = enabled.encode();
        assert!(saved.contains("use_legacy_os_io=true\n"));
        assert!(!saved.contains("file_transfer_engine="));
        assert_eq!(Settings::decode(&saved).unwrap(), enabled);
    }

    #[test]
    fn hidden_visibility_migrates_off_and_persists_independently_of_tab_restore() {
        let mut value = Settings::decode("version=1\nrestore_tabs=false\n").unwrap();
        assert!(!value.show_hidden);
        value.show_hidden = true;
        assert_eq!(Settings::decode(&value.encode()).unwrap(), value);
        assert!(Settings::decode("version=1\nshow_hidden=maybe\n").is_err());
    }
    #[test]
    fn tab_restore_migrates_defaults_and_can_be_disabled() {
        let mut value = Settings::decode("version=1\ncompact=true\n").unwrap();
        assert!(value.restore_tabs);
        value.restore_tabs = false;
        assert_eq!(Settings::decode(&value.encode()).unwrap(), value);
        assert!(Settings::decode("version=1\nrestore_tabs=maybe\n").is_err());
    }
    #[test]
    fn tab_bar_left_spacer_defaults_true_migrates_and_roundtrips() {
        assert!(Settings::default().tab_bar_left_spacer);
        let legacy = Settings::decode("version=1\nrestore_tabs=true\n").unwrap();
        assert!(legacy.tab_bar_left_spacer);

        for value in [true, false] {
            let settings = Settings {
                tab_bar_left_spacer: value,
                ..Default::default()
            };
            let saved = settings.encode();
            assert!(
                saved.contains(&format!("tab_bar_left_spacer={value}\n")),
                "{saved}"
            );
            assert_eq!(Settings::decode(&saved).unwrap(), settings);
        }
        assert!(Settings::decode("version=1\ntab_bar_left_spacer=maybe\n").is_err());
    }
    #[test]
    fn pins_round_trip_unicode_and_separators_without_injection() {
        let root = if cfg!(windows) {
            "C:\\資料=記録"
        } else {
            "/資料=記録"
        };
        let mut settings = Settings::default();
        settings.toggle_pin(Path::new(root)).unwrap();
        assert_eq!(Settings::decode(&settings.encode()).unwrap(), settings);
        settings.toggle_pin(Path::new(root)).unwrap();
        assert!(settings.pinned_folders.is_empty());
        assert!(settings.toggle_pin(Path::new("relative")).is_err());
        assert!(Settings::decode("version=1\npin=ff\n").is_err());
    }
    #[test]
    fn pins_limit_is_enforced_before_mutation() {
        let mut settings = Settings::default();
        for n in 0..MAX_PINS {
            let path = if cfg!(windows) {
                format!("C:\\folder{n}")
            } else {
                format!("/folder{n}")
            };
            settings.toggle_pin(Path::new(&path)).unwrap();
        }
        let before = settings.clone();
        let path = if cfg!(windows) {
            "C:\\overflow"
        } else {
            "/overflow"
        };
        assert!(settings.toggle_pin(Path::new(path)).is_err());
        assert_eq!(settings, before);
        assert_eq!(Settings::decode(&settings.encode()).unwrap(), settings);
    }
    #[test]
    fn performance_display_rejects_invalid_values() {
        assert!(Settings::decode("version=1\nperformance_overlay=sometimes\n").is_err());
    }
    #[test]
    fn performance_display_defaults_off_and_survives_round_trip() {
        let mut settings = Settings::decode("version=1\nhigh_refresh_rate=false\n").unwrap();
        assert!(!settings.performance_overlay);
        settings.performance_overlay = true;
        assert_eq!(Settings::decode(&settings.encode()).unwrap(), settings);
        assert!(!settings.high_refresh_rate);
    }
    #[test]
    fn motion_preferences_reject_invalid_values() {
        for key in ["high_refresh_rate", "smooth_scroll"] {
            assert!(Settings::decode(&format!("version=1\n{key}=sometimes\n")).is_err());
        }
    }
    #[test]
    fn motion_preferences_migrate_and_persist_independently() {
        let old = Settings::decode("version=1\ntheme=dark\ncompact=true").unwrap();
        assert!(old.high_refresh_rate && old.smooth_scroll);
        for (high_refresh_rate, smooth_scroll) in [(false, true), (true, false), (false, false)] {
            let changed = Settings {
                high_refresh_rate,
                smooth_scroll,
                ..old.clone()
            };
            assert_eq!(Settings::decode(&changed.encode()).unwrap(), changed);
        }
    }
    #[test]
    fn defaults_and_round_trip() {
        let initial = Settings::default();
        assert!(initial.group_downloads);
        assert!(!initial.automatic_sizes);
        let changed = Settings {
            theme: ThemePreference::Dark,
            compact: true,
            ..initial
        };
        assert_eq!(Settings::decode(&changed.encode()).unwrap(), changed);
    }
    #[test]
    fn corrupt_or_future_configuration_is_not_silently_overwritten() {
        assert!(Settings::decode("version=99\ntheme=light").is_err());
        assert!(Settings::decode("version=1\nautomatic_sizes=yes").is_err());
        assert!(Settings::decode(&"x".repeat(20_000)).is_err());
    }
    #[test]
    fn missing_fields_use_safe_defaults_and_unknown_fields_are_ignored() {
        assert_eq!(
            Settings::decode("version=1\nfuture_key=value").unwrap(),
            Settings::default()
        );
    }
}

#[cfg(test)]
mod macos_finder_settings_tests {
    use super::*;

    #[test]
    fn macos_close_finder_on_switch_defaults_true_and_roundtrips() {
        let legacy = Settings::decode("version=1\nrestore_tabs=true\n").unwrap();
        assert!(legacy.macos_close_finder_on_switch);

        let mut custom = Settings::default();
        custom.macos_close_finder_on_switch = false;
        let encoded = custom.encode();
        let decoded = Settings::decode(&encoded).unwrap();
        assert!(!decoded.macos_close_finder_on_switch);
    }
}
