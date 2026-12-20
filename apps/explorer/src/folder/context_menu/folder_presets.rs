use super::*;
use crate::naming::Preset;
use std::time::Duration;

const PANEL: Pixels = px(255.);
const GAP: Pixels = px(3.);
const MAIN: Pixels = px(300.);

pub(super) struct MenuLayout {
    pub position: Point<Pixels>,
    pub main: Pixels,
    pub left: bool,
    pub stacked: bool,
}

impl MenuLayout {
    pub fn new(menu: &ContextMenu, width: Pixels, split: bool) -> Self {
        let mut position = menu.position;
        let main = if menu.place.is_some() {
            px(160.)
        } else {
            MAIN.min(width)
        };
        let stacked = split && width < MAIN + PANEL + GAP + px(16.);
        let mut left = false;
        if split && !stacked {
            // Reserve room before opening, so the arrow stays under the pointer.
            let limit = width - MAIN - GAP - PANEL - px(8.);
            left = position.x > limit && position.x >= PANEL + GAP + px(8.);
            position.x = if left {
                position.x.min(width - MAIN - px(8.))
            } else {
                position.x.min(limit)
            };
            if left && menu.presets.is_some() {
                position.x -= PANEL + GAP;
            }
        }
        Self {
            position,
            main,
            left,
            stacked,
        }
    }
}

#[derive(Clone)]
pub(super) struct FolderPresets {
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

impl FolderPresets {
    pub fn rows(&self) -> &[(Preset, String)] {
        self.rows.as_deref().unwrap_or_default()
    }
}

impl FolderView {
    pub(super) fn open_presets(&mut self, keyboard: bool, hover: bool, cx: &mut Context<Self>) {
        let Some(parent) = self.path().map(Path::to_owned) else {
            return;
        };
        if self.is_archive() || self.descendants.selected.is_some() {
            return;
        }
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        if menu.item.is_some() || menu.place.is_some() {
            return;
        }
        menu.hover = None;
        menu.active = 0;
        if let Some(panel) = &mut menu.presets {
            if keyboard {
                panel.active = Some(0);
            }
            panel.opened_by_hover = hover;
            cx.notify();
            return;
        }
        let cancel = CancelToken::new();
        let request = cancel.clone();
        let generation = self.cancel.clone();
        let worker = cx.background_executor().spawn(async move {
            name_operations::folder_previews(&parent, || {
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
                {
                    panel.rows = Some(rows.into());
                    panel.pending = None;
                    cx.notify();
                }
            });
        });
        menu.presets = Some(FolderPresets {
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
        w.focus(&self.focus, cx);
        self.create_and_edit(
            move |parent| name_operations::create_previewed_folder(parent, &name),
            cx,
        );
        cx.notify();
    }

    // Give the pointer time to cross the main menu diagonally to a left-hand panel.
    pub(super) fn delay_presets(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(if open { 220 } else { 350 }));
        menu.hover = Some(Rc::new(cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                if open {
                    view.open_presets(false, true, cx);
                } else if let Some(menu) = &mut view.context_menu {
                    menu.presets = None;
                    menu.hover = None;
                    cx.notify();
                }
            });
        })));
    }

    pub(super) fn preset_arrow(
        layout: &MenuLayout,
        color: gpui::Rgba,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id("folder-presets-toggle")
            .debug_selector(|| "folder-presets-toggle".into())
            .w(px(35.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .cursor_pointer()
            .when(expanded, |d| d.bg(gpui::rgba(0x00000018)))
            .hover(|d| d.bg(gpui::rgba(0x00000018)))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                let Some(menu) = &mut this.context_menu else {
                    return;
                };
                if !*over {
                    menu.hover = None;
                    if let Some(panel) = &mut menu.presets {
                        panel.opened_by_hover = false;
                    }
                } else if menu.presets.is_none() {
                    this.delay_presets(true, cx);
                }
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                let Some(menu) = &mut this.context_menu else {
                    return;
                };
                menu.hover = None;
                if menu.presets.as_ref().is_some_and(|p| !p.opened_by_hover) {
                    menu.presets = None;
                    cx.notify();
                } else {
                    this.open_presets(false, false, cx);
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
        panel: &FolderPresets,
        layout: &MenuLayout,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let default = cx
            .try_global::<crate::settings::SharedPreferences>()
            .map(|p| {
                p.0.read(cx)
                    .value
                    .naming
                    .folders
                    .pattern(NewItem::Folder)
                    .to_owned()
            })
            .unwrap_or_else(|| NewItem::Folder.standard().into());
        let width = if layout.stacked { layout.main } else { PANEL };
        menu_panel(width, t)
            .id("folder-presets")
            .debug_selector(|| "folder-presets".into())
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                if let Some(menu) = &mut this.context_menu {
                    menu.hover = None;
                    if menu.active != 0 {
                        menu.active = 0;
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
                    .id(("folder-preset", ix))
                    .debug_selector(move || format!("folder-preset-{ix}"))
                    .h(px(33.))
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
                    .child(
                        svg()
                            .path("icons/folder.svg")
                            .size(px(16.))
                            .flex_shrink_0()
                            .text_color(gpui::rgb(0xffbf35)),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .when(preset.pattern(NewItem::Folder) == default, |d| {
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
                        {
                            if panel.active != Some(ix) {
                                panel.active = Some(ix);
                                cx.notify();
                            }
                        }
                    }))
                    .on_click(cx.listener(move |this, _, w, cx| this.choose_preset(ix, w, cx)))
            }))
            .into_any_element()
    }
}
