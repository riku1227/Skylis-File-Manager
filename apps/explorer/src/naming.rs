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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    pub name: String,
    pub pattern: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    pub items: Vec<Template>,
    pub default: usize,
}

pub const MAX_TEMPLATES: usize = 8;
impl Choices {
    fn new(kind: NewItem) -> Self {
        Self {
            items: vec![Template {
                name: "標準".into(),
                pattern: kind.standard().into(),
            }],
            default: 0,
        }
    }

    pub fn validate(&self, kind: NewItem) -> Result<(), String> {
        if self.items.len() > MAX_TEMPLATES
            || self.default >= self.items.len()
            || self.items[0].name != "標準"
        {
            return Err("テンプレートは標準を含めて8件までです".into());
        }
        for (i, item) in self.items.iter().enumerate() {
            if item.name.trim().is_empty()
                || item.name.chars().count() > 30
                || item.name.chars().any(char::is_control)
            {
                return Err("テンプレート名は1〜30文字で入力してください".into());
            }
            if self.items[..i].iter().any(|other| other.name == item.name) {
                return Err("同じ名前のテンプレートがあります".into());
            }
            // A neutral placeholder cannot accidentally form a reserved device name.
            // Always revalidate with the real parent on creation.
            candidate(kind, &item.pattern, Some("_"), NaiveDateTime::default(), 1)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Templates {
    pub folders: Choices,
    pub text: Choices,
}
impl Default for Templates {
    fn default() -> Self {
        Self {
            folders: Choices::new(NewItem::Folder),
            text: Choices::new(NewItem::Text),
        }
    }
}
impl Templates {
    pub fn get(&self, kind: NewItem) -> &Choices {
        match kind {
            NewItem::Folder => &self.folders,
            NewItem::Text => &self.text,
        }
    }
    pub fn decode(json: &str) -> Option<Self> {
        let value: Self = serde_json::from_str(json).ok()?;
        for kind in [NewItem::Folder, NewItem::Text] {
            value.get(kind).validate(kind).ok()?;
        }
        Some(value)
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
        let mut choices = Choices::new(Folder);
        choices.items[0].pattern = "{PARENT}UX".into();
        assert!(choices.validate(Folder).is_ok());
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
