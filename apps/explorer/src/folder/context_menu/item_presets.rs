//! One-time choices for the New folder and New text document commands.
use super::*;
use crate::naming::Preset;
use std::time::Duration;

const PANEL: Pixels = px(255.);
const TEXT_PANEL: Pixels = px(320.);
pub(super) const GAP: Pixels = px(3.);
const MAIN: Pixels = px(300.);
const PRESET_ROW: Pixels = px(33.);
const PANEL_FRAME: Pixels = px(10.); // menu_panel: 4px padding + 1px border per side

pub(super) struct MenuLayout {
    pub position: Point<Pixels>,
    pub main: Pixels,
    pub panel: Pixels,
    pub left: bool,
    pub stacked: bool,
}

impl MenuLayout {
    pub fn new(
        menu: &ContextMenu,
        viewport: gpui::Size<Pixels>,
        row_height: Pixels,
        last_split: Option<usize>,
    ) -> Self {
        let mut position = menu.position;
        let width = viewport.width;
        let main = if matches!(menu.target, super::MenuTarget::Place(..)) {
            px(160.)
        } else {
            MAIN.min(width)
        };
        let space = width - MAIN - GAP - px(16.);
        let stacked = last_split.is_some() && space < PANEL;
        if let Some(row) = last_split {
            // Both creation commands lead the menu. Reserve the tallest expansion
            // before hover, including while the worker is still fetching names.
            let mut height =
                row_height * row as f32 + PRESET_ROW * Preset::ALL.len() as f32 + PANEL_FRAME;
            if stacked {
                height += row_height + PANEL_FRAME + GAP;
            }
            position.y = position.y.min((viewport.height - height).max(px(0.)));
        }
        let reserved = TEXT_PANEL.min(space);
        let panel = if stacked {
            main
        } else if menu
            .presets
            .as_ref()
            .is_some_and(|p| p.target.kind == NewItem::Text)
        {
            reserved
        } else {
            PANEL
        };
        let mut left = false;
        if last_split.is_some() && !stacked {
            // Reserve room before opening, so the arrow stays under the pointer.
            let limit = width - MAIN - GAP - reserved - px(8.);
            left = position.x > limit && position.x >= reserved + GAP + px(8.);
            position.x = if left {
                position.x.min(width - MAIN - px(8.))
            } else {
                position.x.min(limit)
            };
            if left && menu.presets.is_some() {
                position.x -= panel + GAP;
            }
        }
        Self {
            position,
            main,
            panel,
            left,
            stacked,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct PresetTarget {
    pub row: usize,
    pub kind: NewItem,
}

impl PresetTarget {
    fn prefix(self) -> &'static str {
        match self.kind {
            NewItem::Folder => "folder",
            NewItem::Text => "text",
        }
    }
}

pub(super) struct HoverTimer {
    target: Option<PresetTarget>,
    _task: Task<()>,
}

#[derive(Clone)]
pub(super) struct ItemPresets {
    pub target: PresetTarget,
    rows: Option<Rc<[(Preset, String)]>>,
    pub active: Option<usize>,
    opened_by_hover: bool,
    pub pending: Option<Rc<PreviewJob>>,
}

pub(super) struct PreviewJob {
    _task: Task<()>,
    cancel: CancelToken,
}

impl Drop for PreviewJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ItemPresets {
    pub fn rows(&self) -> &[(Preset, String)] {
        self.rows.as_deref().unwrap_or_default()
    }
}

impl FolderView {
    pub(super) fn open_presets(
        &mut self,
        target: PresetTarget,
        keyboard: bool,
        hover: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self.path().map(Path::to_owned) else {
            return;
        };
        if self.is_archive() || self.descendants.selected.is_some() {
            return;
        }
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        if !matches!(menu.target, super::MenuTarget::Background) {
            return;
        }
        menu.hover = None;
        menu.active = target.row;
        if let Some(panel) = menu.presets.as_mut().filter(|panel| panel.target == target) {
            if keyboard {
                panel.active = Some(0);
            }
            panel.opened_by_hover = hover;
            cx.notify();
            return;
        }
        // Drop the previous job before probing names for the other command.
        menu.presets = None;
        let cancel = CancelToken::new();
        let request = cancel.clone();
        let generation = self.cancel.clone();
        let worker = cx.background_executor().spawn(async move {
            name_operations::item_previews(&parent, target.kind, || {
                generation.is_cancelled() || request.is_cancelled()
            })
        });
        let task = cx.spawn(async move |view, cx| {
            let rows = worker.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(panel) = view
                    .context_menu
                    .as_mut()
                    .and_then(|menu| menu.presets.as_mut())
                    .filter(|panel| panel.target == target)
                {
                    panel.rows = Some(rows.into());
                    panel.pending = None;
                    cx.notify();
                }
            });
        });
        menu.presets = Some(ItemPresets {
            target,
            rows: None,
            active: keyboard.then_some(0),
            opened_by_hover: hover,
            pending: Some(Rc::new(PreviewJob {
                _task: task,
                cancel,
            })),
        });
        cx.notify();
    }

    pub(super) fn choose_preset(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.context_menu.as_ref().and_then(|m| m.presets.as_ref()) else {
            return;
        };
        let Some((_, name)) = panel.rows().get(index).cloned() else {
            return;
        };
        if self.is_archive() {
            return;
        }
        let kind = panel.target.kind;
        w.focus(&self.focus, cx);
        self.create_and_edit(
            move |parent| name_operations::create_previewed_item(parent, kind, &name),
            cx,
        );
        cx.notify();
    }

