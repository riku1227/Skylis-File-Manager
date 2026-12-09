use super::*;
use crate::selectable_text::{SelectableText, SelectableTextEvent};
use gpui::FontWeight;

/// Owns the read-only selectable fields shown in the details panel plus the
/// pending copy-to / move-to folder prompt, so navigation can cancel both.
pub(super) struct InspectorState {
    pub(super) name_text: Entity<SelectableText>,
    pub(super) size_text: Entity<SelectableText>,
    pub(super) modified_text: Entity<SelectableText>,
    pub(super) location_text: Entity<SelectableText>,
    pub(super) _subscriptions: Vec<gpui::Subscription>,
    pub(super) _transfer_picker: Option<Task<()>>,
    pub(super) picker_generation: u64,
}

impl InspectorState {
    pub(super) fn new(cx: &mut Context<FolderView>) -> Self {
        let name_text = cx.new(SelectableText::new);
        let size_text = cx.new(SelectableText::new);
        let modified_text = cx.new(SelectableText::new);
        let location_text = cx.new(SelectableText::new);
        let mut subscriptions = Vec::new();
        for entity in [&name_text, &size_text, &modified_text, &location_text] {
            subscriptions.push(
                cx.subscribe(entity, |this, _, event: &SelectableTextEvent, cx| {
                    if *event == SelectableTextEvent::Copied {
                        this.notice = Some("コピーしました".into());
                        cx.notify();
                    }
                }),
            );
        }
        Self {
            name_text,
            size_text,
            modified_text,
            location_text,
            _subscriptions: subscriptions,
            _transfer_picker: None,
            picker_generation: 0,
        }
    }

    pub(super) fn any_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.name_text,
            &self.size_text,
            &self.modified_text,
            &self.location_text,
        ]
        .iter()
        .any(|entity| entity.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(super) fn clear_selections(&self, cx: &mut App) {
        for entity in [
            &self.name_text,
            &self.size_text,
            &self.modified_text,
            &self.location_text,
        ] {
            entity.update(cx, |text, cx| text.clear_selection(cx));
        }
    }

    pub(super) fn cancel_picker(&mut self) {
        self.picker_generation = self.picker_generation.wrapping_add(1);
        self._transfer_picker = None;
    }
}

impl FolderView {
    #[allow(clippy::too_many_arguments)]
    fn sync_inspector_text(
        &self,
        entity: &Entity<SelectableText>,
        text: &str,
        t: Theme,
        text_size: Pixels,
        line_height: Pixels,
        weight: FontWeight,
        color: gpui::Rgba,
        cx: &mut Context<Self>,
    ) {
        entity.update(cx, |field, cx| {
            field.set_style(t, text_size, line_height, weight, color, cx);
            field.set_text(text, cx);
        });
    }

    fn inspector_badge(&self, label: &str, t: Theme, muted: bool) -> impl IntoElement {
        div()
            .text_size(px(11.))
            .text_color(t.c(if muted { "text.muted" } else { "badge.fg" }))
            .bg(t.c("badge.bg"))
            .rounded(px(4.))
            .px(px(6.))
            .py(px(2.))
            .child(label.to_string())
    }

    fn inspector_section_label(&self, label: &str, t: Theme) -> impl IntoElement {
        div()
            .text_size(px(11.))
            .text_color(t.c("text.muted"))
            .font_weight(FontWeight::MEDIUM)
            .child(label.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn inspector_action_button(
        &self,
        id: &'static str,
        icon: &'static str,
        label: &'static str,
        tooltip: &'static str,
        t: Theme,
        danger: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_1()
            .min_w_0()
            .h(px(30.))
            .px(px(8.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(t.c("button.bg"))
            .border_1()
            .border_color(t.c("button.border"))
            .hover(|s| {
                s.bg(t.c("button.hover.bg"))
                    .border_color(t.c("button.hover.border"))
            })
            .text_size(px(12.))
            .text_color(t.c("text.primary"))
            .cursor_pointer()
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: tooltip.into(),
                    theme: t,
                })
                .into()
            })
            .child(
                svg()
                    .path(icon)
                    .size(px(13.))
                    .flex_shrink_0()
                    .text_color(t.c(if danger { "danger.fg" } else { "icon.default" })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(danger, |d| d.text_color(t.c("danger.fg")))
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, w, cx| {
                // Return focus first so file actions guarded by
                // `input_focused` are not silently dropped.
                w.focus(&this.focus, cx);
                on_click(this, w, cx);
            }))
    }

