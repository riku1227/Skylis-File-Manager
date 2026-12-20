use super::*;
use crate::{motion, settings_data::Settings};
use gpui::{Animation, AnimationExt, Div, FontWeight, Role, SharedString, Toggled};

mod integration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettingsCategory {
    Appearance,
    Folders,
    Performance,
    Naming,
    Startup,
    WindowsIntegration,
    MacFinderIntegration,
    MacPermissions,
}

#[derive(Clone, Copy)]
enum Setting {
    Theme,
    Density,
    Downloads,
    Gallery,
    Sizes,
    LegacyIo,
    HighRefresh,
    SmoothScroll,
    PerformanceOverlay,
    RestoreTabs,
    TabSpacer,
}

pub(super) struct Page {
    category: SettingsCategory,
    title: &'static str,
    icon: &'static str,
    rows: &'static [(Option<&'static str>, Setting)],
}

// Keep each shortcut next to its row. Moving a row also moves keyboard navigation.
pub(super) const PAGES: &[Page] = {
    use Setting::*;
    use SettingsCategory::*;
    &[
        Page {
            category: Appearance,
            title: "外観と表示",
            icon: "icons/desktop.svg",
            rows: &[(Some("1"), Theme), (Some("2"), Density)],
        },
        Page {
            category: Folders,
            title: "一覧とファイル操作",
            icon: "icons/folder-outline.svg",
            rows: &[
                (Some("3"), Downloads),
                (Some("4"), Gallery),
                (Some("5"), Sizes),
                #[cfg(any(windows, target_os = "macos"))]
                (None, LegacyIo),
            ],
        },
        Page {
            category: Performance,
            title: "パフォーマンス",
            icon: "icons/activity.svg",
            rows: &[
                (Some("6"), HighRefresh),
                (Some("7"), SmoothScroll),
                (Some("8"), PerformanceOverlay),
            ],
        },
        Page {
            category: Naming,
            title: "新規作成",
            icon: "icons/edit.svg",
            rows: &[],
        },
        Page {
            category: Startup,
            title: "起動とタブ",
            icon: "icons/restore.svg",
            rows: &[(Some("9"), RestoreTabs), (None, TabSpacer)],
        },
        #[cfg(windows)]
        Page {
            category: WindowsIntegration,
            title: "Windows 連携",
            icon: "icons/link.svg",
            rows: &[],
        },
        #[cfg(target_os = "macos")]
        Page {
            category: MacPermissions,
            title: "macOS アクセス権限",
            icon: "icons/eye.svg",
            rows: &[],
        },
        #[cfg(target_os = "macos")]
        Page {
            category: MacFinderIntegration,
            title: "Finder 連携",
            icon: "icons/link.svg",
            rows: &[],
        },
    ]
};

impl SettingsCategory {
    pub(super) fn index(self) -> Option<usize> {
        PAGES.iter().position(|p| p.category == self)
    }
}

impl Setting {
    fn activate(self, s: &mut Settings) {
        match self {
            Self::Theme => s.theme = s.theme.next(),
            Self::Density => s.compact = !s.compact,
            Self::Downloads => s.group_downloads = !s.group_downloads,
            Self::Gallery => s.auto_gallery = !s.auto_gallery,
            Self::Sizes => s.automatic_sizes = !s.automatic_sizes,
            Self::LegacyIo => s.use_legacy_os_io = !s.use_legacy_os_io,
            Self::HighRefresh => s.high_refresh_rate = !s.high_refresh_rate,
            Self::SmoothScroll => s.smooth_scroll = !s.smooth_scroll,
            Self::PerformanceOverlay => s.performance_overlay = !s.performance_overlay,
            Self::RestoreTabs => s.restore_tabs = !s.restore_tabs,
            Self::TabSpacer => s.tab_bar_left_spacer = !s.tab_bar_left_spacer,
        }
    }
}

impl Explorer {
    pub(super) fn select_settings_category(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(page) = PAGES.get(index) else { return };
        self.settings_nav_scroll.scroll_to_item(index);
        self.settings_scroll.set_offset(gpui::point(px(0.), px(0.)));
        if self.settings_category != index {
            self.settings_category = index;
            self.settings_content_generation = self.settings_content_generation.wrapping_add(1);
            if page.category == SettingsCategory::MacFinderIntegration {
                self.preferences.update(cx, |p, cx| {
                    if p.macos_finder_extension_state
                        == crate::macos_finder_integration::ExtensionState::Unknown
                    {
                        p.refresh_macos_finder_extension(cx);
                    }
                });
            }
        }
        cx.notify();
    }

