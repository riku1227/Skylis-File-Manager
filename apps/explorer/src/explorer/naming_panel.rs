//! Per-window drafts; only complete, valid templates reach shared preferences.
use super::*;
use crate::{
    naming::{Choices, NewItem, Template, Templates, candidate},
    search::TextInput,
    settings::Preferences,
};
use gpui::{EntityInputHandler, SharedString};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Popup {
    Choose,
    Manage,
    Presets,
    Tokens,
    Add,
    Rename,
    Copy,
    Delete,
}
use Popup::*;

pub(super) struct NamingEditor {
    pub(super) pattern: Entity<TextInput>,
    name: Entity<TextInput>,
    kind: NewItem,
    index: usize,
    snapshot: Choices,
    popup: Option<Popup>,
    error: Option<String>,
    dialog_error: Option<String>,
}
impl NamingEditor {
    pub(super) fn new(
        preferences: &Entity<Preferences>,
        w: &Window,
        cx: &mut Context<Explorer>,
    ) -> Self {
        let snapshot = preferences.read(cx).value.naming.folders.clone();
        let index = snapshot.default;
        let pattern = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.placeholder = "例　{DATE}_制作".into();
            input.set_text(snapshot.items[index].pattern.clone(), false, w, cx);
            input
        });
        cx.observe(&pattern, |view, input, cx| {
            let field = input.read(cx);
            if field.is_composing() {
                return;
            }
            let n = &view.naming;
            let new = field.content.to_string();
            if n.snapshot.items[n.index].pattern == new {
                view.naming.error = None;
            } else {
                let mut changed = n.snapshot.clone();
                changed.items[n.index].pattern = new;
                view.save_choices(changed, n.index, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            pattern,
            name: cx.new(|cx| {
                let mut input = TextInput::new(cx);
                input.placeholder = "テンプレート名".into();
                input
            }),
            kind: NewItem::Folder,
            index,
            snapshot,
            popup: None,
            error: None,
            dialog_error: None,
        }
    }

    fn load(&mut self, choices: &Choices, index: usize, w: &Window, cx: &mut Context<Explorer>) {
        self.snapshot = choices.clone();
        self.index = index;
        self.popup = None;
        self.error = None;
        self.pattern.update(cx, |field, cx| {
            field.set_text(choices.items[index].pattern.clone(), false, w, cx)
        });
    }

    pub(super) fn sync(&mut self, templates: &Templates, w: &Window, cx: &mut Context<Explorer>) {
        let choices = templates.get(self.kind);
        if choices != &self.snapshot {
            self.load(choices, choices.default, w, cx);
        }
    }
    pub(super) fn dismiss(&mut self) {
        self.popup = None;
    }
}

impl Explorer {
    fn save_choices(&mut self, choices: Choices, index: usize, cx: &mut Context<Self>) -> bool {
        let kind = self.naming.kind;
        let mut next = self.preferences.read(cx).value.clone();
        let result = if next.naming.get(kind) != &self.naming.snapshot {
            Err("別のウィンドウで設定が変更されました".into())
        } else {
            choices.validate(kind)
        };
        if let Err(error) = result {
            self.naming.error = Some(error);
            return false;
        }
        match kind {
            NewItem::Folder => next.naming.folders = choices.clone(),
            NewItem::Text => next.naming.text = choices.clone(),
        }
        if next.encode().len() > 16_384 {
            self.naming.error = Some("設定の容量を超えます。書式を短くしてください".into());
            return false;
        }
        self.naming.snapshot = choices;
        self.naming.index = index;
        self.naming.error = None;
        self.preferences
            .update(cx, |p, cx| p.change(|s| s.naming = next.naming, cx));
        true
    }

    fn pick(
        &mut self,
        kind: NewItem,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices = self.preferences.read(cx).value.naming.get(kind).clone();
        self.naming.kind = kind;
        self.naming
            .load(&choices, index.unwrap_or(choices.default), w, cx);
        w.focus(&self.settings_focus, cx);
        cx.notify();
    }

    fn popup(&mut self, mode: Popup, w: &mut Window, cx: &mut Context<Self>) {
        let n = &mut self.naming;
        if n.pattern.read(cx).is_composing() {
            return;
        }
        n.popup = Some(mode);
        n.dialog_error = None;
        if matches!(mode, Add | Rename | Copy) {
            let item = &n.snapshot.items[n.index];
            let name = match mode {
                Rename => item.name.clone(),
                Copy => format!("{} のコピー", item.name),
                _ => String::new(),
            };
            n.name
                .update(cx, |field, cx| field.set_text(name, true, w, cx));
            w.focus(&n.name.focus_handle(cx), cx);
        } else {
            w.focus(&self.settings_focus, cx)
        }
        cx.notify();
    }
    fn dismiss_naming(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.naming.dismiss();
        w.focus(&self.settings_focus, cx);
        cx.notify();
    }
    fn confirm_naming(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let n = &self.naming;
        if n.name.read(cx).is_composing() {
            return;
        }
        let name = n.name.read(cx).content.trim().to_owned();
        let mut choices = n.snapshot.clone();
        let mut i = n.index;
        let kind = n.kind;
        match n.popup {
            Some(Add | Copy) => {
                let pattern = if n.popup == Some(Copy) {
                    choices.items[i].pattern.clone()
                } else {
                    "{DATE}".into()
                };
                i = choices.items.len();
                choices.items.push(Template { name, pattern });
            }
            Some(Rename) if i != 0 => choices.items[i].name = name,
            Some(Delete) if i != 0 => {
                choices.items.remove(i);
                if choices.default == i {
                    choices.default = 0
                } else if choices.default > i {
                    choices.default -= 1
                }
                i = choices.default;
            }
            _ => return,
        }
        let draft_error = self.naming.error.take();
        if self.save_choices(choices, i, cx) {
            self.pick(kind, Some(i), w, cx)
        } else {
            self.naming.dialog_error = self.naming.error.take();
            self.naming.error = draft_error;
        }
        cx.notify();
    }

    pub(super) fn naming_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let n = &self.naming;
        let input = if n.popup.is_some() {
            &n.name
        } else {
            &n.pattern
        };
        if input.read(cx).is_composing() {
            return true;
        }
        if n.popup.is_some() {
            match key {
                "escape" => self.dismiss_naming(w, cx),
                "enter" => self.confirm_naming(w, cx),
                _ => return true,
            }
            cx.stop_propagation();
            return true;
        }
        key != "escape" && input.focus_handle(cx).is_focused(w)
    }

    fn set_pattern(&mut self, text: &str, insert: bool, w: &mut Window, cx: &mut Context<Self>) {
        let field = self.naming.pattern.clone();
        if field.read(cx).is_composing() {
            return;
        }
        field.update(cx, |field, cx| {
            if insert {
                field.replace_text_in_range(None, text, w, cx)
            } else {
                field.set_text(text.into(), false, w, cx)
            }
        });
        self.naming.dismiss();
        w.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }
    pub(super) fn naming_body(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let n = &self.naming;
        let kind = n.kind;
        let is_text = kind == NewItem::Text;
        let item = &n.snapshot.items[n.index];
        let default = n.snapshot.default == n.index;
        let mut tabs = div()
            .flex()
            .gap(px(16.))
            .border_b_1()
            .border_color(t.c("border.subtle"));
        for (key, label, icon) in [
            (NewItem::Folder, "フォルダー", "icons/folder-outline.svg"),
            (NewItem::Text, "テキストファイル", "icons/file.svg"),
        ] {
            let color = t.c(if kind == key {
                "accent.fg"
            } else {
                "text.secondary"
            });
            tabs = tabs.child(
                div()
                    .id(label)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .py(px(8.))
                    .px(px(4.))
                    .text_color(color)
                    .when(kind == key, |d| d.border_b_2().border_color(color))
                    .cursor_pointer()
                    .child(svg().path(icon).size(px(16.)).text_color(color))
                    .child(label)
                    .on_click(cx.listener(move |view, _, w, cx| view.pick(key, None, w, cx))),
            );
        }
        let mut tokens = div().flex().flex_wrap().gap(px(6.)).mt(px(8.));
        for token in ["{DATE}", "{TIME}", "{PARENT}", "{NUMBER}"] {
            tokens =
                tokens.child(button(token, t).bg(t.c("surface.field")).on_click(
                    cx.listener(move |view, _, w, cx| view.set_pattern(token, true, w, cx)),
                ));
        }
        tokens = tokens.child(
            button("その他 ⌄", t).on_click(cx.listener(|view, _, w, cx| view.popup(Tokens, w, cx))),
        );
        let parent = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.read(cx).path())
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str());
        let pattern = n.pattern.read(cx).content.clone();
        let now = chrono::Local::now().naive_local();
        let sample = |attempt| {
            candidate(
                kind,
                &pattern,
                Some(parent.unwrap_or("イラスト")),
                now,
                attempt,
            )
        };
        let example = sample(1);
        let error = n.error.as_ref().or_else(|| example.as_ref().err());
        let mut preview = div()
            .mt(px(17.))
            .rounded(px(8.))
            .p(px(14.))
            .flex()
            .items_center()
            .gap(px(14.))
            .bg(t.c("selection.bg"))
            .child(
                svg()
                    .path(if is_text {
                        "icons/file.svg"
                    } else {
                        "icons/folder.svg"
                    })
                    .size(px(38.))
                    .text_color(t.c("accent.fg")),
            );
        preview = preview.child(
            div()
                .flex_1()
                .min_w_0()
                .child(caption(
                    if parent.is_none() && pattern.contains("{PARENT}") {
                        "プレビュー（親フォルダーの例　イラスト）"
                    } else {
                        "プレビュー"
                    },
                    t,
                ))
                .child(
                    div()
                        .mt(px(2.))
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .truncate()
                        .child(example.as_ref().cloned().unwrap_or_else(|_| "—".into())),
                )
                .child(
                    caption(
                        match sample(2) {
                            Ok(next) => format!("同名の場合　{next}"),
                            Err(_) => "同名時の候補を作成できません".into(),
                        },
                        t,
                    )
                    .truncate(),
                ),
        );
        let shortcut = if is_text {
            "「新しいテキスト ドキュメント」で使います。拡張子は .txt です。"
        } else if cfg!(target_os = "macos") {
            "⌘ ⇧ N で使います。右クリックで別の名前も選べます。"
        } else {
            "Ctrl + Shift + N で使います。右クリックで別の名前も選べます。"
        };
        div()
            .text_size(px(13.))
            .line_height(px(19.))
            .child(tabs)
            .child(div().mt(px(16.)).child("テンプレート"))
            .child(
                row()
                    .mt(px(6.))
                    .child(
                        button_base("naming-choose", t)
                            .debug_selector(|| "naming-choose".into())
                            .flex_1()
                            .min_w_0()
                            .justify_start()
                            .h(px(35.))
                            .child(div().min_w_0().truncate().child(item.name.clone()))
                            .when(default, |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .text_color(t.c("accent.fg"))
                                        .bg(t.c("accent.soft"))
                                        .child("既定"),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                svg()
                                    .path("icons/chevron-down.svg")
                                    .size(px(14.))
                                    .text_color(t.c("text.secondary")),
                            )
                            .on_click(cx.listener(|view, _, w, cx| view.popup(Choose, w, cx))),
                    )
                    .child(
                        button("＋ 追加", t)
                            .on_click(cx.listener(|view, _, w, cx| view.popup(Add, w, cx))),
                    )
                    .child(
                        button("•••", t)
                            .on_click(cx.listener(|view, _, w, cx| view.popup(Manage, w, cx))),
                    ),
            )
            .child(
                row()
                    .mt(px(12.))
                    .justify_between()
                    .child("名前の書式")
                    .child(
                        button("プリセットから選ぶ ⌄", t)
                            .text_color(t.c("accent.fg"))
                            .border_0()
                            .on_click(cx.listener(|view, _, w, cx| view.popup(Presets, w, cx))),
                    ),
            )
            .child(input(&n.pattern, t, cx).when(is_text, |d| d.child(caption(".txt", t))))
            .child(tokens)
            .when_some(error, |d, msg| {
                d.child(
                    div()
                        .mt(px(5.))
                        .text_size(px(12.))
                        .text_color(t.c("danger.fg"))
                        .child(msg.clone()),
                )
            })
            .child(preview)
            .child(
                row()
                    .id("naming-default")
                    .debug_selector(|| "naming-default".into())
                    .mt(px(16.))
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(16.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(t.c("button.border"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(default, |d| {
                                d.bg(t.c("button.primary.bg"))
                                    .text_color(t.c("text.on-accent"))
                                    .child("✓")
                            }),
                    )
                    .child("このテンプレートを既定にする")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let n = &view.naming;
                        if n.error.is_some() {
                            return;
                        }
                        let mut choices = n.snapshot.clone();
                        choices.default = if default { 0 } else { n.index };
                        view.save_choices(choices, n.index, cx);
                        cx.notify();
                    })),
            )
            .child(
                caption(
                    if default {
                        shortcut.to_owned()
                    } else {
                        format!("現在の既定　{}", n.snapshot.items[n.snapshot.default].name)
                    },
                    t,
                )
                .ml(px(24.))
                .mt(px(3.)),
            )
    }
    pub(super) fn naming_overlay(
        &self,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let n = &self.naming;
        let mode = n.popup?;
        let kind = n.kind;
        let title = match mode {
            Choose => "テンプレートを選択",
            Presets => "プリセットから選ぶ",
            Tokens => "プレースホルダーを挿入",
            Manage => "テンプレートを管理",
            Add => "テンプレートを追加",
            Rename => "テンプレート名を変更",
            Copy => "テンプレートを複製",
            Delete => "テンプレートを削除しますか？",
        };
        let mut body = div()
            .id("naming-options")
            .max_h(px(310.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(5.));
        match mode {
            Choose => {
                for (i, item) in n.snapshot.items.iter().enumerate() {
                    body = body.child(
                        button_base(("naming-entry", i), t)
                            .justify_start()
                            .h(px(36.))
                            .child(div().truncate().child(item.name.clone()))
                            .when(i == n.snapshot.default, |d| {
                                d.child(div().text_color(t.c("accent.fg")).child("既定"))
                            })
                            .child(
                                caption(item.pattern.clone(), t)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .on_click(
                                cx.listener(move |view, _, w, cx| view.pick(kind, Some(i), w, cx)),
                            ),
                    );
                }
            }
            Presets => {
                for (label, pattern) in [
                    ("標準", kind.standard()),
                    ("日付", "{DATE}"),
                    ("日時", "{YYYY}{MM}{DD}_{HH}{mm}{ss}"),
                    ("日本語の日付", "{YYYY}年{MM}月{DD}日"),
                    (
                        "日付と名前",
                        if kind == NewItem::Text {
                            "{DATE}_メモ"
                        } else {
                            "{DATE}_作業"
                        },
                    ),
                    ("親フォルダーと連番", "{PARENT}_{NUMBER}"),
                ] {
                    body = body.child(
                        button(label, t)
                            .justify_between()
                            .child(caption(pattern, t).truncate())
                            .on_click(cx.listener(move |view, _, w, cx| {
                                view.set_pattern(pattern, false, w, cx)
                            })),
                    );
                }
            }
            Tokens => {
                for (token, label) in [
                    ("{YYYY}", "年"),
                    ("{YY}", "年（下2桁）"),
                    ("{MM}", "月"),
                    ("{DD}", "日"),
                    ("{HH}", "時"),
                    ("{mm}", "分"),
                    ("{ss}", "秒"),
                    ("{WEEKDAY}", "曜日"),
                    ("{PARENT}", "親フォルダー"),
                    ("{NUMBER}", "連番（001から）"),
                    ("{DATE}", "日付"),
                    ("{TIME}", "時刻"),
                ] {
                    body = body.child(
                        button(token, t)
                            .justify_between()
                            .child(caption(label, t))
                            .on_click(cx.listener(move |view, _, w, cx| {
                                view.set_pattern(token, true, w, cx)
                            })),
                    );
                }
            }
            Manage => {
                for (action, label) in [
                    (Copy, "複製"),
                    (Rename, "テンプレート名を変更"),
                    (Delete, "削除"),
                ] {
                    if n.index != 0 || action == Copy {
                        body = body.child(
                            button(label, t)
                                .when(action == Delete, |d| d.text_color(t.c("danger.fg")))
                                .on_click(
                                    cx.listener(move |view, _, w, cx| view.popup(action, w, cx)),
                                ),
                        );
                    }
                }
                body = body.child(button("標準の書式に戻す", t).on_click(cx.listener(
                    move |view, _, w, cx| view.set_pattern(kind.standard(), false, w, cx),
                )));
            }
            _ => {
                if mode == Delete {
                    body = body.child(div().child(format!(
                        "「{}」を削除します。作成済みの項目は残ります。",
                        n.snapshot.items[n.index].name
                    )));
                } else {
                    body = body.child(input(&n.name, t, cx));
                }
                body = body.when_some(n.dialog_error.clone(), |d, msg| {
                    d.child(div().text_color(t.c("danger.fg")).child(msg))
                });
            }
        }
        let confirm = matches!(mode, Add | Copy | Rename | Delete);
        let card = div()
            .w(px(384.))
            .max_w_full()
            .max_h_full()
            .rounded(px(10.))
            .p(px(18.))
            .bg(t.c("surface.dialog"))
            .shadow_lg()
            .text_size(px(13.))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .mb(px(14.))
                    .child(title),
            )
            .child(body)
            .child(
                row()
                    .mt(px(14.))
                    .justify_end()
                    .child(
                        button("キャンセル", t)
                            .on_click(cx.listener(|view, _, w, cx| view.dismiss_naming(w, cx))),
                    )
                    .when(confirm, |d| {
                        d.child(
                            div()
                                .id("naming-confirm")
                                .debug_selector(move || {
                                    if mode == Delete {
                                        "削除".into()
                                    } else {
                                        "保存".into()
                                    }
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(30.))
                                .px(px(14.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .child(if mode == Delete { "削除" } else { "保存" })
                                .bg(t.c(if mode == Delete {
                                    "danger.solid"
                                } else {
                                    "button.primary.bg"
                                }))
                                .text_color(t.c("text.on-accent"))
                                .hover(|s| s.opacity(0.88))
                                .on_click(cx.listener(|view, _, w, cx| view.confirm_naming(w, cx))),
                        )
                    }),
            )
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(t.c("surface.backdrop"))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view, _, w, cx| {
                        cx.stop_propagation();
                        view.dismiss_naming(w, cx)
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn row() -> gpui::Div {
    div().flex().items_center().gap(px(8.))
}
fn button(label: &'static str, t: Theme) -> gpui::Stateful<gpui::Div> {
    button_base(label, t)
        .debug_selector(move || label.into())
        .child(label)
}
fn button_base(id: impl Into<gpui::ElementId>, t: Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .cursor_pointer()
        .h(px(30.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("button.border"))
        .bg(t.c("button.bg"))
        .hover(|s| s.bg(t.c("button.hover.bg")))
        .text_size(px(12.))
}
fn caption(label: impl Into<SharedString>, t: Theme) -> gpui::Div {
    let label: SharedString = label.into();
    div()
        .text_size(px(11.5))
        .text_color(t.c("text.muted"))
        .child(label)
}
fn input(field: &Entity<TextInput>, t: Theme, cx: &mut Context<Explorer>) -> gpui::Div {
    field.update(cx, |input, _| input.theme = t);
    row()
        .mt(px(5.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("border.content"))
        .bg(t.c("surface.field"))
        .h(px(36.))
        .px(px(10.))
        .child(div().flex_1().min_w_0().child(field.clone()))
}
