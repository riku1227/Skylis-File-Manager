//! The selected mode, examples and editable pattern share one settings page.
use super::*;
use crate::{
    naming::{NameRule, Naming, NewItem, Preset, candidate},
    search::TextInput,
    settings::Preferences,
};
use gpui::{EntityInputHandler, SharedString};

pub(super) struct NamingEditor {
    pub(super) pattern: Entity<TextInput>,
    kind: NewItem,
    rule: NameRule,
    error: Option<String>,
}

impl NamingEditor {
    pub(super) fn new(
        preferences: &Entity<Preferences>,
        w: &Window,
        cx: &mut Context<Explorer>,
    ) -> Self {
        let kind = NewItem::Folder;
        let rule = preferences.read(cx).value.naming.get(kind).clone();
        let pattern = cx.new(|cx| {
            let mut field = TextInput::new(cx);
            field.placeholder = "例　{DATE}_制作".into();
            field.set_text(rule.pattern(kind).to_owned(), false, w, cx);
            field
        });
        cx.observe(&pattern, |view, input, cx| {
            let editor = &view.naming;
            let field = input.read(cx);
            if !editor.rule.customized || field.is_composing() {
                return;
            }
            if field.content.as_ref() == editor.rule.pattern(editor.kind) {
                view.naming.error = None;
            } else {
                let mut rule = editor.rule.clone();
                rule.custom = Some(field.content.to_string());
                view.save_naming(rule, cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            pattern,
            kind,
            rule,
            error: None,
        }
    }

    pub(super) fn editing(&self, w: &Window, cx: &App) -> bool {
        self.rule.customized && self.pattern.focus_handle(cx).is_focused(w)
    }

    fn reset_input(&mut self, select: bool, w: &Window, cx: &mut Context<Explorer>) {
        self.error = None;
        let value = self.rule.pattern(self.kind).to_owned();
        self.pattern
            .update(cx, |field, cx| field.set_text(value, select, w, cx));
    }

    pub(super) fn sync(&mut self, naming: &Naming, w: &Window, cx: &mut Context<Explorer>) {
        let rule = naming.get(self.kind);
        if rule != &self.rule {
            self.rule = rule.clone();
            self.reset_input(false, w, cx);
        }
    }
}

impl Explorer {
    fn save_naming(&mut self, rule: NameRule, cx: &mut Context<Self>) -> bool {
        let editor = &mut self.naming;
        if let Err(message) = rule.validate(editor.kind) {
            editor.error = Some(message);
            return false;
        }
        let mut next = self.preferences.read(cx).value.clone();
        if next.naming.get(editor.kind) != &editor.rule {
            editor.error = Some("別のウィンドウで設定が変更されました".into());
            return false;
        }
        match editor.kind {
            NewItem::Folder => next.naming.folders = rule.clone(),
            NewItem::Text => next.naming.text = rule.clone(),
        }
        if next.encode().len() > crate::settings_data::MAX_SETTINGS_BYTES {
            editor.error = Some("設定の容量を超えます。書式を短くしてください".into());
            return false;
        }
        editor.rule = rule;
        editor.error = None;
        self.preferences
            .update(cx, |p, cx| p.change(|s| s.naming = next.naming, cx));
        true
    }

    fn select_naming_kind(&mut self, kind: NewItem, w: &mut Window, cx: &mut Context<Self>) {
        if self.naming.kind == kind || self.naming.pattern.read(cx).is_composing() {
            return;
        }
        self.naming.kind = kind;
        self.naming.rule = self.preferences.read(cx).value.naming.get(kind).clone();
        self.naming.reset_input(false, w, cx);
        w.focus(&self.settings_focus, cx);
        cx.notify();
    }

    pub(super) fn choose_naming(
        &mut self,
        customized: bool,
        preset: Preset,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let n = &self.naming;
        if n.pattern.read(cx).is_composing() {
            return;
        }
        if customized && n.rule.customized {
            w.focus(&n.pattern.focus_handle(cx), cx);
            return;
        }
        let mut rule = n.rule.clone();
        let first_edit = customized && rule.custom.is_none();
        if first_edit {
            rule.custom = Some(preset.pattern(n.kind).into());
        }
        rule.customized = customized;
        rule.preset = preset;
        if self.save_naming(rule, cx) {
            self.naming.reset_input(first_edit, w, cx);
            if customized {
                w.focus(&self.naming.pattern.focus_handle(cx), cx);
            } else {
                w.focus(&self.settings_focus, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn naming_body(&self, t: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let n = &self.naming;
        let kind = n.kind;
        let is_text = kind == NewItem::Text;
        let customized = n.rule.customized;
        let preset = n.rule.preset;
        if customized {
            n.pattern.update(cx, |input, _| input.theme = t);
        }
        let parent = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.read(cx).path())
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str());
        let now = chrono::Local::now().naive_local();
        let sample = |pattern: &str, attempt| {
            candidate(
                kind,
                pattern,
                Some(parent.unwrap_or("イラスト")),
                now,
                attempt,
            )
        };
        let mut tabs = row()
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
                row()
                    .id(label)
                    .debug_selector(move || label.into())
                    .py(px(7.))
                    .px(px(4.))
                    .text_color(color)
                    .cursor_pointer()
                    .when(kind == key, |d| d.border_b_2().border_color(color))
                    .child(svg().path(icon).size(px(16.)).text_color(color))
                    .child(label)
                    .on_click(
                        cx.listener(move |view, _, w, cx| view.select_naming_kind(key, w, cx)),
                    ),
            );
        }
        let mut modes = row()
            .mt(px(14.))
            .p(px(3.))
            .gap(px(3.))
            .rounded(px(7.))
            .bg(t.c("surface.field"));
        for (custom, label) in [(false, "プリセット"), (true, "カスタマイズ")] {
            let active = customized == custom;
            modes =
                modes.child(
                    row()
                        .id(label)
                        .debug_selector(move || label.into())
                        .flex_1()
                        .h(px(30.))
                        .justify_center()
                        .cursor_pointer()
                        .rounded(px(5.))
                        .text_color(t.c(if active {
                            "accent.fg"
                        } else {
                            "text.secondary"
                        }))
                        .when(active, |d| {
                            d.bg(t.c("surface.chip-selected"))
                                .shadow_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                        })
                        .when(!active, |d| d.hover(|s| s.bg(t.c("state.hover"))))
                        .child(label)
                        .on_click(cx.listener(move |view, _, w, cx| {
                            view.choose_naming(custom, preset, w, cx)
                        })),
                );
        }
        let mut content = div()
            .text_size(px(13.))
            .line_height(px(19.))
            .child(tabs)
            .child(modes);
        if customized {
            let field = row()
                .mt(px(6.))
                .h(px(36.))
                .px(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.c(if n.error.is_some() {
                    "danger.fg"
                } else {
                    "border.content"
                }))
                .bg(t.c("surface.field"))
                .child(div().flex_1().min_w_0().child(n.pattern.clone()))
                .when(is_text, |d| d.child(caption(".txt", t)));
            let mut tokens = div().mt(px(6.)).flex().flex_wrap().gap(px(6.));
            for (token, label) in [
                ("{DATE}", "日付"),
                ("{TIME}", "時刻"),
                ("{PARENT}", "親フォルダー"),
                ("{NUMBER}", "連番"),
                ("{YYYY}", "年"),
                ("{YY}", "年の下2桁"),
                ("{MM}", "月"),
                ("{DD}", "日"),
                ("{WEEKDAY}", "曜日"),
                ("{HH}", "時"),
                ("{mm}", "分"),
                ("{ss}", "秒"),
            ] {
                tokens = tokens.child(
                    row()
                        .id(token)
                        .debug_selector(move || token.into())
                        .px(px(8.))
                        .h(px(28.))
                        .gap(px(5.))
                        .rounded(px(5.))
                        .bg(t.c("surface.field"))
                        .hover(|s| s.bg(t.c("accent.soft")))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .child(label)
                        .child(caption(token, t).text_color(t.c("accent.fg")))
                        .on_click(cx.listener(move |view, _, w, cx| {
                            let input = &view.naming.pattern;
                            if input.read(cx).is_composing() {
                                return;
                            }
                            input.update(cx, |field, cx| {
                                field.replace_text_in_range(None, token, w, cx)
                            });
                            w.focus(&input.focus_handle(cx), cx);
                        })),
                );
            }
            content = content
                .child(div().mt(px(14.)).child("名前の書式"))
                .child(field)
                .child(caption("クリックでカーソル位置に挿入", t).mt(px(12.)))
                .child(tokens);
        } else {
            let mut list = div().mt(px(12.));
            for (key, label) in Preset::ALL {
                let active = key == preset;
                let example = sample(key.pattern(kind), 1)
                    .unwrap_or_else(|_| "この場所では使用できません".into());
                list = list.child(
                    row()
                        .id(label)
                        .debug_selector(move || label.into())
                        .h(px(33.))
                        .px(px(10.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(t.c("selection.bg")).text_color(t.c("accent.fg"))
                        })
                        .when(!active, |d| d.hover(|s| s.bg(t.c("state.hover"))))
                        .child(
                            div()
                                .size(px(14.))
                                .rounded_full()
                                .border_1()
                                .border_color(t.c(if active { "accent.fg" } else { "text.muted" }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(active, |d| {
                                    d.child(div().size(px(8.)).rounded_full().bg(t.c("accent.fg")))
                                }),
                        )
                        .child(div().flex_shrink_0().child(label))
                        .child(div().flex_1())
                        .child(caption(example, t).min_w_0().truncate())
                        .on_click(
                            cx.listener(move |view, _, w, cx| {
                                view.choose_naming(false, key, w, cx)
                            }),
                        ),
                );
            }
            content = content.child(list);
        }
        let pattern = if customized {
            n.pattern.read(cx).content.as_ref()
        } else {
            preset.pattern(kind)
        };
        let example = sample(pattern, 1);
        let error = n.error.as_ref().or_else(|| example.as_ref().err());
        let preview = row()
            .mt(px(14.))
            .rounded(px(8.))
            .p(px(12.))
            .gap(px(12.))
            .bg(t.c("selection.bg"))
            .child(
                svg()
                    .path(if is_text {
                        "icons/file.svg"
                    } else {
                        "icons/folder.svg"
                    })
                    .size(px(36.))
                    .text_color(t.c("accent.fg")),
            )
            .child(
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
                            .my(px(2.))
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .truncate()
                            .child(example.as_ref().cloned().unwrap_or_else(|_| "—".into())),
                    )
                    .child(
                        caption(
                            match sample(pattern, 2) {
                                Ok(next) => format!("同名の場合　{next}"),
                                Err(_) => "同名時の候補を作成できません".into(),
                            },
                            t,
                        )
                        .truncate(),
                    ),
            );
        content
            .when_some(error, |d, msg| {
                d.child(
                    div()
                        .mt(px(6.))
                        .text_size(px(12.))
                        .text_color(t.c("danger.fg"))
                        .child(msg.clone()),
                )
            })
            .child(preview)
    }
}

fn row() -> gpui::Div {
    div().flex().items_center().gap(px(8.))
}
fn caption(label: impl Into<SharedString>, t: Theme) -> gpui::Div {
    let label: SharedString = label.into();
    div()
        .text_size(px(11.5))
        .text_color(t.c("text.muted"))
        .child(label)
}