    fn settings_key(&mut self, event: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified()
            || (PAGES[self.settings_category].category == SettingsCategory::Naming
                && self.naming.editing(w, cx)
                && (key != "escape" || self.naming.pattern.read(cx).is_composing()))
        {
            return;
        }
        match key {
            "escape" => self.close_settings(w, cx),
            "up" | "down" => {
                let step = if key == "down" { 1 } else { PAGES.len() - 1 };
                self.select_settings_category((self.settings_category + step) % PAGES.len(), cx);
            }
            _ => {
                for (index, page) in PAGES.iter().enumerate() {
                    if let Some((row, &(_, setting))) = page
                        .rows
                        .iter()
                        .enumerate()
                        .find(|(_, (shortcut, _))| *shortcut == Some(key))
                    {
                        self.select_settings_category(index, cx);
                        // The title and any error message share a single scroll item.
                        self.settings_scroll.scroll_to_item(row + 1);
                        self.preferences
                            .update(cx, |p, cx| p.change(|s| setting.activate(s), cx));
                        cx.stop_propagation();
                        return;
                    }
                }
                return;
            }
        }
        cx.stop_propagation();
    }

    fn settings_navigation(
        &self,
        narrow: bool,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let mut nav = div()
            .id("settings-navigation")
            .debug_selector(|| "settings-navigation".into())
            .track_scroll(&self.settings_nav_scroll)
            .w(px(if narrow { 128. } else { 184. }))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p(px(8.))
            .bg(t.c("surface.chrome"))
            .border_r_1()
            .border_color(t.c("border.subtle"));
        for (index, page) in PAGES.iter().enumerate() {
            let active = self.settings_category == index;
            let color = t.c(if active {
                "accent.fg"
            } else {
                "text.secondary"
            });
            nav = nav.child(
                div()
                    .id(("settings-category", index))
                    .debug_selector(move || format!("settings-category-{index}"))
                    .role(Role::Tab)
                    .aria_label(page.title)
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(10.))
                    .mb(px(4.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(t.c("accent.soft"))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                    })
                    .when(!active, |d| d.hover(|s| s.bg(t.c("state.hover"))))
                    .child(
                        svg()
                            .path(page.icon)
                            .size(px(16.))
                            .flex_shrink_0()
                            .text_color(color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(active, |d| {
                                d.debug_selector(|| "active-settings-category".into())
                            })
                            .child(page.title),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.settings_focus, cx);
                        this.select_settings_category(index, cx);
                    })),
            );
        }
        nav
    }
    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        #[cfg(windows)]
        if let Some(dialog) = &mut self.drive_settings {
            dialog.pending = None;
        }
        if let Some(active) = self.tabs.get(self.active) {
            active.update(cx, |tab, cx| tab.activate_session(cx));
        }
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn render_settings(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (progress, live) = self
            .settings_presence
            .shown()
            .map_or((1., true), |shown| (shown.progress, shown.live));
        #[cfg(windows)]
        if let Some(dialog) = &self.drive_settings {
            return self.render_drive_settings(dialog, t, progress, live, cx);
        }
        let page = &PAGES[self.settings_category];
        let narrow = window.viewport_size().width < px(600.);
        let session_error = crate::session::error(cx);
        let p = self.preferences.read(cx);
        let mut heading = div().mb(px(16.)).child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(if page.category == SettingsCategory::Naming {
                    "新規作成時の名前"
                } else {
                    page.title
                }),
        );
        for error in [p.error.as_ref(), session_error.as_ref()]
            .into_iter()
            .flatten()
        {
            heading = heading.child(
                div()
                    .mt(px(10.))
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(t.c("danger.fg").opacity(0.12))
                    .text_color(t.c("danger.fg"))
                    .child(error.clone()),
            );
        }
        let help = if p.error.is_some() {
            "設定の保存に問題があります"
        } else if narrow {
            "自動保存"
        } else {
            "変更は全ウィンドウに反映され、自動保存されます"
        };
        let mut body = div()
            .id(("settings-body", self.settings_category))
            .track_scroll(&self.settings_scroll)
            .debug_selector(|| "settings-body".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(if narrow { 12. } else { 22. }))
            .py(px(18.))
            .child(heading);
        for &(key, setting) in page.rows {
            body = body.child(self.settings_row(setting, key, t, window, cx));
        }
        use SettingsCategory::*;
        body = match page.category {
            WindowsIntegration => self.windows_integration(body, t, cx),
            MacFinderIntegration => self.finder_integration(body, t, cx),
            MacPermissions => self.mac_permissions(body, t, cx),
            Naming => body.child(self.naming_body(t, cx)),
            Appearance | Folders | Performance | Startup => body,
        };
        let bar = || {
            div()
                .flex_shrink_0()
                .px(px(18.))
                .py(px(10.))
                .bg(t.c("surface.chrome"))
                .border_color(t.c("border.subtle"))
                .flex()
                .items_center()
                .gap(px(12.))
                .text_size(px(11.5))
        };
        let header = bar()
            .border_b_1()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("設定"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(t.c("text.muted"))
                    .child(help),
            )
            .child(
                icon_button("close-settings", "icons/x.svg", true, t)
                    .aria_label("設定を閉じる")
                    .on_click(cx.listener(|this, _, w, cx| this.close_settings(w, cx))),
            );
        let footer = bar()
            .border_t_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(t.c("text.muted"))
                    .child(if page.rows.is_empty() {
                        "↑↓ カテゴリ　 Esc 閉じる"
                    } else {
                        "↑↓ カテゴリ　 1〜9 切り替え　 Esc 閉じる"
                    }),
            )
            .child(
                button("settings-done", "完了", false, true, t)
                    .debug_selector(|| "settings-done".into())
                    .on_click(cx.listener(|this, _, w, cx| this.close_settings(w, cx))),
            );
        let content = div()
            .id("settings-panel-content")
            .role(Role::Dialog)
            .aria_label("設定")
            .when(live, |d| d.track_focus(&self.settings_focus))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("border.dialog"))
            .bg(t.c("surface.dialog"))
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(Self::settings_key))
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .child(self.settings_navigation(narrow, t, cx))
                    .child(body.with_animation(
                        ("settings-content", self.settings_content_generation),
                        Animation::new(motion::CATEGORY_REVEAL),
                        |d, p| d.opacity(motion::ease_out_cubic(p)),
                    )),
            )
            .child(footer)
            .opacity(progress)
            .relative()
            .top(px(-motion::MODAL_OFFSET * (1. - progress)));
        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .px(px(16.))
            .py(px(24.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(t.c("surface.backdrop"))
                    .opacity(progress),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    cx.stop_propagation();
                    this.close_settings(w, cx);
                }),
            )
            .child(
                div()
                    .id("settings-panel")
                    .debug_selector(|| "settings-panel".into())
                    .w(px(880.))
                    .h(px(620.))
                    .max_w_full()
                    .max_h_full()
                    .child(content),
            )
            .when(!live, |d| d.child(motion::ghost_shield()))
            .into_any_element()
    }

    fn settings_row(
        &self,
        setting: Setting,
        key: Option<&'static str>,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let s = &self.preferences.read(cx).value;
        let narrow = window.viewport_size().width < px(600.);
        let refresh;
        let (id, title, detail, enabled, state) = match setting {
            Setting::Theme => {
                return choices(
                    "settings-row-theme",
                    "テーマ",
                    key,
                    narrow,
                    t,
                    [
                        (ThemeMode::System, "settings-theme-system"),
                        (ThemeMode::Light, "settings-theme-light"),
                        (ThemeMode::Dark, "settings-theme-dark"),
                    ]
                    .map(|(mode, id)| {
                        choice(
                            id,
                            mode.label(),
                            s.theme == mode,
                            theme_preview(mode, window.appearance()),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.preferences
                                .update(cx, |p, cx| p.change(|s| s.theme = mode, cx));
                        }))
                    }),
                );
            }
            Setting::Density => {
                return choices(
                    "settings-row-density",
                    "一覧とギャラリーの表示密度",
                    key,
                    narrow,
                    t,
                    [
                        (false, "標準", "settings-density-standard"),
                        (true, "コンパクト", "settings-density-compact"),
                    ]
                    .map(|(compact, label, id)| {
                        choice(
                            id,
                            label,
                            s.compact == compact,
                            density_preview(compact, t),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.preferences
                                .update(cx, |p, cx| p.change(|s| s.compact = compact, cx));
                        }))
                    }),
                );
            }
            Setting::Downloads => (
                "settings-row-downloads",
                "ダウンロードを日付でグループ化",
                "ダウンロードフォルダーの項目を新しい順にまとめます",
                s.group_downloads,
                None,
            ),
            Setting::Gallery => (
                "settings-row-gallery",
                "画像フォルダーをギャラリー表示",
                "ファイルの80%以上が画像のときに自動で切り替えます",
                s.auto_gallery,
                None,
            ),
            Setting::Sizes => (
                "settings-row-sizes",
                "フォルダーサイズを自動計算",
                "オフのときは必要に応じて手動で計算できます。ネットワーク上では常に手動です",
                s.automatic_sizes,
                None,
            ),
            Setting::LegacyIo => (
                "settings-row-legacy-os-io",
                "OS 標準のファイル操作を使う",
                if cfg!(target_os = "macos") {
                    "コピーと移動を Finder に任せます。この場合、完全削除は使えません。ゴミ箱への移動は常に OS が処理します"
                } else {
                    "コピー、移動、完全削除を Windows に任せます。ゴミ箱への移動は常に OS が処理します"
                },
                s.use_legacy_os_io,
                Some(if s.use_legacy_os_io {
                    "OS 標準"
                } else {
                    "内蔵エンジン（既定）"
                }),
            ),
            Setting::HighRefresh => {
                refresh = refresh_description(self.display_interval, s.high_refresh_rate);
                (
                    "settings-row-high-refresh",
                    "高リフレッシュレート対応",
                    refresh.as_str(),
                    s.high_refresh_rate,
                    None,
                )
            }
            Setting::SmoothScroll => (
                "settings-row-smooth-scroll",
                "滑らかなスクロール",
                if crate::motion_preferences::reduce_motion_status(cx)
                    == crate::motion_preferences::ReduceMotionStatus::Unknown
                {
                    "一覧とギャラリーに適用します。OS の動作低減設定は取得できません"
                } else {
                    "一覧とギャラリーのホイール操作を滑らかにします"
                },
                s.smooth_scroll,
                (s.smooth_scroll && cx.reduce_motion()).then_some("OS 設定により停止中"),
            ),
            Setting::PerformanceOverlay => (
                "settings-row-performance",
                "FPS とメモリ使用量を表示",
                "FPS は表示自体の更新を除いた描画送信回数、メモリはアプリ全体の常駐量です",
                s.performance_overlay,
                None,
            ),
            Setting::RestoreTabs => (
                "settings-row-restore-tabs",
                "起動時に前回のタブを復元",
                "前回のウィンドウとタブを開きます。ウィンドウのサイズと位置は常に記憶します",
                s.restore_tabs,
                None,
            ),
            Setting::TabSpacer => (
                "settings-row-tab-bar-left-spacer",
                "タブの左に移動用の余白を表示",
                "タブバーの左端をドラッグしてウィンドウを移動できます",
                s.tab_bar_left_spacer,
                None,
            ),
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(Role::Switch)
            .aria_label(title)
            .aria_toggled(toggled(enabled))
            .when_some(key, |d, key| d.aria_keyshortcuts(key))
            .py(px(14.))
            .px(px(10.))
            .mb(px(6.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_1()
            .border_color(t.c("border.card"))
            .bg(t.c("surface.card"))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("state.hover")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(row_title(title, key, t))
                    .child(caption(detail.to_owned(), t))
                    .when_some(state, |d, status| {
                        d.child(caption(status, t).text_color(t.c("accent.fg")))
                    }),
            )
            .child(motion::switch(
                ("settings-switch", setting as usize),
                enabled,
                34.,
                t.c("surface.field"),
                t.c("button.primary.bg"),
                t.c("text.secondary"),
                t.c("text.on-accent"),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.preferences
                    .update(cx, |p, cx| p.change(|s| setting.activate(s), cx));
            }))
            .into_any_element()
    }
}

