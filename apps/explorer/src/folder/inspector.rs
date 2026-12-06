use super::*;

impl FolderView {
    pub(super) fn render_inspector(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut panel = div()
            .id("inspector")
            .w(px(268.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.c("surface.chrome"))
            .border_1()
            .border_color(t.c("border.default"))
            .rounded(px(10.))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px(px(18.))
                    .border_b_1()
                    .border_color(t.c("border.subtle"))
                    .text_size(px(12.))
                    .text_color(t.c("text.muted"))
                    .child("詳細")
                    .child(
                        icon_button("close-pane", "icons/x.svg", true, t)
                            .size(px(22.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_pane(false, cx);
                            })),
                    ),
            );
        let mut body = div()
            .id("inspector-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(16.));
        if let Some(e) = self.selected_entry() {
            body = body
                .child(
                    div()
                        .h(px(156.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t.c("surface.card"))
                        .border_1()
                        .border_color(t.c("border.card"))
                        .rounded(px(12.))
                        .overflow_hidden()
                        .child(self.inspector_picture(e, window, cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .child(e.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("badge.fg"))
                                .child(e.kind_label()),
                        ),
                );
            let metadata = vec![
                (
                    "サイズ",
                    e.size.map(format::size).unwrap_or_else(|| "—".into()),
                ),
                (
                    "更新日時",
                    e.modified
                        .map(format::modified)
                        .unwrap_or_else(|| "—".into()),
                ),
                (
                    if self.is_archive() {
                        "圧縮内"
                    } else {
                        "場所"
                    },
                    e.path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| {
                            if self.is_archive() {
                                "/".into()
                            } else {
                                String::new()
                            }
                        }),
                ),
            ];
            body = body
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .p(px(14.))
                        .bg(t.c("surface.card"))
                        .border_1()
                        .border_color(t.c("border.card"))
                        .rounded(px(12.))
                        .children(metadata.into_iter().map(|(k, v)| {
                            div()
                                .flex()
                                .gap(px(12.))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .w(px(50.))
                                        .flex_shrink_0()
                                        .text_color(t.c("text.muted"))
                                        .child(k),
                                )
                                .child(div().flex_1().min_w_0().truncate().child(v))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .id("open-inspector")
                                .h(px(32.))
                                .px(px(16.))
                                .flex()
                                .items_center()
                                .rounded(px(16.))
                                .bg(t.c("button.primary.bg"))
                                .text_color(t.c("text.on-accent"))
                                .cursor_pointer()
                                .child("開く")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    if let Some(ix) = this.selected {
                                        this.open_entry(ix, w, cx)
                                    }
                                })),
                        )
                        .when(!self.is_archive(), |d| {
                            d.child(
                                div()
                                    .id("copy-path")
                                    .h(px(32.))
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(16.))
                                    .bg(t.c("button.bg"))
                                    .border_1()
                                    .border_color(t.c("button.border"))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child("パスをコピー")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.is_archive() {
                                            return;
                                        }
                                        if let Some(e) = this.selected_entry() {
                                            this.copy_path_list(&[e.path.clone()], cx);
                                            this.notice = Some("パスをコピーしました".into());
                                            cx.notify()
                                        }
                                    })),
                            )
                        }),
                );
        } else {
            body = body.child(
                div()
                    .mt(px(52.))
                    .text_size(px(12.))
                    .text_color(t.c("text.muted"))
                    .child("項目を選択すると詳細を表示します"),
            );
        }
        use gpui::{Animation, AnimationExt};
        let elapsed = self
            .pane_revealed_at
            .map(|at| cx.background_executor().now().saturating_duration_since(at));
        panel = if let Some(elapsed) = elapsed.filter(|dt| *dt < crate::motion::PANE_REVEAL)
            && !cx.reduce_motion()
        {
            let start = elapsed.as_secs_f32() / crate::motion::PANE_REVEAL.as_secs_f32();
            panel.child(body.with_animation(
                ("pane-reveal", self.pane_generation),
                Animation::new(crate::motion::PANE_REVEAL),
                move |d, p| d.opacity(crate::motion::ease_out_cubic(p.max(start))),
            ))
        } else {
            panel.child(body)
        };
        panel
    }
}
