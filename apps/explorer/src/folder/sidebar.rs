use super::*;

#[cfg(test)]
mod tests;

// This payload never supplies an external file drag or matches a transfer receiver.
struct PinDrag(PathBuf);

struct PinPreview {
    label: String,
    theme: Theme,
    _cancel: gpui::Subscription,
}

impl Render for PinPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Keep the insertion line visible under the pointer.
        div().child(
            div()
                .ml(SIDEBAR_WIDTH)
                .p(px(6.))
                .max_w(SIDEBAR_WIDTH)
                .truncate()
                .rounded(px(6.))
                .bg(self.theme.c("surface.raised"))
                .text_color(self.theme.c("text.primary"))
                .child(self.label.clone()),
        )
    }
}

impl FolderView {
    fn reorder_pin(source: &Path, target: &Path, after: bool, cx: &mut Context<Self>) {
        if let Some(preferences) = cx
            .try_global::<crate::settings::SharedPreferences>()
            .cloned()
        {
            preferences.0.update(cx, |preferences, cx| {
                preferences.change(|s| s.reorder_pin(source, target, after), cx);
            });
        }
    }

    // Non-occluding, typed targets leave clicks and file drops on the row intact.
    fn pin_drop_half(target: PathBuf, after: bool, t: Theme, cx: &Context<Self>) -> gpui::Div {
        let middle = gpui::relative(0.5);
        let edge = px(-1.5); // Half the gap between rows.
        div()
            .absolute()
            .left_0()
            .right_0()
            .map(|d| {
                if after {
                    d.top(middle).bottom(edge)
                } else {
                    d.top(edge).bottom(middle)
                }
            })
            .drag_over::<PinDrag>(move |s, _, _, _| {
                let s = s.border_color(t.c("focus.ring"));
                if after {
                    s.border_b(px(3.))
                } else {
                    s.border_t(px(3.))
                }
            })
            .on_drop(cx.listener(move |_, drag: &PinDrag, _, cx| {
                Self::reorder_pin(&drag.0, &target, after, cx);
            }))
    }