    // Give the pointer time to cross the main menu diagonally to a left-hand panel.
    pub(super) fn delay_presets(&mut self, target: Option<PresetTarget>, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(if target.is_some() {
                220
            } else {
                350
            }));
        let task = cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(target) = target {
                    view.open_presets(target, false, true, cx);
                } else if let Some(menu) = &mut view.context_menu {
                    menu.presets = None;
                    menu.hover = None;
                    cx.notify();
                }
            });
        });
        menu.hover = Some(Rc::new(HoverTimer {
            target,
            _task: task,
        }));
    }

    pub(super) fn preset_arrow(
        target: PresetTarget,
        layout: &MenuLayout,
        color: gpui::Rgba,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let prefix = target.prefix();
        div()
            .id(("item-presets-toggle", target.row))
            .debug_selector(move || format!("{prefix}-presets-toggle"))
            .w(px(35.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .cursor_pointer()
            .when(expanded, |d| d.bg(gpui::rgba(0x00000018)))
            .hover(|d| d.bg(gpui::rgba(0x00000018)))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                let Some(menu) = &mut this.context_menu else {
                    return;
                };
                let current = menu.presets.as_mut().filter(|panel| panel.target == target);
                if *over {
                    if current.is_none() {
                        this.delay_presets(Some(target), cx);
                    } else {
                        menu.hover = None;
                    }
                } else {
                    if let Some(panel) = current {
                        panel.opened_by_hover = false;
                    }
                    // The other arrow may already own the new hover timer.
                    if menu
                        .hover
                        .as_ref()
                        .is_some_and(|timer| timer.target == Some(target))
                    {
                        menu.hover = None;
                        if menu.presets.is_some() {
                            this.delay_presets(None, cx);
                        }
                    }
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let Some(menu) = &mut this.context_menu else {
                    return;
                };
                menu.hover = None;
                if menu
                    .presets
                    .as_ref()
                    .is_some_and(|p| p.target == target && !p.opened_by_hover)
                {
                    menu.presets = None;
                    cx.notify();
                } else {
                    this.open_presets(target, false, false, cx);
                }
            }))
            .child(div().h(px(16.)).w(px(1.)).bg(color.opacity(0.4)))
            .child(
                svg()
                    .ml(px(10.))
                    .size(px(14.))
                    .text_color(color)
                    .path(if layout.stacked {
                        "icons/chevron-down.svg"
                    } else {
                        "icons/chevron-right.svg"
                    })
                    .when(layout.left, |icon| {
                        icon.with_transformation(gpui::Transformation::rotate(gpui::radians(
                            std::f32::consts::PI,
                        )))
                    }),
            )
    }

    pub(super) fn render_presets(
        panel: &ItemPresets,
        layout: &MenuLayout,
        row_height: Pixels,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = panel.target;
        let kind = target.kind;
        let prefix = target.prefix();
        let (icon, tint) = match kind {
            NewItem::Folder => ("icons/folder.svg", gpui::rgb(0xffbf35)),
            NewItem::Text => ("icons/file.svg", t.c("accent.fg")),
        };
        let default = cx
            .try_global::<crate::settings::SharedPreferences>()
            .map(|p| p.0.read(cx).value.naming.get(kind).pattern(kind).to_owned())
            .unwrap_or_else(|| kind.standard().into());
        menu_panel(layout.panel, t)
            .id(("item-presets", target.row))
            .debug_selector(move || format!("{prefix}-presets"))
            .when(!layout.stacked, |d| d.mt(row_height * target.row as f32))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if let Some(menu) = &mut this.context_menu {
                    menu.hover = None;
                    if menu.active != target.row {
                        menu.active = target.row;
                        cx.notify();
                    }
                }
            }))
            .when(panel.rows().is_empty(), |d| {
                d.child(div().p(px(8.)).text_color(t.c("text.muted")).child(
                    if panel.rows.is_some() {
                        "使用できる候補がありません"
                    } else {
                        "候補を確認中…"
                    },
                ))
            })
            .children(panel.rows().iter().enumerate().map(|(ix, (preset, name))| {
                let active = Some(ix) == panel.active;
                let tip = name.clone();
                div()
                    .id(("item-preset", ix))
                    .debug_selector(move || format!("{prefix}-preset-{ix}"))
                    .h(PRESET_ROW)
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .gap(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(t.c(if active {
                        "menu.highlight.fg"
                    } else {
                        "text.primary"
                    }))
                    .when(active, |d| d.bg(t.c("menu.highlight.bg")))
                    .child(svg().path(icon).size(px(16.)).flex_shrink_0().text_color(
                        if active && kind == NewItem::Text {
                            t.c("menu.highlight.fg")
                        } else {
                            tint
                        },
                    ))
                    .child(match (kind, name.strip_suffix(".txt")) {
                        // Keep the extension visible even when a long parent name is clipped.
                        (NewItem::Text, Some(stem)) => div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().min_w_0().truncate().child(stem.to_owned()))
                            .child(div().flex_shrink_0().child(".txt")),
                        _ => div().flex_1().min_w_0().truncate().child(name.clone()),
                    })
                    .when(preset.pattern(kind) == default, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(t.c(if active {
                                    "menu.highlight.kbd"
                                } else {
                                    "text.muted"
                                }))
                                .child("✓ 既定"),
                        )
                    })
                    .when(name.chars().count() > 13, |d| {
                        d.tooltip(move |_, cx| {
                            cx.new(|_| Tip {
                                text: tip.clone(),
                                theme: t,
                            })
                            .into()
                        })
                    })
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(panel) =
                            this.context_menu.as_mut().and_then(|m| m.presets.as_mut())
                            && panel.active != Some(ix)
                        {
                            panel.active = Some(ix);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, w, cx| this.choose_preset(ix, w, cx)))
            }))
            .into_any_element()
    }
}
