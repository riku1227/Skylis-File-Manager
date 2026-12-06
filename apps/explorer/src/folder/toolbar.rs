use super::*;

impl FolderView {
    pub(super) fn render_toolbar(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let all = self.path().map(breadcrumbs).unwrap_or_default();
        let n = all.len();
        let crumbs: Vec<_> = all
            .into_iter()
            .enumerate()
            .filter(|(i, _)| n <= 5 || *i == 0 || *i >= n - 3)
            .collect();
        let mut address = div()
            .id("breadcrumbs")
            .debug_selector(|| "breadcrumbs".into())
            .flex()
            .items_center()
            .h(px(36.))
            .flex_1()
            .min_w_0()
            .px(px(if window.viewport_size().width < px(560.) {
                4.
            } else {
                10.
            }))
            .bg(t.c("surface.field"))
            .border_1()
            .border_color(t.c("border.subtle"))
            .rounded(px(18.))
            .overflow_x_scroll();
        address = address
            .cursor_text()
            .on_click(cx.listener(|this, _, w, cx| {
                if !this.editing_address {
                    this.edit_address(&EditAddress, w, cx);
                }
            }))
            .when(self.editing_address, |d| {
                d.on_mouse_down_out(cx.listener(|this, _, w, cx| {
                    this.cancel_address(cx);
                    if this.address.focus_handle(cx).is_focused(w) {
                        w.focus(&this.focus, cx);
                    }
                }))
            });
        if self.editing_address {
            address = address
                .border_color(t.c(if self.address_error.is_some() {
                    "danger.fg"
                } else {
                    "focus.ring"
                }))
                .child(self.address.clone());
        } else if let Location::Archive { archive, prefix } = self.history.current() {
            address = address.child(div().truncate().child(format!(
                "{}  ›  {}",
                archive.display(),
                if prefix.is_empty() {
                    "圧縮ファイル"
                } else {
                    prefix
                }
            )));
        } else if let Some(path) = self.path() {
            address =
                address.child(self.navigation_icon(path, None, 18., t.c("accent.fg"), window, cx));
        } else {
            address = address
                .child(
                    svg()
                        .path("icons/home.svg")
                        .size(px(18.))
                        .text_color(t.c("icon.default")),
                )
                .child(div().ml(px(10.)).child("ホーム"));
        }
        for (i, (label, path)) in crumbs.into_iter().filter(|_| !self.editing_address) {
            let last = i + 1 == n;
            let dragging = self.is_drag_source(&path, cx);
            if n > 5 && i == n - 3 {
                address = address.child(
                    div()
                        .id("breadcrumb-omission")
                        .debug_selector(|| "breadcrumb-omission".into())
                        .flex_shrink_0()
                        .px(px(6.))
                        .text_color(t.c("text.secondary"))
                        .child("…"),
                );
            }
            address = address
                .when(i > 0, |d| {
                    d.child(
                        svg()
                            .path("icons/chevron-right.svg")
                            .size(px(12.))
                            .mx(px(3.))
                            .text_color(t.c("text.disabled")),
                    )
                })
                .child(
                    div()
                        .id(("crumb", i))
                        .debug_selector(move || format!("breadcrumb-segment-{i}"))
                        .flex()
                        .items_center()
                        .h(px(26.))
                        .px(px(if window.viewport_size().width < px(560.) {
                            4.
                        } else {
                            10.
                        }))
                        .max_w(px(180.))
                        .flex_shrink_0()
                        .rounded(px(13.))
                        .when(last, |d| {
                            d.bg(t.c("surface.chip-selected"))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                        })
                        .when(dragging, |d| d.opacity(0.45))
                        .text_color(t.c("text.secondary"))
                        .hover(|s| s.bg(t.c("state.hover")))
                        .cursor_pointer()
                        .child(div().truncate().child(label))
                        .on_drag(self.folder_drag(path.clone(), cx), |drag, _, _, cx| {
                            drag.resolve(cx);
                            cx.new(|_| drag.clone())
                        })
                        .external_drag_payload(|drag: &FileDrag, _, cx| drag.external_payload(cx))
                        .map(|d| Self::file_drop_target(d, Some(path.clone()), t, cx))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            cx.stop_propagation();
                            if last {
                                this.edit_address(&EditAddress, w, cx);
                            } else {
                                this.navigate_to(path.clone(), w, cx);
                            }
                        })),
                );
        }
        div()
            .flex()
            .items_center()
            .gap(px(if window.viewport_size().width < px(560.) {
                3.
            } else {
                10.
            }))
            .h(px(44.))
            .flex_shrink_0()
            .px(px(if window.viewport_size().width < px(560.) {
                4.
            } else {
                10.
            }))
            .bg(t.c("surface.chrome"))
            .border_1()
            .border_color(t.c("border.default"))
            .rounded(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .bg(t.c("surface.field"))
                    .rounded(px(18.))
                    .px(px(3.))
                    .child(
                        icon_button(
                            "back",
                            "icons/arrow-left.svg",
                            self.history.can_go_back(),
                            t,
                        )
                        .size(px(if window.viewport_size().width < px(560.) {
                            24.
                        } else {
                            32.
                        }))
                        .on_click(cx.listener(|this, _, w, cx| this.go_back(&GoBack, w, cx))),
                    )
                    .child(
                        icon_button(
                            "forward",
                            "icons/arrow-right.svg",
                            self.history.can_go_forward(),
                            t,
                        )
                        .size(px(if window.viewport_size().width < px(560.) {
                            24.
                        } else {
                            32.
                        }))
                        .on_click(cx.listener(|this, _, w, cx| this.go_forward(&GoForward, w, cx))),
                    )
                    .child(
                        icon_button("up", "icons/arrow-up.svg", !self.is_home(), t)
                            .size(px(if window.viewport_size().width < px(560.) {
                                24.
                            } else {
                                32.
                            }))
                            .on_click(cx.listener(|this, _, w, cx| this.go_up(&GoUp, w, cx))),
                    )
                    .child(
                        icon_button("refresh", "icons/refresh.svg", true, t)
                            .size(px(if window.viewport_size().width < px(560.) {
                                24.
                            } else {
                                32.
                            }))
                            .on_click(cx.listener(|this, _, w, cx| this.refresh(&Refresh, w, cx))),
                    ),
            )
            .child(address)
            .child(self.render_name_search_field(t, window, cx))
            .child(crate::explorer::activity::render_trigger(
                &self.operations,
                &self.activity_trigger_focus,
                window,
                t,
                cx,
            ))
            .child(self.render_display_trigger(t, cx))
            .child(
                icon_button("settings", "icons/settings.svg", true, t)
                    .debug_selector(|| "settings".into())
                    .on_click(|_, w, cx| w.dispatch_action(Box::new(OpenSettings), cx)),
            )
    }
}
