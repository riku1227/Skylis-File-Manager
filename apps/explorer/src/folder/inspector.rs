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
        self.fields()
            .iter()
            .any(|entity| entity.read(cx).focus_handle(cx).is_focused(window))
    }

    fn fields(&self) -> [&Entity<SelectableText>; 4] {
        [
            &self.name_text,
            &self.size_text,
            &self.modified_text,
            &self.location_text,
        ]
    }

    pub(super) fn clear_selections(&self, cx: &mut App) {
        for entity in self.fields() {
            entity.update(cx, |text, cx| text.clear_selection(cx));
        }
    }

    pub(super) fn cancel_picker(&mut self) {
        self.picker_generation = self.picker_generation.wrapping_add(1);
        self._transfer_picker = None;
    }
}

/// Visual tone for an icon-only button in the pinned inspector dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockTone {
    Neutral,
    Primary,
    Active,
    Danger,
}

#[derive(Default)]
struct SelectionSummary {
    files: usize,
    folders: usize,
    // A selection includes logical sizes, which can exceed the size of a volume.
    bytes: Option<u128>,
}

impl SelectionSummary {
    fn count(&self) -> usize {
        self.files + self.folders
    }

    fn size_label(&self) -> Option<String> {
        let bytes = self.bytes?;
        let mut label = u64::try_from(bytes)
            .map(format::size)
            .unwrap_or_else(|_| format!("{bytes} B"));
        if self.folders > 0 {
            label.push_str("（フォルダー除く）");
        }
        Some(label)
    }
}

impl FolderView {
    /// Unmounted fields can keep stale focus. Check focus before computing a
    /// selection summary so normal list shortcuts never need to scan the list.
    pub(super) fn inspector_mounted_focused(&self, window: &Window, cx: &App) -> bool {
        if !self.pane || self.is_home() {
            return false;
        }
        let focused =
            |entity: &Entity<SelectableText>| entity.read(cx).focus_handle(cx).is_focused(window);
        let inspector = &self.inspector;
        if !inspector.any_focused(window, cx) {
            return false;
        }
        if self.descendants.selected.is_some() {
            return self.descendant().is_some()
                && (focused(&inspector.name_text) || focused(&inspector.location_text));
        }
        if let Some(summary) = self.multi_selection_summary() {
            return summary.bytes.is_some() && focused(&inspector.size_text);
        }
        let Some(entry) = self.selected_entry() else {
            return false;
        };
        let rename_active = self.inspector_name_editor(&entry.path).is_some();
        focused(&inspector.modified_text)
            || focused(&inspector.location_text)
            || (!rename_active && focused(&inspector.name_text))
            || (focused(&inspector.size_text)
                && (!entry.is_dir_like()
                    || self.is_archive()
                    || !self.folder_size_status(&entry.path).clickable()))
    }

    fn inspector_fact(
        &self,
        id: &'static str,
        entity: &Entity<SelectableText>,
        text: &str,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        entity.update(cx, |field, cx| {
            field.set_style(
                t,
                px(12.),
                px(17.),
                FontWeight::NORMAL,
                t.c("text.primary"),
                cx,
            );
            field.set_text(text, cx);
        });
        div()
            .debug_selector(move || id.into())
            .child(entity.clone())
    }