fn toggled(value: bool) -> Toggled {
    if value { Toggled::True } else { Toggled::False }
}

fn caption(text: impl Into<SharedString>, t: Theme) -> Div {
    div()
        .mt(px(5.))
        .text_size(px(12.))
        .text_color(t.c("text.secondary"))
        .child(text.into())
}

fn row_title(title: &'static str, key: Option<&'static str>, t: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.))
        .child(
            div()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .when_some(key, |d, key| {
            d.child(
                div()
                    .flex_shrink_0()
                    .min_w(px(19.))
                    .py(px(1.))
                    .text_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(t.c("border.default"))
                    .bg(t.c("surface.field"))
                    .text_size(px(11.))
                    .text_color(t.c("text.secondary"))
                    .child(key),
            )
        })
}

fn choices(
    id: &'static str,
    label: &'static str,
    key: Option<&'static str>,
    narrow: bool,
    t: Theme,
    options: impl IntoIterator<Item = gpui::Stateful<Div>>,
) -> gpui::AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .mb(px(22.))
        .role(Role::RadioGroup)
        .aria_label(label)
        .when_some(key, |d, key| d.aria_keyshortcuts(key))
        .child(row_title(label, key, t).mb(px(10.)))
        .child(
            div()
                .flex()
                .gap(px(8.))
                .w_full()
                .when(narrow, |d| d.flex_col())
                .children(options),
        )
        .into_any_element()
}

