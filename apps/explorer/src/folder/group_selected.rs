//! The name is a draft until explicit confirmation. In particular, losing focus
//! must never create anything or start a move.
use super::*;
use crate::directory_watch::WorkerLimit;
use crate::file_operations::GroupSelection;
use name_operations::NewItem;
use std::sync::Arc;

#[cfg(test)]
mod tests;

static PREVIEWS: WorkerLimit = WorkerLimit::new(2);

pub(super) struct GroupDialog {
    pub(super) input: Entity<TextInput>,
    count: usize,
    selection: Option<Arc<GroupSelection>>,
    error: Option<String>,
    cancel: CancelToken,
}

impl Drop for GroupDialog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl FolderView {
    pub(super) fn can_group_selected(&self) -> bool {
        let Some(parent) = self.path() else {
            return false;
        };
        crate::directory_watch::validate_path(parent).is_ok()
            && !self.search_active()
            && self.descendants.selected.is_none()
            && self.group_dialog.is_none()
            && self.name_editor.is_none()
            && self.archive_dialog.is_none()
            && self.multi_selection.len() > 1
            && self
                .selected_entry()
                .is_some_and(|entry| self.multi_selection.contains(&entry.path))
            && self
                .multi_selection
                .iter()
                .all(|path| path.parent() == Some(parent))
    }

    pub(super) fn begin_group_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_group_selected() {
            return;
        }
        let parent = self.path().unwrap().to_owned();
        let paths = self.selected_paths();
        if paths.len() != self.multi_selection.len() {
            return;
        }
        let Some(slot) = PREVIEWS.try_acquire() else {
            self.notice = Some("ほかの項目を確認中です。少し待ってからやり直してください".into());
            cx.notify();
            return;
        };
        let pattern = Self::new_item_pattern(NewItem::Folder, cx);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.placeholder = "新しいフォルダー名".into();
            input
        });
        window.focus(&input.focus_handle(cx), cx);
        let cancel = CancelToken::new();
        self.group_dialog = Some(GroupDialog {
            input,
            count: paths.len(),
            selection: None,
            error: None,
            cancel: cancel.clone(),
        });
        cx.notify();

        let request = cancel.clone();
        let worker = cx.background_executor().spawn(async move {
            let _slot = slot;
            let cancelled = || request.is_cancelled();
            GroupSelection::capture(parent.clone(), paths, cancelled).map(|selection| {
                let name = name_operations::preview_name(
                    &parent,
                    NewItem::Folder,
                    &pattern,
                    chrono::Local::now().naive_local(),
                    cancelled,
                );
                (name, selection)
            })
        });
        cx.spawn(async move |view, cx| {
            let result = worker.await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = Self::with_owner(&view, cx, |view, window, cx| {
                let Some(dialog) = &mut view.group_dialog else {
                    return;
                };
                match result {
                    Ok((name, selection)) => {
                        dialog.selection = Some(Arc::new(selection));
                        if let Some(name) = name {
                            dialog.input.update(cx, |input, cx| {
                                if input.content.is_empty() && !input.is_composing() {
                                    input.set_text(name, true, window, cx);
                                }
                            });
                        }
                    }
                    Err(error) => dialog.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .group_dialog
            .as_ref()
            .is_some_and(|d| !d.input.read(cx).is_composing())
        {
            self.group_dialog = None;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn submit_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.group_dialog else {
            return;
        };
        let Some(selection) = dialog.selection.clone() else {
            return;
        };
        let input = dialog.input.read(cx);
        if input.is_composing() {
            return;
        }
        let name = input.content.to_string();
        let result = self.operations.update(cx, |center, cx| {
            center.group_selected(selection.clone(), &name, window, cx)
        });
        match result {
            Err(error) => {
                dialog.error = Some(error);
                window.focus(&dialog.input.focus_handle(cx), cx);
            }
            Ok(receiver) => {
                self.group_dialog = None;
                window.focus(&self.focus, cx);
                self.notice = Some("選択項目を移動しています…".into());
                self.observe_mutation_result(
                    selection.paths().to_vec(),
                    receiver,
                    "選択項目を新しいフォルダーにまとめました",
                    Some(name),
                    cx,
                );
            }
        }
        cx.notify();
    }
}

impl GroupDialog {
    pub(super) fn render(&self, t: Theme, cx: &mut Context<FolderView>) -> AnyElement {
        self.input.update(cx, |input, _| input.theme = t);
        let ready = self.selection.is_some();
        let panel = div()
            .w_full()
            .max_w(px(440.))
            .p(px(20.))
            .rounded(px(8.))
            .bg(t.c("surface.raised"))
            .border_1()
            .border_color(t.c("border.subtle"))
            .shadow_md()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(format!("{} 項目を新しいフォルダーにまとめる", self.count))
            .child(
                div()
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .bg(t.c("surface.field"))
                    .border_1()
                    .border_color(t.c("border.subtle"))
                    .child(self.input.clone()),
            )
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("danger.fg"))
                        .child(error),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("group-cancel")
                            .cursor_pointer()
                            .rounded(px(5.))
                            .px(px(10.))
                            .py(px(6.))
                            .hover(|s| s.bg(t.c("state.hover")))
                            .child("キャンセル")
                            .on_click(cx.listener(|this, _, w, cx| this.cancel_group(w, cx))),
                    )
                    .when(ready, |d| {
                        d.child(
                            div()
                                .id("group-submit")
                                .cursor_pointer()
                                .rounded(px(5.))
                                .px(px(12.))
                                .py(px(6.))
                                .bg(t.c("accent.soft"))
                                .text_color(t.c("accent.fg"))
                                .child("作成して移動")
                                .on_click(cx.listener(|this, _, w, cx| this.submit_group(w, cx))),
                        )
                    })
                    .when(!ready && self.error.is_none(), |d| d.child("確認中…")),
            );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(t.c("surface.canvas").opacity(0.75))
            .on_action(|_: &EditAddress, _, cx| cx.stop_propagation())
            .on_action(|_: &FocusSearch, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &OpenSelected, w, cx| {
                this.submit_group(w, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &ClearSearch, w, cx| {
                this.cancel_group(w, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, w, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.submit_group(w, cx),
                    "escape" => this.cancel_group(w, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(panel)
            .into_any_element()
    }
}
