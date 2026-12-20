use super::*;

impl FolderView {
    fn address_editor(
        &self,
        address: gpui::Stateful<gpui::Div>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let popup = std::rc::Rc::new(std::cell::Cell::new(None));
        let bounds = popup.clone();
        let field = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .on_children_prepainted(move |children, _, _| bounds.set(children.get(1).copied()))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, w, cx| {
                if popup.get().is_some_and(|b| b.contains(&event.position)) {
                    return;
                }
                this.cancel_address(cx);
                if this.address.focus_handle(cx).is_focused(w) {
                    w.focus(&this.focus, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_suggestion(true, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_suggestion(false, cx)))
            .on_action(cx.listener(|this, _: &ClearSearch, w, cx| this.escape_address(w, cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, w, cx| {
                if event.keystroke.key == "tab" && !event.keystroke.modifiers.modified() {
                    this.accept_suggestion(this.address_state.selected.unwrap_or(0), w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(address);
        if self.address_state.suggestions.is_empty() {
            return field;
        }
        let mut menu = div()
            .id("address-suggestions")
            .debug_selector(|| "address-suggestions".into())
            .absolute()
            .top(px(40.))
            .left_0()
            .w_full()
            .occlude()
            .p(px(4.))
            .bg(t.c("surface.raised"))
            .border_1()
            .border_color(t.c("border.dialog"))
            .rounded(px(8.))
            .shadow_lg()
            .text_size(px(13.));
        for (i, suggestion) in self.address_state.suggestions.iter().enumerate() {
            let selected = self.address_state.selected == Some(i);
            menu = menu.child(
                div()
                    .id(("address-suggestion", i))
                    .debug_selector(move || format!("address-suggestion-{i}"))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .h(px(30.))
                    .rounded(px(5.))
                    .when(selected, |d| {
                        d.bg(t.c("selection.bg")).text_color(t.c("selection.fg"))
                    })
                    .when(!selected, |d| d.hover(|s| s.bg(t.c("state.hover"))))
                    .cursor_pointer()
                    .child(
                        svg()
                            .path(if suggestion.directory {
                                "icons/folder.svg"
                            } else {
                                "icons/file.svg"
                            })
                            .size(px(16.))
                            .flex_shrink_0()
                            .text_color(t.c("accent.fg")),
                    )
                    .child(div().truncate().child(suggestion.name.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, w, cx| {
                            this.accept_suggestion(i, w, cx);
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        field.child(gpui::deferred(menu).with_priority(2))
    }

    pub(super) fn render_toolbar(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let width = window.viewport_size().width;
        let narrow = width < px(680.);
        let padding = px(if narrow { 4. } else { 10. });
        let nav = |id, icon, enabled| {
            icon_button(id, icon, enabled, t).size(px(if narrow { 24. } else { 32. }))
        };
        let action =
            |button: gpui::Stateful<gpui::Div>, label: &'static str, selector: &'static str| {
                button.role(gpui::Role::Button).aria_label(label).when(
                    width >= px(900.),
                    |button| {
                        button
                            .w(px(68.))
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(t.c("text.secondary"))
                            .child(div().debug_selector(move || selector.into()).child(label))
                    },
                )
            };
        let mut address = div()
            .id("breadcrumbs")
            .debug_selector(|| "breadcrumbs".into())
            .flex()
            .items_center()
            .h(px(36.))
            .flex_1()
            .min_w_0()
            .px(padding)
            .bg(t.c("surface.field"))
            .border_1()
            .border_color(t.c("border.subtle"))
            .rounded(px(18.))
            .overflow_x_scroll()
            .cursor_text()
            .on_click(cx.listener(|this, _, w, cx| {
                if !this.editing_address {
                    this.edit_address(&EditAddress, w, cx);
                }
            }));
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
        let crumbs = self
            .path()
            .filter(|_| !self.editing_address)
            .map(breadcrumbs)
            .unwrap_or_default();
        let n = crumbs.len();
        for (i, (label, path)) in crumbs.into_iter().enumerate() {
            if n > 5 && i != 0 && i < n - 3 {
                continue;
            }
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
                        .px(padding)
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
            .gap(px(if narrow { 3. } else { 10. }))
            .h(px(44.))
            .flex_shrink_0()
            .px(padding)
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
                        nav("back", "icons/arrow-left.svg", self.history.can_go_back())
                            .on_click(cx.listener(|this, _, w, cx| this.go_back(&GoBack, w, cx))),
                    )
                    .child(
                        nav(
                            "forward",
                            "icons/arrow-right.svg",
                            self.history.can_go_forward(),
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.go_forward(&GoForward, w, cx))),
                    )
                    .child(
                        nav("up", "icons/arrow-up.svg", !self.is_home())
                            .on_click(cx.listener(|this, _, w, cx| this.go_up(&GoUp, w, cx))),
                    )
                    .child(
                        nav("refresh", "icons/refresh.svg", true)
                            .on_click(cx.listener(|this, _, w, cx| this.refresh(&Refresh, w, cx))),
                    ),
            )
            .child(if self.editing_address {
                self.address_editor(address, t, cx).into_any_element()
            } else {
                address.into_any_element()
            })
            .child(self.render_name_search_field(t, window, cx))
            .child(crate::explorer::activity::render_trigger(
                &self.operations,
                &self.activity_trigger_focus,
                window,
                t,
                cx,
            ))
            .child(action(
                self.render_display_trigger(t, cx),
                "表示",
                "toolbar-view-label",
            ))
            .child(action(
                icon_button("settings", "icons/settings.svg", true, t)
                    .debug_selector(|| "settings".into())
                    .on_click(|_, w, cx| w.dispatch_action(Box::new(OpenSettings), cx)),
                "設定",
                "toolbar-settings-label",
            ))
    }
}