fn choice(
    id: &'static str,
    label: &'static str,
    selected: bool,
    preview: impl IntoElement,
    t: Theme,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::RadioButton)
        .aria_label(label)
        .aria_toggled(toggled(selected))
        .flex_1()
        .min_w_0()
        .p(px(6.))
        .rounded(px(8.))
        .border_2()
        .border_color(t.c(if selected {
            "accent.fg"
        } else {
            "border.subtle"
        }))
        .when(selected, |d| d.bg(t.c("accent.soft")))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("state.hover")))
        .child(preview)
        .child(
            div()
                .mt(px(8.))
                .mb(px(2.))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(12.))
                .child(label)
                .child(
                    div()
                        .size(px(12.))
                        .flex_shrink_0()
                        .rounded_full()
                        .border_2()
                        .border_color(t.c(if selected {
                            "accent.fg"
                        } else {
                            "border.default"
                        }))
                        .when(selected, |d| d.bg(t.c("accent.fg"))),
                ),
        )
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex_shrink_0()
        .px(px(14.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .text_size(px(12.))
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
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| {
                s.bg(t.c(if primary {
                    "button.primary.hover.bg"
                } else {
                    "button.hover.bg"
                }))
            })
        })
        .when(!enabled, |d| d.opacity(0.45))
        .child(label)
}

