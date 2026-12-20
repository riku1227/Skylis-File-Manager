//! Window-level editor for one mounted drive. A draft stays local to this
//! window until Save revalidates the same volume on a background worker.
use super::*;
use crate::{
    motion,
    settings_data::{DriveId, DriveMode},
};
use gpui::{AnyElement, FontWeight, MouseButton, Role, Task, Toggled};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

const MODES: [(DriveMode, &str, &str); 3] = [
    (DriveMode::Cloud, "なし", "drive-prefetch-off"),
    (DriveMode::Nearby, "標準", "drive-prefetch-standard"),
    (DriveMode::Extended, "多め", "drive-prefetch-extended"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Cloud,
    Amount,
    Cancel,
    Save,
}

pub(super) struct Dialog {
    root: PathBuf,
    drive: Option<DriveId>,
    cloud: bool,
    amount: DriveMode,
    focus: Option<Control>,
    error: Option<&'static str>,
    pub(super) pending: Option<Task<()>>,
}

impl Dialog {
    fn editable(&self) -> bool {
        self.drive.is_some() && self.pending.is_none() && self.error.is_none()
    }

    fn mode(&self) -> DriveMode {
        if self.cloud {
            self.amount
        } else {
            DriveMode::Local
        }
    }

    fn tab(&mut self, backwards: bool) {
        use Control::*;
        let controls: &[Control] = if !self.editable() {
            &[Cancel]
        } else if self.cloud {
            &[Cloud, Amount, Cancel, Save]
        } else {
            &[Cloud, Cancel, Save]
        };
        let position = controls.iter().position(|field| Some(*field) == self.focus);
        let n = controls.len();
        let index = if backwards {
            (position.unwrap_or(0) + n - 1) % n
        } else {
            position.map_or(0, |i| (i + 1) % n)
        };
        self.focus = Some(controls[index]);
    }

    fn step_amount(&mut self, back: bool) {
        let index = MODES
            .iter()
            .position(|&(mode, ..)| mode == self.amount)
            .unwrap_or(1);
        let n = MODES.len();
        self.amount = MODES[(index + if back { n - 1 } else { 1 }) % n].0;
        self.focus = Some(Control::Amount);
    }
}

impl Explorer {
    pub(super) fn open_drive_settings(
        &mut self,
        root: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activity.modal() || self.settings_open {
            return;
        }
        self.open_settings(None, w, cx);
        self.drive_settings = Some(Dialog {
            root: root.to_owned(),
            drive: None,
            cloud: false,
            amount: DriveMode::Nearby,
            focus: None,
            error: None,
            pending: None,
        });
        self.probe_settings_drive(false, w, cx);
    }

    fn probe_settings_drive(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.drive_settings else {
            return;
        };
        if !self.settings_open || dialog.pending.is_some() || (save && !dialog.editable()) {
            return;
        }
        let root = dialog.root.clone();
        let worker = cx
            .background_executor()
            .spawn(async move { crate::cloud_drive::probe(&root) });
        dialog.pending = Some(cx.spawn_in(w, async move |view, cx| {
            let actual = worker.await;
            let _ = view.update_in(cx, |view, w, cx| {
                if !view.settings_open { return; }
                let Some(dialog) = &mut view.drive_settings else { return };
                dialog.pending = None;
                if save {
                    if let Some(id) = actual.filter(|id| Some(*id) == dialog.drive) {
                        let mode = dialog.mode();
                        view.apply_drive_mode(id, mode, w, cx);
                    } else {
                        dialog.error = Some("ドライブが取り外されたか、別のドライブに変わりました。設定は変更されていません。");
                    }
                } else if let Some(id) = actual {
                    let mode = view.preferences.read(cx).value.drive_mode(id);
                    dialog.drive = Some(id);
                    dialog.cloud = mode != DriveMode::Local;
                    if dialog.cloud { dialog.amount = mode; }
                } else {
                    dialog.error = Some("このドライブを識別できないため、クラウド設定を利用できません。");
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn apply_drive_mode(
        &mut self,
        id: DriveId,
        mode: DriveMode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.preferences.read(cx).value.clone();
        if next.drive_mode(id) != mode {
            next.set_drive_mode(id, mode);
            if next.encode().len() > crate::settings_data::MAX_SETTINGS_BYTES {
                if let Some(dialog) = &mut self.drive_settings {
                    dialog.error = Some("設定ファイルの容量を超えるため変更できません。");
                }
                return;
            }
            self.preferences
                .update(cx, |p, cx| p.change(|s| *s = next, cx));
            if let Some(error) = &self.preferences.read(cx).error {
                self.tab_error = Some(error.clone());
            }
        }
        self.close_settings(w, cx);
    }

    fn drive_settings_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Control::*;
        cx.stop_propagation();
        let Some(dialog) = &mut self.drive_settings else {
            return;
        };
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => self.close_settings(w, cx),
            "tab" => dialog.tab(event.keystroke.modifiers.shift),
            "enter" | "space" if event.is_held => return,
            "enter" | "space" if dialog.focus == Some(Cancel) => self.close_settings(w, cx),
            _ if !dialog.editable() => return,
            "enter" => self.probe_settings_drive(true, w, cx),
            "space" if dialog.focus == Some(Save) => self.probe_settings_drive(true, w, cx),
            "space" if dialog.focus == Some(Amount) => dialog.step_amount(false),
            "space" => {
                dialog.cloud = !dialog.cloud;
                dialog.focus = Some(Cloud);
            }
            "left" | "right" | "up" | "down" if dialog.cloud => {
                dialog.step_amount(matches!(key, "left" | "up"));
            }
            _ => return,
        }
        cx.notify();
    }

    fn edit_drive_draft(&mut self, amount: Option<DriveMode>, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.drive_settings else {
            return;
        };
        if !dialog.editable() || !self.settings_open {
            return;
        }
        dialog.focus = None;
        match amount {
            None => dialog.cloud = !dialog.cloud,
            Some(mode) if dialog.cloud => dialog.amount = mode,
            _ => return,
        }
        cx.notify();
    }

    fn drive_controls(
        &self,
        dialog: &Dialog,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editable = dialog.editable();
        let enabled = editable && dialog.cloud;
        let switch = div()
            .id("drive-cloud")
            .debug_selector(|| "drive-cloud".into())
            .role(Role::Switch)
            .aria_label("クラウドドライブとして扱う")
            .aria_toggled(if dialog.cloud {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(8.))
            .px(px(8.))
            .py(px(9.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(dialog.focus == Some(Control::Cloud), |d| {
                d.border_color(t.c("focus.ring"))
            })
            .when(editable, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.c("state.hover")))
                    .on_click(cx.listener(|this, _, _, cx| this.edit_drive_draft(None, cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(heading("クラウドドライブとして扱う"))
                    .child(caption(
                        "フォルダーサイズの計算と配下の検索を手動にします。",
                        t,
                    )),
            )
            .child(motion::switch(
                "drive-cloud-toggle",
                dialog.cloud,
                36.,
                t.c("surface.field"),
                t.c("button.primary.bg"),
                t.c("text.secondary"),
                t.c("text.on-accent"),
            ));
        let options = div()
            .flex()
            .mt(px(10.))
            .gap(px(3.))
            .p(px(3.))
            .rounded(px(9.))
            .bg(t.c("surface.field"))
            .children(MODES.map(|(mode, label, id)| {
                let selected = dialog.cloud && dialog.amount == mode;
                let limit = mode.prefetch_limits().map_or_else(
                    || "先読みなし".to_string(),
                    |(files, bytes)| format!("{files}枚 / {} MiB", bytes / (1024 * 1024)),
                );
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(Role::RadioButton)
                    .aria_label(format!("{label} {limit}"))
                    .aria_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .flex_1()
                    .min_w_0()
                    .rounded(px(6.))
                    .py(px(7.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(selected, |d| {
                        d.bg(t.c("surface.chip-selected"))
                            .text_color(t.c("accent.fg"))
                            .shadow_sm()
                    })
                    .when(selected && dialog.focus == Some(Control::Amount), |d| {
                        d.border_color(t.c("focus.ring"))
                    })
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .when(!selected, |d| d.hover(|s| s.bg(t.c("state.hover"))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_drive_draft(Some(mode), cx)
                            }))
                    })
                    .child(heading(label))
                    .child(
                        div()
                            .mt(px(2.))
                            .text_size(px(11.))
                            .text_color(t.c("text.secondary"))
                            .child(limit),
                    )
            }));
        div()
            .px(px(12.))
            .py(px(10.))
            .flex_shrink_0()
            .child(switch)
            .child(
                div()
                    .mx(px(9.))
                    .my(px(8.))
                    .h(px(1.))
                    .bg(t.c("border.subtle")),
            )
            .child(
                div()
                    .px(px(9.))
                    .pt(px(5.))
                    .pb(px(9.))
                    .child(heading("画像の先読み"))
                    .child(caption(
                        "画像フォルダーの先頭や、選択した画像の前後を読み込みます。",
                        t,
                    ))
                    .child(options.opacity(if enabled { 1. } else { 0.5 }))
                    .child(caption(
                        if dialog.drive.is_none() {
                            "ドライブを確認しています…"
                        } else if !dialog.cloud {
                            "クラウドドライブに設定すると先読み量を選べます。"
                        } else if dialog.amount == DriveMode::Cloud {
                            "ギャラリーや詳細のサムネイルは通常どおり取得します。"
                        } else {
                            "表示は1回の先読みの上限です。画像の取得には通信が発生します。"
                        },
                        t,
                    )),
            )
    }

    pub(super) fn render_drive_settings(
        &self,
        dialog: &Dialog,
        t: Theme,
        progress: f32,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editable = dialog.editable();
        let saving = dialog.pending.is_some() && dialog.drive.is_some();
        let header = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(20.))
            .pr(px(12.))
            .py(px(12.))
            .bg(t.c("surface.chrome"))
            .border_b_1()
            .border_color(t.c("border.subtle"))
            .child(
                svg()
                    .path("icons/drive.svg")
                    .size(px(20.))
                    .text_color(t.c("icon.default")),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("ドライブ設定"),
            )
            .child(
                div()
                    .rounded(px(5.))
                    .bg(t.c("badge.bg"))
                    .text_color(t.c("badge.fg"))
                    .px(px(7.))
                    .py(px(2.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(dialog.root.display().to_string()),
            )
            .child(div().flex_1())
            .child(
                icon_button("drive-settings-close", "icons/x.svg", true, t)
                    .debug_selector(|| "drive-settings-close".into())
                    .aria_label("閉じる")
                    .on_click(cx.listener(|this, _, w, cx| this.close_settings(w, cx))),
            );
        let body = div()
            .id("drive-settings-body")
            .min_h_0()
            .overflow_y_scroll()
            .when_some(dialog.error, |d, error| {
                d.child(
                    div()
                        .id("drive-settings-error")
                        .debug_selector(|| "drive-settings-error".into())
                        .p(px(20.))
                        .text_color(t.c("danger.fg"))
                        .child(error),
                )
            })
            .when(dialog.error.is_none(), |d| {
                d.child(self.drive_controls(dialog, t, cx))
            });
        let cancel = if dialog.error.is_some() {
            "閉じる"
        } else {
            "キャンセル"
        };
        let footer = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .px(px(20.))
            .py(px(12.))
            .bg(t.c("surface.chrome"))
            .border_t_1()
            .border_color(t.c("border.subtle"))
            .child(
                button(
                    "drive-cancel",
                    cancel,
                    t,
                    false,
                    dialog.focus == Some(Control::Cancel),
                )
                .on_click(cx.listener(|this, _, w, cx| this.close_settings(w, cx))),
            )
            .when(dialog.error.is_none(), |d| {
                d.child(
                    button(
                        "drive-save",
                        if saving { "保存中…" } else { "保存" },
                        t,
                        true,
                        dialog.focus == Some(Control::Save),
                    )
                    .when(!editable, |d| d.opacity(0.45).cursor_default())
                    .when(editable, |d| {
                        d.on_click(
                            cx.listener(|this, _, w, cx| this.probe_settings_drive(true, w, cx)),
                        )
                    }),
                )
            });
        let panel = div()
            .id("drive-settings")
            .debug_selector(|| "drive-settings".into())
            .role(Role::Dialog)
            .aria_label(format!("ドライブ設定 {}", dialog.root.display()))
            .flex()
            .flex_col()
            .overflow_hidden()
            .w(px(464.))
            .max_w_full()
            .max_h_full()
            .rounded(px(12.))
            .bg(t.c("surface.dialog"))
            .border_1()
            .border_color(t.c("border.dialog"))
            .shadow_lg()
            .when(live, |d| {
                d.track_focus(&self.settings_focus)
                    .on_key_down(cx.listener(Self::drive_settings_key))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .child(footer)
            .opacity(progress)
            .relative()
            .top(px(-motion::MODAL_OFFSET * (1. - progress)));
        div()
            .id("drive-settings-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(14.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(t.c("surface.backdrop"))
                    .opacity(progress),
            )
            .when(live, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| {
                        cx.stop_propagation();
                        this.close_settings(w, cx);
                    }),
                )
            })
            .child(panel)
            .when(!live, |d| d.child(motion::ghost_shield()))
            .into_any_element()
    }
}

fn heading(label: &'static str) -> gpui::Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn caption(label: &'static str, t: Theme) -> gpui::Div {
    div()
        .mt(px(5.))
        .text_size(px(12.))
        .text_color(t.c("text.muted"))
        .child(label)
}

fn button(
    id: &'static str,
    label: &'static str,
    t: Theme,
    primary: bool,
    focus: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(80.))
        .h(px(32.))
        .px(px(14.))
        .rounded(px(6.))
        .cursor_pointer()
        .border_1()
        .border_color(t.c(if primary {
            "button.primary.border"
        } else {
            "button.border"
        }))
        .bg(t.c(if primary {
            "button.primary.bg"
        } else {
            "button.bg"
        }))
        .text_color(t.c(if primary {
            "text.on-accent"
        } else {
            "button.fg"
        }))
        .hover(move |s| {
            s.bg(t.c(if primary {
                "button.primary.hover.bg"
            } else {
                "button.hover.bg"
            }))
        })
        .when(focus, |d| {
            d.border_color(t.c(if primary {
                "text.on-accent"
            } else {
                "focus.ring"
            }))
            .border_2()
            .shadow_sm()
        })
        .child(label)
}
