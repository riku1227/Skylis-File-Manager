use std::path::{Path, PathBuf};

/// 戻る/進む の履歴。移動元フォルダーで選択していた名前も覚えておき、戻ったときに選択を復元する。
#[derive(Debug, Clone)]
pub struct History<T = PathBuf> {
    back: Vec<(T, Option<String>, u64)>,
    forward: Vec<(T, Option<String>, u64)>,
    current: T,
    visit: u64,
    next_visit: u64,
}

impl<T: Clone + PartialEq> History<T> {
    pub fn new(start: T) -> Self {
        Self {
            back: Vec::new(),
            forward: Vec::new(),
            current: start,
            visit: 0,
            next_visit: 1,
        }
    }

    pub fn current(&self) -> &T {
        &self.current
    }

    /// Stable across back/forward, distinct even on a new branch to the same path.
    /// Views can key a bounded cache by visit without putting heavy state on the stacks.
    pub fn visit_id(&self) -> u64 {
        self.visit
    }

    /// 現在の場所をそのまま差し替える（ボリューム改名時など）
    pub fn replace_current(&mut self, to: T) {
        self.current = to;
        self.new_visit();
    }

    fn new_visit(&mut self) {
        self.visit = self.next_visit;
        self.next_visit = self.next_visit.wrapping_add(1);
    }

    /// 新しい場所へ移動。`selected` は今の場所で選んでいた項目名。
    pub fn push(&mut self, to: T, selected: Option<String>) {
        if to == self.current {
            return;
        }
        let from = std::mem::replace(&mut self.current, to);
        self.back.push((from, selected, self.visit));
        self.new_visit();
        self.forward.clear();
    }

    /// 戻る。戻り先と、そこで選んでいた項目名を返す。
    pub fn go_back(&mut self, selected: Option<String>) -> Option<(T, Option<String>)> {
        let (to, sel, visit) = self.back.pop()?;
        let from = std::mem::replace(&mut self.current, to.clone());
        self.forward.push((from, selected, self.visit));
        self.visit = visit;
        Some((to, sel))
    }

    pub fn go_forward(&mut self, selected: Option<String>) -> Option<(T, Option<String>)> {
        let (to, sel, visit) = self.forward.pop()?;
        let from = std::mem::replace(&mut self.current, to.clone());
        self.back.push((from, selected, self.visit));
        self.visit = visit;
        Some((to, sel))
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

/// パンくず用に、パスを (表示名, そこまでのパス) に分解する
pub fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        let label = match comp {
            std::path::Component::Prefix(p) => p.as_os_str().to_string_lossy().into_owned(),
            std::path::Component::RootDir => {
                // Windowsでは "C:" + "\" をまとめて1つにする
                if out.is_empty() {
                    "/".into()
                } else {
                    continue;
                }
            }
            other => other.as_os_str().to_string_lossy().into_owned(),
        };
        out.push((label, acc.clone()));
    }
    // Windowsのドライブ部分は "C:\" を指すように補正
    if let Some(first) = out.first_mut()
        && first.1.as_os_str().len() == 2
        && first.0.ends_with(':')
    {
        first.1.push("\\");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visit_ids_follow_history_but_not_replacements_or_new_branches() {
        let mut h = History::new("a");
        let first = h.visit_id();
        h.push("b", None);
        let second = h.visit_id();
        h.go_back(None);
        assert_eq!(h.visit_id(), first);
        h.go_forward(None);
        assert_eq!(h.visit_id(), second);
        h.go_back(None);
        h.push("b", None);
        assert_ne!(h.visit_id(), second);
        let third = h.visit_id();
        h.replace_current("c");
        assert_ne!(h.visit_id(), third);
    }

    #[test]
    fn back_forward_restores_selection() {
        let mut h = History::<PathBuf>::new("a".into());
        h.push("b".into(), Some("b".into()));
        h.push("c".into(), Some("x".into()));
        assert_eq!(
            h.go_back(Some("y".into())),
            Some(("b".into(), Some("x".into())))
        );
        assert_eq!(h.go_forward(None), Some(("c".into(), Some("y".into()))));
        assert!(!h.can_go_forward());
    }

    #[cfg(windows)]
    #[test]
    fn breadcrumbs_windows() {
        let b = breadcrumbs(Path::new(r"C:\Users\me"));
        let labels: Vec<_> = b.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels, vec!["C:", "Users", "me"]);
        assert_eq!(b[0].1, PathBuf::from(r"C:\"));
        assert_eq!(b[2].1, PathBuf::from(r"C:\Users\me"));
    }
}