    fn inspector_name_row(&self, name: &str, t: Theme, cx: &mut Context<Self>) -> gpui::Div {
        self.inspector.name_text.update(cx, |field, cx| {
            field.set_style(
                t,
                px(15.),
                px(21.),
                FontWeight::SEMIBOLD,
                t.c("text.primary"),
                cx,
            );
            field.set_text(name, cx);
        });
        let name_copy = name.to_owned();
        div()
            .group("inspector-name-row")
            .flex()
            .items_start()
            .gap(px(4.))
            .child(
                div()
                    .id("inspector-name-text")
                    .debug_selector(|| "inspector-name-text".into())
                    .flex_1()
                    .min_w_0()
                    .child(self.inspector.name_text.clone()),
            )
            .child(self.inspector_micro_copy_button(
                "inspector-copy-name",
                "inspector-name-row",
                "ファイル名をコピー",
                t,
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(name_copy.clone()));
                    this.notice = Some("ファイル名をコピーしました".into());
                    cx.notify();
                },
            ))
    }

    fn inspector_location(
        &self,
        location_copy: String,
        location_label: &'static str,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let has_location = !location_copy.is_empty();
        self.inspector.location_text.update(cx, |field, cx| {
            field.set_style(
                t,
                px(12.),
                px(18.),
                FontWeight::NORMAL,
                t.c("text.secondary"),
                cx,
            );
            field.set_text(if has_location { &location_copy } else { "—" }, cx);
        });
        let mut location_row = div()
            .group("inspector-location-row")
            .flex()
            .items_start()
            .gap(px(4.))
            .child(
                div()
                    .id("inspector-location-text")
                    .debug_selector(|| "inspector-location-text".into())
                    .flex_1()
                    .min_w_0()
                    .child(self.inspector.location_text.clone()),
            );
        if has_location {
            location_row = location_row.child(self.inspector_micro_copy_button(
                "inspector-copy-location",
                "inspector-location-row",
                "場所をコピー",
                t,
                cx,
                move |this, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(location_copy.clone()));
                    this.notice = Some("場所をコピーしました".into());
                    cx.notify();
                },
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text.muted"))
                    .child(location_label),
            )
            .child(location_row)
    }

    #[allow(clippy::too_many_arguments)]
    fn inspector_dock_button(
        &self,
        id: &'static str,
        icon: &'static str,
        tooltip: &'static str,
        tone: DockTone,
        t: Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let mut button = div()
            .id(id)
            .group(id)
            .debug_selector(move || id.into())
            .w(px(27.))
            .h(px(28.))
            .flex_shrink_0()
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer();
        let icon_color = match tone {
            DockTone::Primary | DockTone::Active => t.c("accent.fg"),
            DockTone::Neutral | DockTone::Danger => t.c("icon.default"),
        };
        // GPUI's SVG painter reads the SVG element's own text color.
        let icon = svg().path(icon).size(px(14.)).text_color(icon_color);
        let icon = match tone {
            DockTone::Neutral => icon.group_hover(id, |s| s.text_color(t.c("text.primary"))),
            DockTone::Danger => icon.group_hover(id, |s| s.text_color(t.c("danger.fg"))),
            DockTone::Primary | DockTone::Active => icon,
        };
        button = match tone {
            DockTone::Neutral => button.hover(|s| s.bg(t.c("state.hover"))),
            DockTone::Primary => button.hover(|s| s.bg(t.c("accent.soft"))),
            DockTone::Active => button
                .bg(t.c("accent.soft"))
                .hover(|s| s.bg(t.c("accent.soft"))),
            DockTone::Danger => button.hover(|s| s.bg(t.c("danger.fg").opacity(0.12))),
        };
        button
            .child(icon)
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: tooltip.into(),
                    theme: t,
                })
                .into()
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                // Return focus first so file actions guarded by
                // `input_focused` are not silently dropped.
                w.focus(&this.focus, cx);
                on_click(this, w, cx);
            }))
    }

    fn inspector_dock_divider(&self, t: Theme) -> impl IntoElement {
        // 3px side margins keep the 8-button single-selection dock within the
        // panel's 250px content width instead of overflowing by a few pixels.
        div()
            .w(px(1.))
            .h(px(14.))
            .mx(px(3.))
            .flex_shrink_0()
            .bg(t.c("border.subtle"))
    }

    fn inspector_dock_container(&self, t: Theme) -> gpui::Stateful<gpui::Div> {
        div()
            .id("inspector-dock")
            .debug_selector(|| "inspector-dock".into())
            .h(px(46.))
            .flex_shrink_0()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(2.))
            .border_t_1()
            .border_color(t.c("border.subtle"))
            .bg(t.c("surface.chrome"))
    }

    fn inspector_micro_copy_button(
        &self,
        id: &'static str,
        group_name: &'static str,
        tooltip: &'static str,
        t: Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .group(id)
            .debug_selector(move || id.into())
            .size(px(22.))
            .flex_shrink_0()
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .opacity(0.)
            .group_hover(group_name, |s| s.opacity(1.))
            .hover(|s| s.bg(t.c("state.hover")))
            .child(
                svg()
                    .path("icons/copy.svg")
                    .size(px(13.))
                    .text_color(t.c("icon.default"))
                    .group_hover(id, |s| s.text_color(t.c("text.primary"))),
            )
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: tooltip.into(),
                    theme: t,
                })
                .into()
            })
            .on_click(cx.listener(move |this, _, w, cx| {
                w.focus(&this.focus, cx);
                on_click(this, w, cx);
            }))
    }

    fn inspector_tab_button(
        &self,
        id: &'static str,
        path: &Path,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let path = path.to_path_buf();
        self.inspector_dock_button(
            id,
            "icons/plus.svg",
            "新しいタブで開く",
            DockTone::Neutral,
            t,
            cx,
            move |_, _, cx| cx.emit(FolderEvent::OpenInTab(Location::Folder(path.clone()))),
        )
    }

    /// Only single selections get item-specific commands. Archive members
    /// share their own read-only actions and never reach filesystem commands.
    fn inspector_selection_dock(
        &self,
        single: Option<&Entry>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::file_operations::{self, DeleteKind, TransferKind};
        let archive = self.is_archive();
        let can_open = single.is_some_and(|entry| !archive || entry.is_dir_like());
        let mut dock = self.inspector_dock_container(t);
        if can_open {
            dock = dock.child(self.inspector_dock_button(
                "open-inspector",
                "icons/open.svg",
                "開く（Enter）",
                DockTone::Primary,
                t,
                cx,
                |this, w, cx| {
                    if let Some(ix) = this.selected {
                        this.open_entry(ix, w, cx);
                    }
                },
            ));
        }
        if archive {
            return dock
                .child(self.inspector_dock_button(
                    "inspector-extract-selected",
                    "icons/archive-extract.svg",
                    "選択した項目を解凍…",
                    if can_open {
                        DockTone::Neutral
                    } else {
                        DockTone::Primary
                    },
                    t,
                    cx,
                    |this, w, cx| this.begin_extract(true, w, cx),
                ))
                .into_any_element();
        }
        if let Some(entry) = single {
            let secondary = if entry.is_dir_like() {
                self.inspector_tab_button("inspector-new-tab", &entry.path, t, cx)
            } else if self.selected_archive_file().is_some() {
                self.inspector_dock_button(
                    "inspector-extract",
                    "icons/archive-extract.svg",
                    "解凍…",
                    DockTone::Neutral,
                    t,
                    cx,
                    |this, w, cx| this.begin_extract(false, w, cx),
                )
            } else {
                self.inspector_dock_button(
                    "inspector-preview",
                    "icons/eye.svg",
                    "クイックプレビュー（Space）",
                    DockTone::Neutral,
                    t,
                    cx,
                    |this, w, cx| this.toggle_preview(&QuickPreview, w, cx),
                )
            };
            let path = entry.path.clone();
            let tone = if self.inspector_name_editor(&path).is_some() {
                DockTone::Active
            } else {
                DockTone::Neutral
            };
            dock = dock
                .child(secondary)
                .child(self.inspector_dock_divider(t))
                .child(self.inspector_dock_button(
                    "inspector-rename",
                    "icons/edit.svg",
                    "名前を変更（F2）",
                    tone,
                    t,
                    cx,
                    move |this, w, cx| this.begin_inspector_rename(path.clone(), w, cx),
                ));
        }
        dock = dock.child(self.inspector_dock_button(
            "inspector-copy",
            "icons/copy.svg",
            if cfg!(target_os = "macos") {
                "ファイルをコピー（⌘C）"
            } else {
                "ファイルをコピー（Ctrl+C）"
            },
            DockTone::Neutral,
            t,
            cx,
            |this, w, cx| this.copy_files(&CopyFiles, w, cx),
        ));
        for (id, icon, label, kind) in [
            (
                "inspector-copy-to",
                "icons/folder-copy.svg",
                "コピー先を選択…",
                TransferKind::Copy,
            ),
            (
                "inspector-move-to",
                "icons/folder-move.svg",
                "移動先を選択…",
                TransferKind::Move,
            ),
        ] {
            dock = dock.child(self.inspector_dock_button(
                id,
                icon,
                label,
                DockTone::Neutral,
                t,
                cx,
                move |this, w, cx| this.prompt_transfer_destination(kind, w, cx),
            ));
        }
        dock = dock.child(self.inspector_dock_button(
            "copy-path",
            "icons/link.svg",
            "フルパスをコピー（Ctrl+Shift+C）",
            DockTone::Neutral,
            t,
            cx,
            |this, _, cx| this.copy_selected_paths(cx),
        ));
        if single.is_none() {
            dock = dock.child(self.inspector_dock_button(
                "inspector-compress",
                "icons/archive-create.svg",
                "圧縮…",
                DockTone::Neutral,
                t,
                cx,
                Self::begin_compress,
            ));
        }
        dock = dock.child(div().flex_1());
        if file_operations::supports_delete(DeleteKind::Recycle) {
            dock = dock
                .child(self.inspector_dock_divider(t))
                .child(self.inspector_dock_button(
                    "inspector-delete",
                    "icons/trash.svg",
                    "ごみ箱へ移動（Delete）",
                    DockTone::Danger,
                    t,
                    cx,
                    |this, w, cx| this.delete_selected(&DeleteFiles, w, cx),
                ));
        }
        dock.into_any_element()
    }

    fn inspector_shell(
        &self,
        title: String,
        t: Theme,
        cx: &mut Context<Self>,
        content: AnyElement,
        dock: Option<AnyElement>,
    ) -> AnyElement {
        let body = div()
            .id("inspector-body")
            .debug_selector(|| "inspector-body".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(20.))
            .flex()
            .flex_col()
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
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text.primary"))
                            .child(title),
                    )
                    .child(
                        icon_button("close-pane", "icons/x.svg", true, t)
                            .size(px(24.))
                            .debug_selector(|| "close-pane".into())
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.request_pane(false, w, cx);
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
        if let Some(dock) = dock {
            panel = panel.child(dock);
        }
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
    ) -> (AnyElement, AnyElement) {
        let archive = self.is_archive();
        let mut content = div().flex().flex_col().child(
            div()
                .h(px(148.))
                .w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.c("surface.field"))
                .border_1()
                .border_color(t.c("border.card"))
                .rounded(px(8.))
                .overflow_hidden()
                .child(self.inspector_picture(e, window, cx)),
        );

        // Identity block: selectable filename (or the rename editor) over a
        // quiet one-line subtitle describing the item kind.
        let identity_name = self
            .render_inspector_name_editor(&e.path, t, cx)
            .unwrap_or_else(|| self.inspector_name_row(&e.name, t, cx).into_any_element());
        let subtitle = if archive {
            format!("{} · 書庫内（読み取り専用）", e.kind_label())
        } else if e.hidden {
            format!("{} · 隠し項目", e.kind_label())
        } else {
            e.kind_label()
        };
        let identity = div()
            .mt(px(14.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(identity_name)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text.muted"))
                    .child(subtitle),
            );
        content = content.child(identity);

        // Facts: open rows between thin dividers, no nested card.
        let folder = (e.is_dir_like() && !archive).then(|| self.folder_size_status(&e.path));
        let size_value = if let Some(status) = folder.filter(|s| s.clickable()) {
            let path = e.path.clone();
            div()
                .id("inspector-size-calculate")
                .debug_selector(|| "inspector-size-calculate".into())
                .py(px(2.))
                .text_size(px(12.))
                .text_color(t.c("accent.fg"))
                .cursor_pointer()
                .child(status.label())
                .on_click(cx.listener(move |this, _, w, cx| {
                    w.focus(&this.focus, cx);
                    this.request_size(path.clone(), cx);
                }))
                .into_any_element()
        } else {
            let label = folder
                .map(|s| s.label())
                .or_else(|| e.size.map(format::size))
                .unwrap_or_else(|| "—".into());
            self.inspector_fact(
                "inspector-size-text",
                &self.inspector.size_text,
                &label,
                t,
                cx,
            )
            .into_any_element()
        };
        let fact_label = |label: &'static str, t: Theme| {
            div()
                .w(px(56.))
                .flex_shrink_0()
                .pt(px(2.))
                .text_size(px(11.5))
                .text_color(t.c("text.muted"))
                .child(label)
        };
        let facts = div()
            .mt(px(16.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border.subtle"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(fact_label("サイズ", t))
                    .child(div().flex_1().min_w_0().child(size_value)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(fact_label("更新日時", t))
                    .child(
                        self.inspector_fact(
                            "inspector-modified-text",
                            &self.inspector.modified_text,
                            &e.modified
                                .map(format::modified)
                                .unwrap_or_else(|| "—".into()),
                            t,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    ),
            );
        content = content.child(facts);

        // Location: same selectable-text interaction as the filename.
        let location_label = if archive { "圧縮内" } else { "場所" };
        content = content.child(
            self.inspector_location(self.inspector_location_text(e), location_label, t, cx)
                .mt(px(14.)),
        );
        (
            content.into_any_element(),
            self.inspector_selection_dock(Some(e), t, cx),
        )
    }

    fn multi_selection_summary(&self) -> Option<SelectionSummary> {
        if self.multi_selection.len() <= 1 {
            return None;
        }
        let mut summary = SelectionSummary::default();
        for &ix in self.visible.iter() {
            let entry = &self.entries[ix];
            if !self.multi_selection.contains(&entry.path) {
                continue;
            }
            if entry.is_dir_like() {
                summary.folders += 1;
            } else {
                summary.files += 1;
            }
            if let Some(size) = entry.size {
                *summary.bytes.get_or_insert(0) += u128::from(size);
            }
        }
        (summary.count() > 1).then_some(summary)
    }

    fn render_inspector_multi(
        &self,
        summary: SelectionSummary,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let archive = self.is_archive();
        let count = summary.count();
        let mut breakdown = match (summary.files, summary.folders) {
            (f, 0) => format!("ファイル {f}"),
            (0, d) => format!("フォルダー {d}"),
            (f, d) => format!("ファイル {f} · フォルダー {d}"),
        };
        if archive {
            breakdown.push_str(" · 書庫内（読み取り専用）");
        }
        let mut content = div().flex().flex_col().child(
            div()
                .h(px(96.))
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .bg(t.c("surface.field"))
                .border_1()
                .border_color(t.c("border.card"))
                .rounded(px(8.))
                .child(
                    svg()
                        .path("icons/copy.svg")
                        .size(px(24.))
                        .text_color(t.c("icon.default")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text.secondary"))
                        .child(format!("{count} 件")),
                ),
        );
        content = content
            .child(
                div()
                    .mt(px(14.))
                    .text_size(px(15.))
                    .line_height(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text.primary"))
                    .child(format!("{count} 個の項目を選択中")),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(12.))
                    .text_color(t.c("text.muted"))
                    .child(breakdown),
            );
        if let Some(size_label) = summary.size_label() {
            content = content.child(
                div()
                    .mt(px(16.))
                    .py(px(12.))
                    .border_t_1()
                    .border_b_1()
                    .border_color(t.c("border.subtle"))
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(68.))
                            .flex_shrink_0()
                            .pt(px(2.))
                            .text_size(px(11.5))
                            .text_color(t.c("text.muted"))
                            .child("合計サイズ"),
                    )
                    .child(
                        self.inspector_fact(
                            "inspector-size-text",
                            &self.inspector.size_text,
                            &size_label,
                            t,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    ),
            );
        }

        (
            content.into_any_element(),
            self.inspector_selection_dock(None, t, cx),
        )
    }

    fn render_descendant_inspector(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(hit) = self.descendant() else {
            return div().into_any_element();
        };
        let name_row = self.inspector_name_row(&hit.name, t, cx);
        let identity = div().flex().flex_col().gap(px(4.)).child(name_row).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text.muted"))
                .child("配下の検索結果 · スナップショット"),
        );
        let place = self
            .inspector_location(hit.path.display().to_string(), "場所", t, cx)
            .mt(px(16.))
            .pt(px(12.))
            .border_t_1()
            .border_color(t.c("border.subtle"));
        let content = div()
            .flex()
            .flex_col()
            .child(identity)
            .child(place)
            .into_any_element();

        let dock = self
            .inspector_dock_container(t)
            .child(self.descendant_actions(hit, t, cx));
        self.inspector_shell("詳細".into(), t, cx, content, Some(dock.into_any_element()))
    }

    pub(super) fn descendant_actions(
        &self,
        hit: &std::sync::Arc<explorer_core::name_search::Hit>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use context_menu::Command;
        let mut actions = div().flex().items_center().gap(px(2.)).flex_shrink_0();
        for (label, command) in Self::search_commands(hit.kind) {
            let (id, icon, tip, tone) = match command {
                Command::Open => (
                    "hit-open",
                    "icons/open.svg",
                    "開く（Enter）",
                    DockTone::Primary,
                ),
                Command::NewTab => ("hit-tab", "icons/plus.svg", label, DockTone::Neutral),
                Command::RevealParent => (
                    "hit-parent",
                    "icons/folder-outline.svg",
                    label,
                    DockTone::Neutral,
                ),
                Command::RevealParentInTab => (
                    "hit-parent-tab",
                    "icons/folder-copy.svg",
                    label,
                    DockTone::Neutral,
                ),
                Command::Copy => (
                    "hit-copy",
                    "icons/copy.svg",
                    if cfg!(target_os = "macos") {
                        "ファイルをコピー（⌘C）"
                    } else {
                        "ファイルをコピー（Ctrl+C）"
                    },
                    DockTone::Neutral,
                ),
                Command::CopyPath => (
                    "hit-copy-path",
                    "icons/link.svg",
                    "パスをコピー（Ctrl+Shift+C）",
                    DockTone::Neutral,
                ),
                _ => continue,
            };
            let target = hit.clone();
            actions = actions.child(self.inspector_dock_button(
                id,
                icon,
                tip,
                tone,
                t,
                cx,
                move |this, w, cx| {
                    if this
                        .descendant()
                        .is_some_and(|hit| std::sync::Arc::ptr_eq(hit, &target))
                    {
                        this.run_search_command(command, w, cx);
                    }
                },
            ));
        }
        actions
    }

    pub(super) fn render_inspector(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.descendants.selected.is_some() {
            return self.render_descendant_inspector(t, cx);
        }
        if let Some(summary) = self.multi_selection_summary() {
            let title = format!("詳細 · {} 件選択", summary.count());
            let (content, dock) = self.render_inspector_multi(summary, t, cx);
            return self.inspector_shell(title, t, cx, content, Some(dock));
        }
        if let Some(e) = self.selected_entry() {
            let (content, dock) = self.render_inspector_single(e, t, window, cx);
            return self.inspector_shell("詳細".into(), t, cx, content, Some(dock));
        }
        let content = div()
            .mt(px(52.))
            .text_size(px(12.))
            .text_color(t.c("text.muted"))
            .child("項目を選択すると詳細を表示します")
            .into_any_element();
        self.inspector_shell("詳細".into(), t, cx, content, None)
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
                gpui::KeyBinding::new("shift-delete", DeletePermanently, Some("Explorer")),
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

    /// The pinned dock must sit below the scrollable body (not inside it), so
    /// it stays fixed while the body scrolls.
    fn assert_dock_pinned_below_body(visual: &mut gpui::VisualTestContext) {
        let body = visual
            .debug_bounds("inspector-body")
            .expect("inspector-body");
        let dock = visual
            .debug_bounds("inspector-dock")
            .expect("inspector-dock");
        assert_eq!(dock.size.height, px(46.));
        assert!(
            dock.origin.y >= body.origin.y + body.size.height - px(1.),
            "dock top {:?} is not below body bottom {:?}",
            dock.origin.y,
            body.origin.y + body.size.height,
        );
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
            let shell = visual.debug_bounds("inspector").unwrap();
            let delete = visual.debug_bounds("inspector-delete").unwrap();
            assert!(
                delete.origin.x + delete.size.width <= shell.origin.x + shell.size.width - px(1.),
                "delete button {delete:?} overflows inspector {shell:?}"
            );
        }
        // The file (not directory) secondary action is Preview, not New Tab.
        assert!(visual.debug_bounds("inspector-new-tab").is_none());
        assert_dock_pinned_below_body(&mut visual);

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
        visual.simulate_keystrokes("shift-delete");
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
    fn closing_pane_with_focused_name_text_returns_focus_to_list(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        let name = visual.debug_bounds("inspector-name-text").unwrap();
        let point = name.origin + gpui::point(px(6.), px(6.));
        visual.simulate_mouse_down(point, MouseButton::Left, gpui::Modifiers::none());
        visual.simulate_mouse_up(point, MouseButton::Left, gpui::Modifiers::none());
        window
            .update(cx, |view, w, cx| assert!(view.input_focused(w, cx)))
            .unwrap();
        draw(&mut visual);
        let close = visual.debug_bounds("close-pane").unwrap().center();
        visual.simulate_click(close, gpui::Modifiers::none());
        window
            .update(cx, |view, w, cx| {
                assert!(!view.pane);
                assert!(view.focus.is_focused(w));
                assert!(!view.input_focused(w, cx));
            })
            .unwrap();
    }

    #[gpui::test]
    fn focused_location_text_stops_blocking_after_selection_switch(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        let location = visual.debug_bounds("inspector-location-text").unwrap();
        let point = location.origin + gpui::point(px(6.), px(6.));
        visual.simulate_mouse_down(point, MouseButton::Left, gpui::Modifiers::none());
        visual.simulate_mouse_up(point, MouseButton::Left, gpui::Modifiers::none());
        window
            .update(cx, |view, w, cx| assert!(view.input_focused(w, cx)))
            .unwrap();

        // Multi-selection mounts no location field, so the stranded focus
        // must no longer block file shortcuts.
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
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-location-text").is_none());
        window
            .update(cx, |view, w, cx| assert!(!view.input_focused(w, cx)))
            .unwrap();

        // Back to a single selection (the location field remounts), then an
        // empty selection unmounts it again.
        window.update(cx, |view, _, cx| view.select(0, cx)).unwrap();
        draw(&mut visual);
        let location = visual.debug_bounds("inspector-location-text").unwrap();
        let point = location.origin + gpui::point(px(6.), px(6.));
        visual.simulate_mouse_down(point, MouseButton::Left, gpui::Modifiers::none());
        visual.simulate_mouse_up(point, MouseButton::Left, gpui::Modifiers::none());
        window
            .update(cx, |view, w, cx| assert!(view.input_focused(w, cx)))
            .unwrap();
        window
            .update(cx, |view, _, cx| {
                view.selected = None;
                view.multi_selection.clear();
                cx.notify();
            })
            .unwrap();
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-location-text").is_none());
        window
            .update(cx, |view, w, cx| assert!(!view.input_focused(w, cx)))
            .unwrap();

        // Home mounts no inspector at all.
        window
            .update(cx, |view, w, cx| {
                view.select(0, cx);
                assert!(view.input_focused(w, cx));
                view.history = History::new(Location::Home);
                assert!(!view.input_focused(w, cx));
            })
            .unwrap();
    }

    #[gpui::test]
    fn deactivate_for_switch_clears_inspector_rename_editor(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let path = window
            .read_with(cx, |view, _| view.selected_entry().unwrap().path.clone())
            .unwrap();
        window
            .update(cx, |view, w, cx| {
                view.begin_inspector_rename(path.clone(), w, cx);
                assert!(
                    view.name_editor
                        .as_ref()
                        .is_some_and(|editor| editor.placement
                            == super::super::name_editor::RenamePlacement::Inspector)
                );
                view.deactivate_for_switch(true, cx);
                assert!(view.name_editor.is_none());
                // List editors are left to their blur-commit behaviour.
                view.begin_rename(path, w, cx);
                assert!(
                    view.name_editor
                        .as_ref()
                        .is_some_and(|editor| editor.placement
                            == super::super::name_editor::RenamePlacement::List)
                );
                view.deactivate_for_switch(true, cx);
                assert!(view.name_editor.is_some());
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
    fn selection_totals_handle_large_logical_sizes_and_hidden_items(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        window
            .update(cx, |view, _, _| {
                view.entries[0].size = Some(u64::MAX);
                view.multi_selection.insert(view.entries[1].path.clone());
                let summary = view.multi_selection_summary().unwrap();
                assert_eq!(summary.count(), 2);
                assert_eq!(
                    summary.size_label().unwrap(),
                    format!("{} B", u128::from(u64::MAX) + 100)
                );
                view.visible.truncate(1);
                assert!(view.multi_selection_summary().is_none());
            })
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
        assert!(visual.debug_bounds("inspector-compress").is_some());
        assert!(visual.debug_bounds("open-inspector").is_none());
        assert!(visual.debug_bounds("inspector-rename").is_none());
        assert_dock_pinned_below_body(&mut visual);
        let button = visual.debug_bounds("copy-path").unwrap().center();
        visual.simulate_click(button, gpui::Modifiers::none());
        let copied = cx.read_from_clipboard().unwrap().text().unwrap();
        let paths = copied.lines().collect::<Vec<_>>();
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with("report_2026.pdf\""));
        assert!(paths[1].ends_with("設計書_v2.md\""));
    }

    #[gpui::test]
    fn directory_actions_depend_on_location_and_selection_count(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        window.update(cx, |view, _, cx| view.select(2, cx)).unwrap();
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-new-tab").is_some());
        assert!(visual.debug_bounds("inspector-preview").is_none());
        assert!(visual.debug_bounds("inspector-size-calculate").is_some());

        window
            .update(cx, |view, _, cx| {
                view.history = History::new(Location::Archive {
                    archive: PathBuf::from("/tmp/sample.zip"),
                    prefix: String::new(),
                });
                cx.notify();
            })
            .unwrap();
        for single in [true, false] {
            if !single {
                window
                    .update(cx, |view, _, cx| {
                        view.multi_selection.insert(view.entries[0].path.clone());
                        cx.notify();
                    })
                    .unwrap();
            }
            draw(&mut visual);
            assert_eq!(visual.debug_bounds("open-inspector").is_some(), single);
            assert!(visual.debug_bounds("inspector-extract-selected").is_some());
            assert!(visual.debug_bounds("inspector-extract-all").is_none());
            assert!(visual.debug_bounds("inspector-size-calculate").is_none());
            assert!(visual.debug_bounds("inspector-rename").is_none());
            assert!(visual.debug_bounds("inspector-delete").is_none());
            assert!(visual.debug_bounds("inspector-compress").is_none());
        }
    }

    #[gpui::test]
    fn extraction_is_only_offered_for_real_archives(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        for kind in [EntryKind::Dir, EntryKind::File] {
            window
                .update(cx, |view, w, cx| {
                    let path = view.path().unwrap().join("資料.ZIP");
                    view.entries = vec![Entry::virtual_entry(
                        "資料.ZIP".into(),
                        path,
                        kind,
                        None,
                        None,
                    )];
                    view.rebuild_visible(None);
                    view.select(0, cx);
                    view.keyboard_context_menu(&ShowContextMenu, w, cx);
                    assert_eq!(
                        view.menu_commands()
                            .iter()
                            .any(|(label, _)| *label == "解凍…"),
                        kind == EntryKind::File
                    );
                    view.context_menu = None;
                    w.focus(&view.focus, cx);
                })
                .unwrap();
            draw(&mut visual);
            assert_eq!(
                visual.debug_bounds("inspector-extract").is_some(),
                kind == EntryKind::File
            );
            assert_eq!(
                visual.debug_bounds("inspector-new-tab").is_some(),
                kind == EntryKind::Dir
            );
        }
        let button = visual.debug_bounds("inspector-extract").unwrap().center();
        visual.simulate_click(button, gpui::Modifiers::none());
        window
            .read_with(&visual, |view, _| assert!(view.archive_dialog.is_some()))
            .unwrap();
    }

    #[gpui::test]
    fn archive_inspector_omits_filesystem_mutations(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, true);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector-name-text").is_some());
        assert!(visual.debug_bounds("inspector-extract-selected").is_some());
        assert!(visual.debug_bounds("inspector-extract-all").is_none());
        assert!(visual.debug_bounds("inspector-open-external").is_none());
        assert!(visual.debug_bounds("archive-extract-all").is_some());
        assert!(visual.debug_bounds("archive-default-open").is_some());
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
        assert_dock_pinned_below_body(&mut visual);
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
        assert!(visual.debug_bounds("hit-parent-tab").is_some());
        assert!(visual.debug_bounds("hit-copy").is_some());
        assert!(visual.debug_bounds("hit-copy-path").is_some());
        assert!(visual.debug_bounds("inspector-location-text").is_some());
        // File hits have no New Tab action.
        assert!(visual.debug_bounds("hit-tab").is_none());
        assert_dock_pinned_below_body(&mut visual);
    }

    #[gpui::test]
    fn focused_location_text_can_be_selected_and_copied(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        let directory = window
            .read_with(&visual, |view, _| view.path().unwrap().to_path_buf())
            .unwrap();
        let location = visual.debug_bounds("inspector-location-text").unwrap();
        let point = location.origin + gpui::point(px(6.), px(6.));
        visual.simulate_mouse_down(point, MouseButton::Left, gpui::Modifiers::none());
        visual.simulate_mouse_up(point, MouseButton::Left, gpui::Modifiers::none());
        window
            .update(cx, |view, window, cx| {
                assert!(view.input_focused(window, cx));
                assert!(
                    view.inspector
                        .location_text
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            })
            .unwrap();
        // Select all text, then Ctrl+C copies the parent path like the filename.
        visual.simulate_keystrokes("ctrl-a");
        visual.simulate_keystrokes("ctrl-c");
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(copied, directory.display().to_string());

        // The hover-revealed micro copy button copies the path and notices.
        draw(&mut visual);
        let button = visual
            .debug_bounds("inspector-copy-location")
            .unwrap()
            .center();
        visual.simulate_click(button, gpui::Modifiers::none());
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert_eq!(copied, directory.display().to_string());
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.notice.as_deref(), Some("場所をコピーしました"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn empty_selection_omits_pinned_dock(cx: &mut gpui::TestAppContext) {
        let window = inspector_window(cx, false);
        window
            .update(cx, |view, _, cx| {
                view.selected = None;
                view.multi_selection.clear();
                cx.notify();
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut visual);
        assert!(visual.debug_bounds("inspector").is_some());
        assert!(visual.debug_bounds("inspector-body").is_some());
        assert!(visual.debug_bounds("inspector-dock").is_none());
        assert!(visual.debug_bounds("inspector-name-text").is_none());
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
                view.request_pane(false, w, cx);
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