    pub(super) fn render_sidebar(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut panel = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .w(SIDEBAR_WIDTH)
            .h_full()
            .flex_shrink_0()
            .p(px(6.))
            .bg(t.c("surface.chrome"))
            .border_1()
            .border_color(t.c("border.default"))
            .rounded(px(10.))
            .overflow_y_scroll();
        panel = panel.child(
            div()
                .id("home-place")
                .debug_selector(|| "sidebar-home".into())
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(6.))
                .mb(px(12.))
                .rounded(px(8.))
                .bg(t.c(if self.is_home() {
                    "nav.current.bg"
                } else {
                    "surface.chrome"
                }))
                .text_color(t.c(if self.is_home() {
                    "nav.current.fg"
                } else {
                    "text.secondary"
                }))
                .when(!self.is_home(), |d| d.hover(|s| s.bg(t.c("state.hover"))))
                .cursor_pointer()
                .child(svg().path("icons/home.svg").size(px(18.)).text_color(t.c(
                    if self.is_home() {
                        "nav.current.fg"
                    } else {
                        "icon.default"
                    },
                )))
                .child("ホーム")
                .map(|d| Self::place_menu_target(d, Location::Home, cx))
                .on_click(cx.listener(|this, _, w, cx| {
                    w.focus(&this.focus, cx);
                    this.navigate(Location::Home, w, cx);
                })),
        );
        let drive_places: Vec<Place> = self.drives.iter().map(|d| d.place.clone()).collect();
        for (title, places) in [
            ("ピン留め", &self.pinned),
            ("よく使う場所", &self.favorites),
            ("ストレージ", &drive_places),
        ] {
            if places.is_empty() {
                continue;
            }
            panel = panel.child(
                div()
                    .px(px(10.))
                    .pt(px(if title == "ストレージ" { 20. } else { 2. }))
                    .pb(px(8.))
                    .text_size(px(11.))
                    .text_color(t.c("text.muted"))
                    .child(title),
            );
            for (i, place) in places.iter().enumerate() {
                let path = place.path.clone();
                let unpin_path = path.clone();
                let active = self.path() == Some(path.as_path());
                let drive = title == "ストレージ";
                let section = if drive {
                    "drive"
                } else if title == "ピン留め" {
                    "pin"
                } else {
                    "fav"
                };
                let mounted_drive = drive.then(|| &self.drives[i]);
                let ejectable =
                    cfg!(target_os = "macos") && mounted_drive.is_some_and(|d| d.ejectable);
                let ejecting = ejectable && self.volumes.read(cx).is_ejecting(&path);
                let eject_path = path.clone();
                let eject_label = place.label.clone();
                let eject_volume_id = mounted_drive.and_then(|d| d.volume_id);
                let space = self.drive_space.get(&path);
                let title_text = if place.icon == platform::PlaceIcon::Home {
                    "ユーザーフォルダー".to_string()
                } else {
                    place.label.clone()
                };
                let mut label = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.))
                            .child(div().flex_1().min_w_0().truncate().child(title_text))
                            .when(ejectable, |d| {
                                d.child(
                                    div()
                                        .id(("eject-drive", i))
                                        .debug_selector(move || format!("eject-drive-{i}"))
                                        .size(px(20.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .when(ejecting, |d| d.opacity(0.4))
                                        .when(!ejecting, |d| {
                                            d.hover(|s| s.bg(t.c("state.hover"))).cursor_pointer()
                                        })
                                        .child(
                                            svg().path("icons/eject.svg").size(px(13.)).text_color(
                                                t.c(if active {
                                                    "nav.current.fg"
                                                } else {
                                                    "icon.default"
                                                }),
                                            ),
                                        )
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            cx.stop_propagation();
                                            w.focus(&this.focus, cx);
                                            this.eject_volume(
                                                eject_path.clone(),
                                                eject_label.clone(),
                                                eject_volume_id,
                                                cx,
                                            );
                                        })),
                                )
                            }),
                    );
                if drive {
                    if let Some(Some(space)) = space {
                        let used = if space.total == 0 {
                            0.
                        } else {
                            1.0 - space.available as f32 / space.total as f32
                        };
                        label = label
                            .child(
                                div()
                                    .h(px(5.))
                                    .w_full()
                                    .rounded(px(3.))
                                    .overflow_hidden()
                                    .bg(t.c(if active {
                                        "nav.current.meter-track"
                                    } else {
                                        "meter.track"
                                    }))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(used.clamp(0., 1.)))
                                            .rounded(px(3.))
                                            .bg(t.c(if active {
                                                "nav.current.meter-fill"
                                            } else if used > 0.9 {
                                                "meter.warn"
                                            } else {
                                                "meter.fill"
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c(if active {
                                        "nav.current.caption"
                                    } else {
                                        "text.muted"
                                    }))
                                    .child(format!(
                                        "空き {} / {}",
                                        format::size(space.available),
                                        format::size(space.total)
                                    )),
                            );
                    } else {
                        label = label.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text.muted"))
                                .child(if space.is_some() {
                                    "容量を取得できません"
                                } else {
                                    "容量を取得中…"
                                }),
                        );
                    }
                }
                panel = panel.child(
                    div()
                        .id((section, i))
                        .debug_selector(move || format!("sidebar-{section}-{i}"))
                        .group("sidebar-place")
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(if drive { 8. } else { 4. }))
                        .mb(px(if drive { 6. } else { 3. }))
                        .rounded(px(10.))
                        .text_color(if active {
                            t.c("nav.current.fg")
                        } else {
                            t.c("text.secondary")
                        })
                        .when(drive && !active, |d| {
                            d.bg(t.c("surface.field"))
                                .border_1()
                                .border_color(t.c("border.subtle"))
                        })
                        .when(active, |d| d.bg(t.c("nav.current.bg")))
                        .when(!active, |d| d.hover(|s| s.bg(t.c("state.hover"))))
                        .cursor_pointer()
                        .child(self.navigation_icon(
                            &path,
                            (title != "ピン留め").then_some(place.icon),
                            18.,
                            t.c(if active {
                                "nav.current.fg"
                            } else {
                                "accent.fg"
                            }),
                            window,
                            cx,
                        ))
                        .child(label)
                        .when(title == "ピン留め", |d| {
                            let label = place.label.clone();
                            d.on_drag(PinDrag(path.clone()), move |_, _, _, cx| {
                                cx.new(|cx| PinPreview {
                                    label: label.clone(),
                                    theme: t,
                                    _cancel: cx.intercept_keystrokes(|event, window, cx| {
                                        if event.keystroke.key == "escape"
                                            && cx.stop_active_drag(window)
                                        {
                                            cx.stop_propagation();
                                        }
                                    }),
                                })
                            })
                            .child(Self::pin_drop_half(path.clone(), false, t, cx))
                            .child(Self::pin_drop_half(path.clone(), true, t, cx))
                            .child(
                                icon_button_with_color(
                                    ("unpin", i),
                                    "icons/x.svg",
                                    true,
                                    t,
                                    t.c(if active {
                                        "nav.current.fg"
                                    } else {
                                        "icon.default"
                                    }),
                                    Some("ピン留めを外す（Ctrl+↑/↓ で並べ替え）"),
                                )
                                .size(px(24.))
                                .rounded(px(12.))
                                .track_focus(self.pin_remove_focus_handle(i))
                                .tab_index(0)
                                .debug_selector(move || format!("unpin-{i}"))
                                .border_1()
                                .border_color(t.c("focus.ring").opacity(0.))
                                // Opacity preserves hit testing for touch; tapping the row
                                // focuses this control so the next tap has a visible target.
                                .opacity(
                                    if self
                                        .pin_remove_focus
                                        .get(i)
                                        .is_some_and(|handle| handle.is_focused(window))
                                    {
                                        1.
                                    } else {
                                        0.
                                    },
                                )
                                .group_hover("sidebar-place", |s| s.opacity(1.))
                                .focus(|s| {
                                    s.opacity(1.).border_color(t.c(if active {
                                        "nav.current.fg"
                                    } else {
                                        "focus.ring"
                                    }))
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    cx.stop_propagation();
                                    w.focus(&this.focus, cx);
                                    this.toggle_pin_path(unpin_path.clone(), cx);
                                }))
                                // These keys have Explorer action bindings. Consume the
                                // actions too, before they reach the file list handlers.
                                .on_action(cx.listener(move |this, _: &OpenSelected, w, cx| {
                                    this.remove_sidebar_pin(i, w, cx);
                                }))
                                .on_action(cx.listener(move |this, _: &QuickPreview, w, cx| {
                                    this.remove_sidebar_pin(i, w, cx);
                                }))
                                .on_key_down(cx.listener(
                                    move |this, event: &gpui::KeyDownEvent, w, cx| {
                                        let modifiers = event.keystroke.modifiers;
                                        let key = event.keystroke.key.as_str();
                                        if modifiers.control
                                            && !modifiers.alt
                                            && !modifiers.platform
                                            && !modifiers.shift
                                            && matches!(key, "up" | "down")
                                        {
                                            cx.stop_propagation();
                                            let down = key == "down";
                                            let next =
                                                if down { i + 1 } else { i.saturating_sub(1) };
                                            if let (Some(source), Some(target)) =
                                                (this.pinned.get(i), this.pinned.get(next))
                                            {
                                                Self::reorder_pin(
                                                    &source.path,
                                                    &target.path,
                                                    down,
                                                    cx,
                                                );
                                                w.focus(this.pin_remove_focus_handle(next), cx);
                                            }
                                            return;
                                        }
                                        if modifiers.control || modifiers.alt || modifiers.platform
                                        {
                                            return;
                                        }
                                        match event.keystroke.key.as_str() {
                                            "enter" | "space" => {
                                                this.remove_sidebar_pin(i, w, cx);
                                            }
                                            "tab" => {
                                                let target = if modifiers.shift && i == 0 {
                                                    &this.display_settings.trigger_focus
                                                } else if modifiers.shift {
                                                    this.pin_remove_focus_handle(i - 1)
                                                } else if i + 1 < this.pinned.len() {
                                                    this.pin_remove_focus_handle(i + 1)
                                                } else {
                                                    &this.focus
                                                };
                                                w.focus(target, cx);
                                            }
                                            "escape" => w.focus(&this.focus, cx),
                                            _ => return,
                                        }
                                        cx.stop_propagation();
                                    },
                                )),
                            )
                        })
                        .map(|d| Self::file_drop_target(d, Some(path.clone()), t, cx))
                        .map(|d| Self::place_menu_target(d, Location::Folder(path.clone()), cx))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.navigate_to(path.clone(), w, cx);
                            if title == "ピン留め" {
                                w.focus(this.pin_remove_focus_handle(i), cx);
                            }
                        })),
                );
            }
        }
        panel.child(self.render_wsl(t, cx))
    }

    fn remove_sidebar_pin(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        if let Some(place) = self.pinned.get(index) {
            self.toggle_pin_path(place.path.clone(), cx);
        }
    }
}