    #[allow(clippy::too_many_arguments)]
    fn inspector_copy_button(
        &self,
        id: &'static str,
        tooltip: &'static str,
        size: Pixels,
        t: Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .size(size)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .bg(t.c("button.bg"))
            .border_1()
            .border_color(t.c("button.border"))
            .hover(|s| {
                s.bg(t.c("button.hover.bg"))
                    .border_color(t.c("button.hover.border"))
            })
            .cursor_pointer()
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: tooltip.into(),
                    theme: t,
                })
                .into()
            })
            .child(
                svg()
                    .path("icons/copy.svg")
                    .size(px(13.))
                    .text_color(t.c("icon.default")),
            )
            .on_click(cx.listener(move |this, _, w, cx| {
                w.focus(&this.focus, cx);
                on_click(this, w, cx);
            }))
    }

    fn inspector_primary_button(
        &self,
        id: &'static str,
        label: &'static str,
        t: Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .bg(t.c("button.primary.bg"))
            .hover(|s| s.bg(t.c("button.primary.hover.bg")))
            .text_color(t.c("text.on-accent"))
            .text_size(px(13.))
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, w, cx| {
                w.focus(&this.focus, cx);
                on_click(this, w, cx);
            }))
    }

    fn inspector_shell(
        &self,
        title: String,
        t: Theme,
        cx: &mut Context<Self>,
        content: AnyElement,
    ) -> AnyElement {
        let body = div()
            .id("inspector-body")
            .debug_selector(|| "inspector-body".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(content);
        let mut panel = div()
            .id("inspector")
            .debug_selector(|| "inspector".into())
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
            .on_action(
                cx.listener(|this, _: &crate::selectable_text::ClearSelection, w, cx| {
                    w.focus(&this.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px(px(16.))
                    .border_b_1()
                    .border_color(t.c("border.subtle"))
                    .text_size(px(12.))
                    .text_color(t.c("text.muted"))
                    .child(title)
                    .child(
                        icon_button("close-pane", "icons/x.svg", true, t)
                            .size(px(22.))
                            .debug_selector(|| "close-pane".into())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_pane(false, cx);
                            })),
                    ),
            );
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
        panel.into_any_element()
    }

    fn inspector_location_text(&self, e: &Entry) -> String {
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
            })
    }

    fn render_inspector_single(
        &self,
        e: &Entry,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let archive = self.is_archive();
        let location = self.inspector_location_text(e);
        let folder_size = if e.is_dir_like() && !archive {
            self.inspector_folder_size(&e.path)
        } else {
            None
        };
        let size_display = if e.is_dir_like() && !archive {
            match &folder_size {
                Some((label, false)) => label.clone(),
                _ => "—".into(),
            }
        } else {
            e.size.map(format::size).unwrap_or_else(|| "—".into())
        };
        let location_display = if location.is_empty() {
            "—".to_string()
        } else {
            location.clone()
        };
        self.sync_inspector_text(
            &self.inspector.name_text,
            &e.name,
            t,
            px(14.),
            px(20.),
            FontWeight::SEMIBOLD,
            t.c("text.primary"),
            cx,
        );
        self.sync_inspector_text(
            &self.inspector.size_text,
            &size_display,
            t,
            px(12.),
            px(16.),
            FontWeight::NORMAL,
            t.c("text.primary"),
            cx,
        );
        self.sync_inspector_text(
            &self.inspector.modified_text,
            &e.modified
                .map(format::modified)
                .unwrap_or_else(|| "—".into()),
            t,
            px(12.),
            px(16.),
            FontWeight::NORMAL,
            t.c("text.primary"),
            cx,
        );
        self.sync_inspector_text(
            &self.inspector.location_text,
            &location_display,
            t,
            px(11.5),
            px(16.),
            FontWeight::NORMAL,
            t.c("text.secondary"),
            cx,
        );

        let name_copy = e.name.clone();
        let location_copy = location.clone();
        let entry_path = e.path.clone();
        let mut content = div().flex().flex_col().gap(px(14.)).child(
            div()
                .h(px(144.))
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
        );

        // Identity block.
        let identity = if let Some(editor) = self.render_inspector_name_editor(&e.path, t, cx) {
            div().flex().flex_col().gap(px(6.)).child(editor)
        } else {
            div().flex().flex_col().gap(px(6.)).child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("inspector-name-text")
                            .debug_selector(|| "inspector-name-text".into())
                            .flex_1()
                            .min_w_0()
                            .child(self.inspector.name_text.clone()),
                    )
                    .child(self.inspector_copy_button(
                        "inspector-copy-name",
                        "ファイル名をコピー",
                        px(24.),
                        t,
                        cx,
                        move |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(name_copy.clone()));
                            this.notice = Some("ファイル名をコピーしました".into());
                            cx.notify();
                        },
                    )),
            )
        };
        let mut badge_row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(self.inspector_badge(&e.kind_label(), t, false));
        if archive {
            badge_row = badge_row.child(self.inspector_badge("書庫内 · 読み取り専用", t, true));
        } else if e.hidden {
            badge_row = badge_row.child(self.inspector_badge("隠し項目", t, true));
        }
        content = content.child(identity.child(badge_row));

        // Primary row.
        if archive {
            let primary_row = if e.is_dir_like() {
                div()
                    .flex()
                    .gap(px(6.))
                    .child(self.inspector_primary_button(
                        "open-inspector",
                        "開く",
                        t,
                        cx,
                        move |this, w, cx| {
                            if let Some(ix) = this.selected {
                                this.open_entry(ix, w, cx);
                            }
                        },
                    ))
                    .child(self.inspector_action_button(
                        "inspector-extract-selected",
                        "icons/folder-copy.svg",
                        "選択を解凍…",
                        "選択した項目を解凍します",
                        t,
                        false,
                        cx,
                        move |this, w, cx| this.begin_extract(true, w, cx),
                    ))
            } else {
                div()
                    .flex()
                    .gap(px(6.))
                    .child(self.inspector_primary_button(
                        "inspector-extract-selected",
                        "選択を解凍…",
                        t,
                        cx,
                        move |this, w, cx| this.begin_extract(true, w, cx),
                    ))
                    .child(self.inspector_action_button(
                        "inspector-extract-all",
                        "icons/folder-move.svg",
                        "すべて解凍…",
                        "圧縮ファイル全体を解凍します",
                        t,
                        false,
                        cx,
                        move |this, w, cx| this.begin_extract(false, w, cx),
                    ))
            };
            content = content.child(primary_row);
            let mut archive_ops = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(self.inspector_section_label("ファイル操作", t));
            if e.is_dir_like() {
                archive_ops = archive_ops.child(div().flex().gap(px(6.)).child(
                    self.inspector_action_button(
                        "inspector-extract-all",
                        "icons/folder-move.svg",
                        "すべて解凍…",
                        "圧縮ファイル全体を解凍します",
                        t,
                        false,
                        cx,
                        move |this, w, cx| this.begin_extract(false, w, cx),
                    ),
                ));
            }
            archive_ops =
                archive_ops.child(div().flex().gap(px(6.)).child(self.inspector_action_button(
                    "inspector-open-external",
                    "icons/eye.svg",
                    "既定のアプリで開く",
                    "圧縮ファイルを既定のアプリで開きます",
                    t,
                    false,
                    cx,
                    move |this, _, cx| this.open_archive_external(cx),
                )));
            content = content.child(archive_ops);
        } else {
            let primary_row = if e.is_dir_like() {
                let path = entry_path.clone();
                div()
                    .flex()
                    .gap(px(6.))
                    .child(self.inspector_primary_button(
                        "open-inspector",
                        "開く",
                        t,
                        cx,
                        move |this, w, cx| {
                            if let Some(ix) = this.selected {
                                this.open_entry(ix, w, cx);
                            }
                        },
                    ))
                    .child(
                        div()
                            .id("inspector-new-tab")
                            .debug_selector(|| "inspector-new-tab".into())
                            .h(px(32.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .rounded(px(8.))
                            .bg(t.c("button.bg"))
                            .border_1()
                            .border_color(t.c("button.border"))
                            .hover(|s| {
                                s.bg(t.c("button.hover.bg"))
                                    .border_color(t.c("button.hover.border"))
                            })
                            .text_size(px(12.))
                            .text_color(t.c("text.primary"))
                            .cursor_pointer()
                            .tooltip(move |_, cx| {
                                cx.new(|_| Tip {
                                    text: "新しいタブで開く".into(),
                                    theme: t,
                                })
                                .into()
                            })
                            .child(
                                svg()
                                    .path("icons/plus.svg")
                                    .size(px(13.))
                                    .flex_shrink_0()
                                    .text_color(t.c("icon.default")),
                            )
                            .child("新タブ")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                w.focus(&this.focus, cx);
                                cx.emit(FolderEvent::OpenInTab(Location::Folder(path.clone())));
                            })),
                    )
            } else {
                div()
                    .flex()
                    .gap(px(6.))
                    .child(self.inspector_primary_button(
                        "open-inspector",
                        "開く",
                        t,
                        cx,
                        move |this, w, cx| {
                            if let Some(ix) = this.selected {
                                this.open_entry(ix, w, cx);
                            }
                        },
                    ))
                    .child(
                        div()
                            .id("inspector-preview")
                            .debug_selector(|| "inspector-preview".into())
                            .h(px(32.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .rounded(px(8.))
                            .bg(t.c("button.bg"))
                            .border_1()
                            .border_color(t.c("button.border"))
                            .hover(|s| {
                                s.bg(t.c("button.hover.bg"))
                                    .border_color(t.c("button.hover.border"))
                            })
                            .text_size(px(12.))
                            .text_color(t.c("text.primary"))
                            .cursor_pointer()
                            .tooltip(move |_, cx| {
                                cx.new(|_| Tip {
                                    text: "クイックプレビュー（Space）".into(),
                                    theme: t,
                                })
                                .into()
                            })
                            .child(
                                svg()
                                    .path("icons/eye.svg")
                                    .size(px(13.))
                                    .flex_shrink_0()
                                    .text_color(t.c("icon.default")),
                            )
                            .child("プレビュー")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                w.focus(&this.focus, cx);
                                this.toggle_preview(&QuickPreview, w, cx);
                            })),
                    )
            };
            content = content.child(primary_row);

            let rename_path = entry_path.clone();
            let copy_path = entry_path.clone();
            let mut operations = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(self.inspector_section_label("ファイル操作", t))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(self.inspector_action_button(
                            "inspector-rename",
                            "icons/edit.svg",
                            "名前の変更",
                            "名前を変更（F2）",
                            t,
                            false,
                            cx,
                            move |this, w, cx| {
                                this.begin_inspector_rename(rename_path.clone(), w, cx)
                            },
                        ))
                        .child(self.inspector_action_button(
                            "inspector-copy",
                            "icons/copy.svg",
                            "コピー",
                            "ファイルをクリップボードにコピー",
                            t,
                            false,
                            cx,
                            move |this, w, cx| this.copy_files(&CopyFiles, w, cx),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(self.inspector_action_button(
                            "inspector-copy-to",
                            "icons/folder-copy.svg",
                            "コピー先…",
                            "保存先フォルダーを選んでコピー",
                            t,
                            false,
                            cx,
                            move |this, w, cx| {
                                this.prompt_transfer_destination(
                                    crate::file_operations::TransferKind::Copy,
                                    w,
                                    cx,
                                )
                            },
                        ))
                        .child(self.inspector_action_button(
                            "inspector-move-to",
                            "icons/folder-move.svg",
                            "移動…",
                            "移動先フォルダーを選んで移動",
                            t,
                            false,
                            cx,
                            move |this, w, cx| {
                                this.prompt_transfer_destination(
                                    crate::file_operations::TransferKind::Move,
                                    w,
                                    cx,
                                )
                            },
                        )),
                );
            let mut last_row = div().flex().gap(px(6.)).child(self.inspector_action_button(
                "copy-path",
                "icons/link.svg",
                "パスをコピー",
                "フルパスをコピー（Ctrl+Shift+C）",
                t,
                false,
                cx,
                move |this, _, cx| {
                    this.copy_path_list(std::slice::from_ref(&copy_path), cx);
                    this.notice = Some("パスをコピーしました".into());
                    cx.notify();
                },
            ));
            if crate::file_operations::supports_delete(crate::file_operations::DeleteKind::Recycle)
            {
                last_row = last_row.child(self.inspector_action_button(
                    "inspector-delete",
                    "icons/trash.svg",
                    "削除",
                    "ごみ箱へ移動（Delete）",
                    t,
                    true,
                    cx,
                    move |this, w, cx| this.delete_selected(&DeleteFiles, w, cx),
                ));
            }
            operations = operations.child(last_row);
            content = content.child(operations);
        }

        // Metadata card.
        let size_value: AnyElement = if e.is_dir_like() && !archive {
            match folder_size {
                None => {
                    let path = e.path.clone();
                    div()
                        .id("inspector-size-calculate")
                        .debug_selector(|| "inspector-size-calculate".into())
                        .text_size(px(12.))
                        .text_color(t.c("accent.fg"))
                        .cursor_pointer()
                        .child("サイズ計算")
                        .on_click(cx.listener(move |this, _, w, cx| {
                            w.focus(&this.focus, cx);
                            this.request_size(path.clone(), cx);
                        }))
                        .into_any_element()
                }
                Some((label, true)) => {
                    let path = e.path.clone();
                    div()
                        .id("inspector-size-calculate")
                        .debug_selector(|| "inspector-size-calculate".into())
                        .text_size(px(12.))
                        .text_color(t.c("accent.fg"))
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            w.focus(&this.focus, cx);
                            this.request_size(path.clone(), cx);
                        }))
                        .into_any_element()
                }
                Some((_, false)) => div()
                    .debug_selector(|| "inspector-size-text".into())
                    .child(self.inspector.size_text.clone())
                    .into_any_element(),
            }
        } else {
            div()
                .debug_selector(|| "inspector-size-text".into())
                .child(self.inspector.size_text.clone())
                .into_any_element()
        };
        let location_label = if archive { "圧縮内" } else { "場所" };
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(self.inspector_section_label("情報", t))
                .child(
                    div()
                        .bg(t.c("surface.card"))
                        .border_1()
                        .border_color(t.c("border.card"))
                        .rounded(px(12.))
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .gap(px(10.))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .w(px(54.))
                                        .flex_shrink_0()
                                        .text_color(t.c("text.muted"))
                                        .child("サイズ"),
                                )
                                .child(div().flex_1().min_w_0().child(size_value)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(10.))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .w(px(54.))
                                        .flex_shrink_0()
                                        .text_color(t.c("text.muted"))
                                        .child("更新日時"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .debug_selector(|| "inspector-modified-text".into())
                                        .child(self.inspector.modified_text.clone()),
                                ),
                        )
                        .child(div().h(px(1.)).bg(t.c("border.subtle")))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text.muted"))
                                                .child(location_label),
                                        )
                                        .when(!location_copy.is_empty(), |d| {
                                            d.child(self.inspector_copy_button(
                                                "inspector-copy-location",
                                                "場所のパスをコピー",
                                                px(22.),
                                                t,
                                                cx,
                                                move |this, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            location_copy.clone(),
                                                        ),
                                                    );
                                                    this.notice =
                                                        Some("場所をコピーしました".into());
                                                    cx.notify();
                                                },
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "inspector-location-text".into())
                                        .child(self.inspector.location_text.clone()),
                                ),
                        ),
                ),
        );
        content.into_any_element()
    }

    fn visible_selection_summary(&self) -> (usize, usize, u64, bool) {
        let mut files = 0usize;
        let mut folders = 0usize;
        let mut total: u64 = 0;
        let mut any_size = false;
        for &ix in self.visible.iter() {
            let entry = &self.entries[ix];
            if !self.multi_selection.contains(&entry.path) {
                continue;
            }
            if entry.is_dir_like() {
                folders += 1;
            } else {
                files += 1;
            }
            if let Some(size) = entry.size {
                total += size;
                any_size = true;
            }
        }
        (files, folders, total, any_size)
    }

    fn render_inspector_multi(
        &self,
        files: usize,
        folders: usize,
        total: u64,
        any_size: bool,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let archive = self.is_archive();
        let count = files + folders;
        let breakdown = match (files, folders) {
            (f, 0) => format!("ファイル {f}"),
            (0, d) => format!("フォルダー {d}"),
            (f, d) => format!("ファイル {f} · フォルダー {d}"),
        };
        let mut summary = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .child(format!("{count} 個の項目を選択中")),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text.secondary"))
                    .child(breakdown),
            );
        if any_size {
            let total_label = if folders > 0 {
                format!("ファイル合計 {}（フォルダー除く）", format::size(total))
            } else {
                format!("ファイル合計 {}", format::size(total))
            };
            summary = summary.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text.muted"))
                    .child(total_label),
            );
        }
        let mut content = div().flex().flex_col().gap(px(14.)).child(
            div()
                .bg(t.c("surface.card"))
                .border_1()
                .border_color(t.c("border.card"))
                .rounded(px(12.))
                .p(px(14.))
                .child(summary),
        );

        if archive {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(self.inspector_section_label("ファイル操作", t))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(self.inspector_primary_button(
                                "inspector-extract-selected",
                                "選択を解凍…",
                                t,
                                cx,
                                move |this, w, cx| this.begin_extract(true, w, cx),
                            ))
                            .child(self.inspector_action_button(
                                "inspector-extract-all",
                                "icons/folder-move.svg",
                                "すべて解凍…",
                                "圧縮ファイル全体を解凍します",
                                t,
                                false,
                                cx,
                                move |this, w, cx| this.begin_extract(false, w, cx),
                            )),
                    )
                    .child(div().flex().gap(px(6.)).child(self.inspector_action_button(
                        "inspector-open-external",
                        "icons/eye.svg",
                        "既定のアプリで開く",
                        "圧縮ファイルを既定のアプリで開きます",
                        t,
                        false,
                        cx,
                        move |this, _, cx| this.open_archive_external(cx),
                    ))),
            );
        } else {
            let mut operations = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(self.inspector_section_label("ファイル操作", t))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(self.inspector_action_button(
                            "inspector-copy",
                            "icons/copy.svg",
                            "コピー",
                            "ファイルをクリップボードにコピー",
                            t,
                            false,
                            cx,
                            move |this, w, cx| this.copy_files(&CopyFiles, w, cx),
                        ))
                        .child(self.inspector_action_button(
                            "inspector-copy-to",
                            "icons/folder-copy.svg",
                            "コピー先…",
                            "保存先フォルダーを選んでコピー",
                            t,
                            false,
                            cx,
                            move |this, w, cx| {
                                this.prompt_transfer_destination(
                                    crate::file_operations::TransferKind::Copy,
                                    w,
                                    cx,
                                )
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(self.inspector_action_button(
                            "inspector-move-to",
                            "icons/folder-move.svg",
                            "移動…",
                            "移動先フォルダーを選んで移動",
                            t,
                            false,
                            cx,
                            move |this, w, cx| {
                                this.prompt_transfer_destination(
                                    crate::file_operations::TransferKind::Move,
                                    w,
                                    cx,
                                )
                            },
                        ))
                        .child(self.inspector_action_button(
                            "copy-path",
                            "icons/link.svg",
                            "パスをコピー",
                            "フルパスをコピー（Ctrl+Shift+C）",
                            t,
                            false,
                            cx,
                            move |this, _, cx| {
                                let paths = this.selected_paths();
                                if !paths.is_empty() {
                                    this.copy_path_list(&paths, cx);
                                    this.notice = Some("パスをコピーしました".into());
                                    cx.notify();
                                }
                            },
                        )),
                );
            let mut last_row = div().flex().gap(px(6.)).child(self.inspector_action_button(
                "inspector-compress-zip",
                "icons/folder-copy.svg",
                "ZIP圧縮…",
                "選択した項目をZIPに圧縮します",
                t,
                false,
                cx,
                move |this, w, cx| {
                    this.begin_compress(explorer_core::archive::ArchiveFormat::Zip, w, cx)
                },
            ));
            if crate::file_operations::supports_delete(crate::file_operations::DeleteKind::Recycle)
            {
                last_row = last_row.child(self.inspector_action_button(
                    "inspector-delete",
                    "icons/trash.svg",
                    "削除",
                    "ごみ箱へ移動（Delete）",
                    t,
                    true,
                    cx,
                    move |this, w, cx| this.delete_selected(&DeleteFiles, w, cx),
                ));
            }
            operations = operations.child(last_row);
            content = content.child(operations);
        }
        content.into_any_element()
    }

    pub(super) fn render_descendant_inspector_shell(
        &self,
        t: Theme,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(hit) = self.descendant().cloned() else {
            return div().into_any_element();
        };
        self.sync_inspector_text(
            &self.inspector.name_text,
            &hit.name,
            t,
            px(14.),
            px(20.),
            FontWeight::SEMIBOLD,
            t.c("text.primary"),
            cx,
        );
        let location = hit.path.display().to_string();
        self.sync_inspector_text(
            &self.inspector.location_text,
            &location,
            t,
            px(11.5),
            px(16.),
            FontWeight::NORMAL,
            t.c("text.secondary"),
            cx,
        );
        let name_copy = hit.name.clone();
        let location_copy = location.clone();
        let hit_path = hit.path.clone();
        let is_dir = hit.kind == EntryKind::Dir;
        let mut content =
            div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id("inspector-name-text")
                                        .debug_selector(|| "inspector-name-text".into())
                                        .flex_1()
                                        .min_w_0()
                                        .child(self.inspector.name_text.clone()),
                                )
                                .child(self.inspector_copy_button(
                                    "inspector-copy-name",
                                    "ファイル名をコピー",
                                    px(24.),
                                    t,
                                    cx,
                                    move |this, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            name_copy.clone(),
                                        ));
                                        this.notice = Some("ファイル名をコピーしました".into());
                                        cx.notify();
                                    },
                                )),
                        )
                        .child(div().flex().items_center().gap(px(6.)).child(
                            self.inspector_badge("配下の検索結果 · スナップショット", t, false),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(self.inspector_primary_button(
                            "hit-open",
                            "開く",
                            t,
                            cx,
                            move |this, w, cx| this.open_descendant(w, cx),
                        ))
                        .child(self.inspector_action_button(
                            "hit-parent",
                            "icons/folder.svg",
                            "親で表示",
                            "親フォルダーで表示します",
                            t,
                            false,
                            cx,
                            move |this, w, cx| this.reveal_descendant(w, cx),
                        )),
                );
        let mut secondary = div().flex().gap(px(6.));
        if is_dir {
            let path = hit_path.clone();
            secondary = secondary.child(self.inspector_action_button(
                "hit-tab",
                "icons/plus.svg",
                "新タブ",
                "新しいタブで開く",
                t,
                false,
                cx,
                move |this, w, cx| {
                    w.focus(&this.focus, cx);
                    cx.emit(FolderEvent::OpenInTab(Location::Folder(path.clone())));
                },
            ));
        }
        secondary = secondary.child(self.inspector_action_button(
            "hit-copy-path",
            "icons/link.svg",
            "パスをコピー",
            "フルパスをコピー（Ctrl+Shift+C）",
            t,
            false,
            cx,
            move |this, _, cx| {
                this.copy_path_list(std::slice::from_ref(&hit_path), cx);
                this.notice = Some("パスをコピーしました".into());
                cx.notify();
            },
        ));
        content = content.child(secondary).child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(self.inspector_section_label("情報", t))
                .child(
                    div()
                        .bg(t.c("surface.card"))
                        .border_1()
                        .border_color(t.c("border.card"))
                        .rounded(px(12.))
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text.muted"))
                                        .child("場所"),
                                )
                                .child(self.inspector_copy_button(
                                    "inspector-copy-location",
                                    "場所のパスをコピー",
                                    px(22.),
                                    t,
                                    cx,
                                    move |this, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            location_copy.clone(),
                                        ));
                                        this.notice = Some("場所をコピーしました".into());
                                        cx.notify();
                                    },
                                )),
                        )
                        .child(
                            div()
                                .debug_selector(|| "inspector-location-text".into())
                                .child(self.inspector.location_text.clone()),
                        ),
                ),
        );
        self.inspector_shell("詳細".into(), t, cx, content.into_any_element())
    }

    pub(super) fn render_inspector(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.multi_selection.len() > 1 {
            let (files, folders, total, any_size) = self.visible_selection_summary();
            let visible_count = files + folders;
            if visible_count > 1 {
                let title = format!("詳細 · {visible_count} 件選択");
                let content = self.render_inspector_multi(files, folders, total, any_size, t, cx);
                return self.inspector_shell(title, t, cx, content);
            }
        }
        if let Some(e) = self.selected_entry() {
            let content = self.render_inspector_single(e, t, window, cx);
            return self.inspector_shell("詳細".into(), t, cx, content);
        }
        let content = div()
            .mt(px(52.))
            .text_size(px(12.))
            .text_color(t.c("text.muted"))
            .child("項目を選択すると詳細を表示します")
            .into_any_element();
        self.inspector_shell("詳細".into(), t, cx, content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inspector_window(
        cx: &mut gpui::TestAppContext,
        archive: bool,
    ) -> gpui::WindowHandle<FolderView> {
        cx.update(|cx| {
            crate::motion_preferences::init(cx);
            crate::selectable_text::bind_keys(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("delete", DeleteFiles, Some("Explorer")),
                gpui::KeyBinding::new("escape", ClearSearch, Some("Explorer")),
                gpui::KeyBinding::new("ctrl-c", CopyFiles, Some("Explorer")),
                gpui::KeyBinding::new("f2", RenameSelected, Some("Explorer")),
            ]);
        });
        cx.background_executor.allow_parking();
        let window = cx.add_window(|window, cx| {
            let icons = cx.new(ShellIcons::new);
            FolderView::new(Location::Home, ThemeMode::Light, icons, window, cx)
        });
        window
            .update(cx, |view, window, cx| {
                window.activate_window();
                let directory = std::env::temp_dir().join("skylis-inspector-fixture");
                if archive {
                    view.history = History::new(Location::Archive {
                        archive: PathBuf::from("/tmp/sample.zip"),
                        prefix: String::new(),
                    });
                    view.entries = vec![Entry::virtual_entry(
                        "member.txt".into(),
                        PathBuf::from("member.txt"),
                        EntryKind::File,
                        Some(12),
                        None,
                    )];
                } else {
                    view.history = History::new(Location::Folder(directory.clone()));
                    view.entries = vec![
                        Entry::virtual_entry(
                            "report_2026.pdf".into(),
                            directory.join("report_2026.pdf"),
                            EntryKind::File,
                            Some(2048),
                            None,
                        ),
                        Entry::virtual_entry(
                            "設計書_v2.md".into(),
                            directory.join("設計書_v2.md"),
                            EntryKind::File,
                            Some(100),
                            None,
                        ),
                        Entry::virtual_entry(
                            "docs".into(),
                            directory.join("docs"),
                            EntryKind::Dir,
                            None,
                            None,
                        ),
                    ];
                }
                view._wsl_task = None;
                view.grouped = false;
                view.pane = true;
                view.rebuild_visible(None);
                view.select(0, cx);
                cx.notify();
            })
            .unwrap();
        window
    }

    fn draw(window: &mut gpui::VisualTestContext) {
        window.update(|w, cx| w.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn single_selection_renders_selectable_fields_and_all_actions(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        for selector in [
            "inspector-name-text",
            "inspector-copy-name",
            "open-inspector",
            "inspector-preview",
            "inspector-rename",
            "inspector-copy",
            "inspector-copy-to",
            "inspector-move-to",
            "copy-path",
            "inspector-size-text",
            "inspector-modified-text",
            "inspector-location-text",
            "inspector-copy-location",
        ] {
            assert!(
                visual.debug_bounds(selector).is_some(),
                "missing {selector}"
            );
        }
        if crate::file_operations::supports_delete(crate::file_operations::DeleteKind::Recycle) {
            assert!(visual.debug_bounds("inspector-delete").is_some());
        }
        // The file (not directory) secondary action is Preview, not New Tab.
        assert!(visual.debug_bounds("inspector-new-tab").is_none());

        // Copy-name writes the plain filename and sets the notice.
        let button = visual.debug_bounds("inspector-copy-name").unwrap().center();
        visual.simulate_click(button, gpui::Modifiers::none());
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(copied, "report_2026.pdf");
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.notice.as_deref(), Some("ファイル名をコピーしました"));
            })
            .unwrap();

        // Copy-path writes the quoted full path.
        let button = visual.debug_bounds("copy-path").unwrap().center();
        visual.simulate_click(button, gpui::Modifiers::none());
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert!(copied.starts_with('"') && copied.ends_with('"'), "{copied}");
        assert!(copied.contains("report_2026.pdf"), "{copied}");
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.notice.as_deref(), Some("パスをコピーしました"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn focused_name_text_blocks_file_shortcuts_and_escape_returns_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        let name = visual.debug_bounds("inspector-name-text").unwrap();
        let point = name.origin + gpui::point(px(6.), px(6.));
        visual.simulate_mouse_down(point, MouseButton::Left, gpui::Modifiers::none());
        visual.simulate_mouse_up(point, MouseButton::Left, gpui::Modifiers::none());
        window
            .update(cx, |view, w, cx| {
                assert!(view.input_focused(w, cx));
                assert!(
                    view.inspector
                        .name_text
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(w)
                );
            })
            .unwrap();
        // Select all text, then Delete must not delete the file.
        visual.simulate_keystrokes("ctrl-a");
        visual.simulate_keystrokes("delete");
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.selected_entry().unwrap().name, "report_2026.pdf");
                assert!(view.notice.is_none());
            })
            .unwrap();
        // Escape clears the selection and returns focus to the list.
        visual.simulate_keystrokes("escape");
        window
            .update(cx, |view, w, cx| {
                assert!(view.focus.is_focused(w));
                assert!(!view.input_focused(w, cx));
            })
            .unwrap();
    }

    #[gpui::test]
    fn inspector_rename_opens_in_panel_escape_cancels_and_close_cancels(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        let rename = visual.debug_bounds("inspector-rename").unwrap().center();
        visual.simulate_click(rename, gpui::Modifiers::none());
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-rename-editor").is_some());
        assert!(visual.debug_bounds("inline-name-editor").is_none());
        visual.simulate_keystrokes("escape");
        window
            .read_with(&visual, |view, _| assert!(view.name_editor.is_none()))
            .unwrap();

        // Reopen, then closing the pane cancels the inspector editor.
        draw(&mut visual);
        let rename = visual.debug_bounds("inspector-rename").unwrap().center();
        visual.simulate_click(rename, gpui::Modifiers::none());
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-rename-editor").is_some());
        let close = visual.debug_bounds("close-pane").unwrap().center();
        visual.simulate_click(close, gpui::Modifiers::none());
        window
            .read_with(&visual, |view, _| assert!(view.name_editor.is_none()))
            .unwrap();
    }

    #[gpui::test]
    fn multi_selection_shows_summary_without_open_or_rename(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        window
            .update(cx, |view, _, cx| {
                view.multi_selection = view
                    .visible
                    .iter()
                    .take(2)
                    .map(|&i| view.entries[i].path.clone())
                    .collect();
                view.selected = Some(0);
                cx.notify();
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-copy").is_some());
        assert!(visual.debug_bounds("inspector-copy-to").is_some());
        assert!(visual.debug_bounds("inspector-move-to").is_some());
        assert!(visual.debug_bounds("copy-path").is_some());
        assert!(visual.debug_bounds("inspector-compress-zip").is_some());
        assert!(visual.debug_bounds("open-inspector").is_none());
        assert!(visual.debug_bounds("inspector-rename").is_none());
    }

    #[gpui::test]
    fn archive_inspector_omits_filesystem_mutations(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, true);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-name-text").is_some());
        assert!(visual.debug_bounds("inspector-extract-selected").is_some());
        assert!(visual.debug_bounds("inspector-extract-all").is_some());
        assert!(visual.debug_bounds("inspector-open-external").is_some());
        for selector in [
            "inspector-rename",
            "inspector-copy",
            "inspector-copy-to",
            "inspector-move-to",
            "inspector-delete",
            "copy-path",
        ] {
            assert!(visual.debug_bounds(selector).is_none(), "{selector}");
        }
    }

    #[gpui::test]
    fn descendant_inspector_uses_unified_shell(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        window
            .update(cx, |view, _, cx| {
                let root = view.path().unwrap().to_path_buf();
                view.descendants
                    .hits
                    .push(std::sync::Arc::new(explorer_core::name_search::Hit {
                        path: root.join("sub/report.txt"),
                        name: "report.txt".into(),
                        parent: "sub".into(),
                        kind: EntryKind::File,
                    }));
                view.select_descendant(0, cx);
                cx.notify();
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        let shell = visual.debug_bounds("inspector").unwrap();
        assert_eq!(shell.size.width, px(268.));
        assert!(visual.debug_bounds("close-pane").is_some());
        assert!(visual.debug_bounds("inspector-name-text").is_some());
        assert!(visual.debug_bounds("inspector-copy-name").is_some());
        assert!(visual.debug_bounds("hit-open").is_some());
        assert!(visual.debug_bounds("hit-parent").is_some());
        assert!(visual.debug_bounds("hit-copy-path").is_some());
        assert!(visual.debug_bounds("inspector-location-text").is_some());
        // File hits have no New Tab action.
        assert!(visual.debug_bounds("hit-tab").is_none());
    }

    #[gpui::test]
    fn move_picker_rejects_same_parent_self_descendant_and_stale_navigation(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = inspector_window(cx, false);
        let directory = window
            .read_with(cx, |view, _| view.path().unwrap().to_path_buf())
            .unwrap();
        let docs_dir = directory.join("docs");

        // 1. Moving to the same parent folder reports a clear notice without transferring.
        window
            .update(cx, |view, w, cx| {
                view.prompt_transfer_destination(crate::file_operations::TransferKind::Move, w, cx);
            })
            .unwrap();
        let same_parent = directory.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![same_parent.clone()]));
        cx.run_until_parked();
        window
            .read_with(cx, |view, _| {
                assert_eq!(
                    view.notice.as_deref(),
                    Some("移動先が現在のフォルダーと同じです")
                );
            })
            .unwrap();

        // 2. Moving a folder into its own descendant is rejected before transfer.
        window
            .update(cx, |view, w, cx| {
                view.notice = None;
                view.select(2, cx);
                assert_eq!(view.selected_entry().unwrap().path, docs_dir);
                view.prompt_transfer_destination(crate::file_operations::TransferKind::Move, w, cx);
            })
            .unwrap();
        let nested = docs_dir.join("child");
        cx.simulate_path_prompt_response(move |_| Some(vec![nested.clone()]));
        cx.run_until_parked();
        window
            .read_with(cx, |view, _| {
                assert_eq!(
                    view.notice.as_deref(),
                    Some("自分自身または配下のフォルダーには転送できません")
                );
            })
            .unwrap();

        // 3. Closing the pane cancels the picker generation so a late response is ignored.
        window
            .update(cx, |view, w, cx| {
                view.notice = None;
                view.prompt_transfer_destination(crate::file_operations::TransferKind::Move, w, cx);
                view.request_pane(false, cx);
            })
            .unwrap();
        let same_parent = directory.clone();
        cx.simulate_path_prompt_response(move |_| Some(vec![same_parent.clone()]));
        cx.run_until_parked();
        window
            .read_with(cx, |view, _| {
                assert!(view.notice.is_none());
            })
            .unwrap();
    }
}