fn refresh_description(interval: Option<std::time::Duration>, enabled: bool) -> String {
    let display = interval
        .filter(|interval| !interval.is_zero())
        .map(|interval| format!("画面 約{:.0} Hz", 1.0 / interval.as_secs_f64()))
        .unwrap_or_else(|| "画面の更新頻度を取得できません".into());
    format!(
        "{display} / {}",
        if enabled {
            "OSの描画タイミングに追従"
        } else {
            "描画上限 60 fps"
        }
    )
}

// Bounded layout geometry only: no image work or filesystem access.
fn theme_preview(mode: ThemeMode, appearance: gpui::WindowAppearance) -> impl IntoElement {
    let palette = Theme::resolve(mode, appearance);
    div()
        .h(px(68.))
        .flex()
        .overflow_hidden()
        .rounded(px(4.))
        .border_1()
        .border_color(palette.c("border.subtle"))
        .child(div().w(px(22.)).h_full().bg(palette.c("surface.chrome")))
        .child(
            div()
                .flex_1()
                .h_full()
                .p(px(8.))
                .bg(palette.c("surface.dialog"))
                .child(
                    div()
                        .h(px(4.))
                        .w_full()
                        .mb(px(9.))
                        .bg(palette.c("accent.fg")),
                )
                .children(
                    (0..3).map(|_| div().h(px(3.)).mb(px(7.)).bg(palette.c("border.default"))),
                ),
        )
}
fn density_preview(compact: bool, t: Theme) -> impl IntoElement {
    div()
        .h(px(104.))
        .p(px(6.))
        .rounded(px(4.))
        .bg(t.c("surface.field"))
        .children(
            [
                ("書類", "icons/folder-outline.svg"),
                ("報告書.pdf", "icons/file.svg"),
                ("メモ.txt", "icons/file.svg"),
            ]
            .into_iter()
            .map(move |(label, icon)| {
                div()
                    .h(px(if compact { 23. } else { 30. }))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(t.c("border.subtle"))
                    .child(
                        svg()
                            .path(icon)
                            .size(px(13.))
                            .text_color(t.c("text.secondary")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text.secondary"))
                            .child(label),
                    )
            }),
        )
}
