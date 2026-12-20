//! Shared between settings previews and exclusive creates. Never interprets expanded text.
use chrono::{Datelike, NaiveDateTime};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewItem {
    Folder,
    Text,
}

impl NewItem {
    pub fn standard(self) -> &'static str {
        match self {
            Self::Folder => "新しいフォルダー",
            Self::Text => "新しいテキスト ドキュメント",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Standard,
    Date,
    Timestamp,
    JapaneseDate,
    DateAndName,
    ParentAndNumber,
}

impl Preset {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Standard, "標準"),
        (Self::Date, "日付"),
        (Self::Timestamp, "日時"),
        (Self::JapaneseDate, "日本語の日付"),
        (Self::DateAndName, "日付と名前"),
        (Self::ParentAndNumber, "親フォルダーと連番"),
    ];

    pub fn pattern(self, kind: NewItem) -> &'static str {
        match self {
            Self::Standard => kind.standard(),
            Self::Date => "{DATE}",
            Self::Timestamp => "{YYYY}{MM}{DD}_{HH}{mm}{ss}",
            Self::JapaneseDate => "{YYYY}年{MM}月{DD}日",
            Self::DateAndName => match kind {
                NewItem::Folder => "{DATE}_作業",
                NewItem::Text => "{DATE}_メモ",
            },
            Self::ParentAndNumber => "{PARENT}_{NUMBER}",
        }
    }
}

/// Keep both choices so switching modes never destroys the last valid edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameRule {
    pub preset: Preset,
    pub customized: bool,
    pub custom: Option<String>,
}

impl NameRule {
    pub fn pattern(&self, kind: NewItem) -> &str {
        if self.customized
            && let Some(pattern) = &self.custom
        {
            return pattern;
        }
        self.preset.pattern(kind)
    }

    pub fn validate(&self, kind: NewItem) -> Result<(), String> {
        if let Some(pattern) = &self.custom {
            // Never form a reserved device name with a fictitious parent.
            candidate(kind, pattern, Some("_"), NaiveDateTime::default(), 1)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Naming {
    pub folders: NameRule,
    pub text: NameRule,
}

impl Naming {
    pub fn get(&self, kind: NewItem) -> &NameRule {
        match kind {
            NewItem::Folder => &self.folders,
            NewItem::Text => &self.text,
        }
    }

    pub fn decode(json: &str) -> Option<Self> {
        // The earlier development build stored a list per kind. Import its active
        // pattern, or the first custom entry if the standard name was active.
        fn read(value: &serde_json::Value, kind: NewItem) -> Option<NameRule> {
            if let Some(items) = value.get("items").and_then(|v| v.as_array()) {
                let index = usize::try_from(value.get("default")?.as_u64()?).ok()?;
                let selected = items.get(index)?.get("pattern")?.as_str()?;
                let customized = selected != kind.standard();
                let custom = if customized {
                    Some(selected)
                } else {
                    items
                        .iter()
                        .filter_map(|i| i.get("pattern")?.as_str())
                        .find(|p| *p != kind.standard())
                };
                return Some(NameRule {
                    customized,
                    custom: custom.map(str::to_owned),
                    ..Default::default()
                });
            }
            serde_json::from_value(value.clone()).ok()
        }
        let object: serde_json::Value = serde_json::from_str(json).ok()?;
        let rule = |key: &str, kind| {
            read(&object[key], kind)
                .filter(|r| r.validate(kind).is_ok())
                .unwrap_or_default()
        };
        Some(Self {
            folders: rule("folders", NewItem::Folder),
            text: rule("text", NewItem::Text),
        })
    }
}

pub fn candidate(
    kind: NewItem,
    pattern: &str,
    parent: Option<&str>,
    time: NaiveDateTime,
    n: u32,
) -> Result<String, String> {
    use std::fmt::Write;
    if pattern.trim().is_empty() || pattern.len() > 1024 {
        return Err("書式を1〜1024バイトで入力してください".into());
    }
    let mut result = String::new();
    let mut numbered = false;
    let mut rest = pattern;
    while let Some(i) = rest.find(['{', '}']) {
        result.push_str(&rest[..i]);
        let Some((key, tail)) = rest[i..].strip_prefix('{').and_then(|s| s.split_once('}')) else {
            return Err("プレースホルダーの括弧を確認してください".into());
        };
        rest = tail;
        match key {
            "PARENT" => result.push_str(parent.ok_or("親フォルダー名を取得できません")?),
            "NUMBER" => {
                numbered = true;
                let _ = write!(result, "{n:03}");
            }
            "WEEKDAY" => result.push(
                ['日', '月', '火', '水', '木', '金', '土']
                    [time.weekday().num_days_from_sunday() as usize],
            ),
            _ => {
                let format = match key {
                    "DATE" => "%Y-%m-%d",
                    "TIME" => "%H-%M-%S",
                    "YYYY" => "%Y",
                    "YY" => "%y",
                    "MM" => "%m",
                    "DD" => "%d",
                    "HH" => "%H",
                    "mm" => "%M",
                    "ss" => "%S",
                    _ => return Err("未対応のプレースホルダーです".into()),
                };
                let _ = write!(result, "{}", time.format(format));
            }
        }
        if result.len() > 1020 {
            return Err("名前が長すぎます".into());
        }
    }
    result.push_str(rest);
    if n > 1 && !numbered {
        let _ = write!(result, " ({n})");
    }
    if kind == NewItem::Text {
        result.push_str(".txt");
    }
    validate_name(&result)?;
    Ok(result)
}

pub fn validate_name(name: &str) -> Result<(), String> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().count() == 4
            && stem
                .chars()
                .last()
                .is_some_and(|c| "123456789¹²³".contains(c));
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
        || reserved
        || name.encode_utf16().count() > 255
    {
        return Err("名前に使用できない文字、予約名、末尾の空白・ピリオドが含まれています".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use NewItem::*;
    fn name(pattern: &str, n: u32) -> Result<String, String> {
        let now = chrono::NaiveDate::from_ymd_opt(2026, 2, 1)
            .unwrap()
            .and_hms_opt(3, 4, 5)
            .unwrap();
        candidate(Text, pattern, Some("親{NUMBER}"), now, n)
    }
    #[test]
    fn naming_validation_does_not_invent_reserved_parent_names() {
        let rule = NameRule {
            custom: Some("{PARENT}UX".into()),
            customized: true,
            ..Default::default()
        };
        assert!(rule.validate(Folder).is_ok());
        assert!(candidate(Folder, "{PARENT}UX", Some("A"), NaiveDateTime::default(), 1).is_err());
        assert!(candidate(Folder, "{PARENT}UX", None, NaiveDateTime::default(), 1).is_err());
    }

    #[test]
    fn naming_expands_once_and_numbers_before_extension() {
        assert_eq!(
            name("{DATE}_{TIME}_{WEEKDAY}_{PARENT}_{NUMBER}", 2).unwrap(),
            "2026-02-01_03-04-05_日_親{NUMBER}_002.txt"
        );
        assert_eq!(
            name("{YYYY}{YY}{MM}{DD}_{HH}{mm}{ss}", 2).unwrap(),
            "2026260201_030405 (2).txt"
        );
        assert_eq!(name("{NUMBER}-{NUMBER}", 1000).unwrap(), "1000-1000.txt");
        for bad in ["", " ", "{", "}", "{foo}", "../file", "NUL", "a:b", "a\n"] {
            assert!(name(bad, 1).is_err(), "{bad}");
        }
        assert!(name(&"x".repeat(251), 1).is_ok());
        assert!(name(&"x".repeat(251), 2).is_err());
    }
}
