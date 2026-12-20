use super::name_operations::{self, NewItem};
use super::*;

/// Where an inline rename is hosted: the file list row, or the inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RenamePlacement {
    List,
    Inspector,
}

/// Inline filename editor. New folders and text documents are created first with a
/// default name and then land here, so every name edit is a rename of an existing item.
pub(super) struct NameEditor {
    pub(super) input: Entity<TextInput>,
    target: PathBuf,
    origin: Location,
    pub(super) error: Option<String>,
    pub(super) pending: bool,
    pub(super) placement: RenamePlacement,
    _blur: Option<gpui::Subscription>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::EntityInputHandler;

    fn editor_window(cx: &mut gpui::TestAppContext) -> gpui::WindowHandle<FolderView> {
        cx.background_executor.allow_parking();
        let window = cx.add_window(|window, cx| {
            let icons = cx.new(ShellIcons::new);
            FolderView::new(Location::Home, ThemeMode::Light, icons, window, cx)
        });
        window
            .update(cx, |view, window, cx| {
                window.activate_window();
                // Only model entries: accidental submit/delete during the regression tests
                // cannot touch repository files or an existing user directory.
                let directory = std::env::temp_dir()
                    .join(format!("skylis-editor-model-{}", std::process::id()));
                let target = directory.join("original.txt");
                view.history = History::new(Location::Folder(directory.clone()));
                view._wsl_task = None;
                view.grouped = false;
                view.pane = false;
                view.entries = ["original.txt", "other.txt"]
                    .into_iter()
                    .map(|name| {
                        Entry::virtual_entry(
                            name.into(),
                            directory.join(name),
                            EntryKind::File,
                            Some(1),
                            None,
                        )
                    })
                    .collect();
                view.rebuild_visible(Some(&target));
                view.begin_rename(target, window, cx);
            })
            .unwrap();
        window
    }

    #[gpui::test]
    fn composition_blocks_submit_cancel_and_blur_commit(cx: &mut gpui::TestAppContext) {
        let window = editor_window(cx);
        window
            .update(cx, |view, window, cx| {
                let input = view.name_editor.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(
                        Some(0..8),
                        "日本語",
                        Some(3..3),
                        window,
                        cx,
                    );
                });
                view.submit_name(window, cx);
                view.cancel_name_edit(window, cx);
                assert!(
                    view.name_editor
                        .as_ref()
                        .is_some_and(|editor| !editor.pending)
                );
                window.focus(&view.search.focus_handle(cx), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                let input = view.name_editor.as_ref().unwrap().input.clone();
                assert!(!view.name_editor.as_ref().unwrap().pending);
                assert!(input.read(cx).is_composing());
                input.update(cx, |input, cx| input.unmark_text(window, cx));
                view.cancel_name_edit(window, cx);
                assert!(view.name_editor.is_none());
                assert!(view.focus.is_focused(window));
            })
            .unwrap();
    }

    #[gpui::test]
    fn delete_edits_text_and_permanent_delete_does_not_escape_the_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            crate::search::bind_keys(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("delete", DeleteFiles, Some("Explorer")),
                gpui::KeyBinding::new("shift-delete", DeletePermanently, Some("Explorer")),
            ]);
        });
        let window = editor_window(cx);
        window
            .update(cx, |view, window, cx| {
                view.name_editor
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |input, cx| {
                        input.set_text("remove this text.txt".into(), true, window, cx)
                    });
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.simulate_keystrokes(window.into(), "delete");
        cx.simulate_keystrokes(window.into(), "shift-delete");
        window
            .update(cx, |view, _, cx| {
                let editor = view.name_editor.as_ref().unwrap();
                assert_eq!(editor.input.read(cx).content.as_ref(), "");
                assert!(!editor.pending);
                assert_eq!(view.selected_entry().unwrap().name, "original.txt");
                assert!(view.notice.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn replacing_an_editor_does_not_submit_the_new_editor_on_old_blur(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = editor_window(cx);
        window
            .update(cx, |view, window, cx| {
                view.name_editor
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |input, cx| {
                        input.set_text("../invalid".into(), false, window, cx)
                    });
                let other = view.path().unwrap().join("other.txt");
                view.begin_rename(other, window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                let editor = view.name_editor.as_ref().unwrap();
                assert_eq!(editor.target.file_name().unwrap(), "other.txt");
                assert!(!editor.pending);
                assert!(editor.error.is_none());
                assert!(editor.input.focus_handle(cx).is_focused(window));
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_folder_is_created_first_and_then_renamed_inline(cx: &mut gpui::TestAppContext) {
        cx.background_executor.allow_parking();
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("skylis-new-inline-{}-{unique}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("existing.txt"), "").unwrap();
        let created = directory.join("新しいフォルダー");
        let window = cx.add_window(|window, cx| {
            let icons = cx.new(ShellIcons::new);
            FolderView::new(Location::Home, ThemeMode::Light, icons, window, cx)
        });
        window
            .update(cx, |view, window, cx| {
                window.activate_window();
                view._wsl_task = None;
                view.navigate(Location::Folder(directory.clone()), window, cx);
            })
            .unwrap();
        let wait_until = |cx: &mut gpui::TestAppContext, done: &dyn Fn(&FolderView) -> bool| {
            for _ in 0..200 {
                cx.run_until_parked();
                if window.read_with(cx, |view, _| done(view)).unwrap() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("condition not reached");
        };
        wait_until(cx, &|view| !view.loading);
        window
            .update(cx, |view, _, cx| {
                view.create_new_item(NewItem::Folder, cx);
            })
            .unwrap();
        wait_until(cx, &|view| view.name_editor.is_some());
        assert!(created.is_dir(), "the folder exists before it is named");
        window
            .update(cx, |view, window, cx| {
                let editor = view.name_editor.as_ref().unwrap();
                assert_eq!(editor.target, created);
                assert!(editor.input.focus_handle(cx).is_focused(window));
                assert_eq!(editor.input.read(cx).content.as_ref(), "新しいフォルダー");
                assert_eq!(view.selected_entry().unwrap().path, created);
                editor.input.update(cx, |input, cx| {
                    input.set_text("named".into(), false, window, cx)
                });
                view.submit_name(window, cx);
            })
            .unwrap();
        wait_until(cx, &|view| view.name_editor.is_none() && !view.loading);
        assert!(directory.join("named").is_dir());
        assert!(!created.exists());
        window
            .update(cx, |view, _, cx| {
                // Cancelling keeps the created item under its default name.
                view.create_new_item(NewItem::Text, cx);
            })
            .unwrap();
        wait_until(cx, &|view| view.name_editor.is_some());
        window
            .update(cx, |view, window, cx| view.cancel_name_edit(window, cx))
            .unwrap();
        assert!(directory.join("新しいテキスト ドキュメント.txt").is_file());
        std::fs::remove_dir_all(directory).unwrap();
    }

    struct HostedEditor(Entity<FolderView>);
    impl Render for HostedEditor {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn migrated_editor_ignores_old_window_blur_and_commits_on_new_window_blur(
        cx: &mut gpui::TestAppContext,
    ) {
        let source = editor_window(cx);
        cx.update_window(source.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        let folder = source
            .update(cx, |view, window, cx| {
                view.name_editor
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |input, cx| {
                        // Validation fails before any filesystem operation can be dispatched.
                        input.set_text("../invalid".into(), false, window, cx);
                    });
                cx.entity()
            })
            .unwrap();
        cx.run_until_parked();
        let hosted = folder.clone();
        let target = cx.add_window(move |window, cx| {
            window.activate_window();
            hosted.update(cx, |view, cx| {
                view.attach_window(window, cx);
                window.focus(&view.focus_handle(cx), cx);
            });
            HostedEditor(hosted)
        });
        cx.update_window(target.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
        source
            .update(cx, |view, window, cx| {
                window.focus(&view.search.focus_handle(cx), cx);
            })
            .unwrap();
        cx.update_window(source.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
        target
            .update(cx, |host, window, cx| {
                host.0.update(cx, |view, cx| {
                    let editor = view.name_editor.as_ref().unwrap();
                    assert!(
                        editor.error.is_none(),
                        "old host must not submit the moved draft"
                    );
                    assert_eq!(editor.input.read(cx).content.as_ref(), "../invalid");
                    window.focus(&view.search.focus_handle(cx), cx);
                });
            })
            .unwrap();
        cx.update_window(target.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
        target
            .update(cx, |host, window, cx| {
                host.0.update(cx, |view, cx| {
                    let editor = view.name_editor.as_ref().unwrap();
                    assert!(
                        editor.error.is_some(),
                        "blur in the new host still commits/validates"
                    );
                    assert!(!editor.pending);
                    assert!(editor.input.focus_handle(cx).is_focused(window));
                });
            })
            .unwrap();
    }
}

impl FolderView {
    pub(super) fn inline_name_target(&self) -> Option<&Path> {
        Some(&self.name_editor.as_ref()?.target)
    }

    pub(super) fn render_inline_name(
        &self,
        path: &Path,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.inline_name_target() != Some(path) {
            return None;
        }
        let editor = self.name_editor.as_ref()?;
        if editor.placement != RenamePlacement::List {
            return None;
        }
        editor.input.update(cx, |input, _| input.theme = t);
        Some(
            div()
                .id("inline-name-editor")
                .debug_selector(|| "inline-name-editor".into())
                .flex_1()
                .min_w_0()
                .h(px(24.))
                .px(px(4.))
                .border_1()
                .rounded(px(3.))
                .border_color(t.c(if editor.error.is_some() {
                    "danger.fg"
                } else {
                    "accent.fg"
                }))
                .bg(t.c("surface.canvas"))
                .when(editor.pending, |d| d.opacity(0.65))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _, cx| cx.stop_propagation()),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|_, _, _, cx| cx.stop_propagation()),
                )
                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                .on_action(cx.listener(|this, _: &OpenSelected, w, cx| {
                    this.submit_name(w, cx);
                    cx.stop_propagation();
                }))
                .on_action(cx.listener(|this, _: &ClearSearch, w, cx| {
                    this.cancel_name_edit(w, cx);
                    cx.stop_propagation();
                }))
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, w, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" => this.submit_name(w, cx),
                        "escape" => this.cancel_name_edit(w, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(editor.input.clone())
                .into_any_element(),
        )
    }

    pub(super) fn inspector_name_editor(&self, path: &Path) -> Option<&NameEditor> {
        self.name_editor.as_ref().filter(|editor| {
            editor.placement == RenamePlacement::Inspector && editor.target == path
        })
    }

    pub(super) fn render_inspector_name_editor(
        &self,
        path: &Path,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let editor = self.inspector_name_editor(path)?;
        editor.input.update(cx, |input, _| input.theme = t);
        let error = editor.error.clone();
        let pending = editor.pending;
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .when(pending, |d| d.opacity(0.65))
                .child(
                    div()
                        .id("inspector-rename-editor")
                        .debug_selector(|| "inspector-rename-editor".into())
                        .bg(t.c("surface.field-focus"))
                        .border_1()
                        .border_color(t.c(if error.is_some() {
                            "danger.fg"
                        } else {
                            "accent.fg"
                        }))
                        .rounded(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| cx.stop_propagation()),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|_, _, _, cx| cx.stop_propagation()),
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                        .on_action(cx.listener(|this, _: &OpenSelected, w, cx| {
                            this.submit_name(w, cx);
                            cx.stop_propagation();
                        }))
                        .on_action(cx.listener(|this, _: &ClearSearch, w, cx| {
                            this.cancel_name_edit(w, cx);
                            cx.stop_propagation();
                        }))
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, w, cx| {
                            match event.keystroke.key.as_str() {
                                "enter" => this.submit_name(w, cx),
                                "escape" => this.cancel_name_edit(w, cx),
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        .child(editor.input.clone()),
                )
                .when_some(error, |d, error| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("danger.fg"))
                            .child(error),
                    )
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .justify_end()
                        .child(
                            div()
                                .id("inspector-rename-cancel")
                                .debug_selector(|| "inspector-rename-cancel".into())
                                .h(px(24.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .bg(t.c("button.bg"))
                                .border_1()
                                .border_color(t.c("button.border"))
                                .text_size(px(11.))
                                .text_color(t.c("text.primary"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("button.hover.bg")))
                                .child("キャンセル")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, w, cx| {
                                        cx.stop_propagation();
                                        this.cancel_name_edit(w, cx);
                                    }),
                                )
                                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation())),
                        )
                        .child(
                            div()
                                .id("inspector-rename-save")
                                .debug_selector(|| "inspector-rename-save".into())
                                .h(px(24.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .bg(t.c("button.primary.bg"))
                                .text_size(px(11.))
                                .text_color(t.c("text.on-accent"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("button.primary.hover.bg")))
                                .child("保存")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, w, cx| {
                                        cx.stop_propagation();
                                        this.submit_name(w, cx);
                                    }),
                                )
                                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation())),
                        ),
                )
                .into_any_element(),
        )
    }

    fn cancel_name_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .name_editor
            .as_ref()
            .is_some_and(|editor| editor.pending || editor.input.read(cx).is_composing())
        {
            return;
        }
        self.name_editor = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn begin_rename(
        &mut self,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_rename_with_placement(target, RenamePlacement::List, window, cx);
    }

    pub(super) fn begin_inspector_rename(
        &mut self,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_rename_with_placement(target, RenamePlacement::Inspector, window, cx);
    }

    fn begin_rename_with_placement(
        &mut self,
        target: PathBuf,
        placement: RenamePlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.descendants.selected.is_some() || self.path().is_none() {
            return;
        }
        if self
            .name_editor
            .as_ref()
            .is_some_and(|editor| editor.pending)
        {
            return;
        }
        let Some(ix) = self
            .visible
            .iter()
            .position(|&i| self.entries[i].path == target)
        else {
            return;
        };
        let name = target
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.cancel_scroll_motion();
        self.context_menu = None;
        self.select(ix, cx);
        if placement == RenamePlacement::List {
            self.scroll_to_entry(ix, ScrollStrategy::Center);
        }
        let input = cx.new(TextInput::new);
        input.update(cx, |input, cx| input.set_text(name, true, window, cx));
        if !self.entries[self.visible[ix]].is_dir_like() {
            input.update(cx, |input, cx| input.select_filename_stem(cx));
        }
        window.focus(&input.focus_handle(cx), cx);
        self.name_editor = Some(NameEditor {
            input,
            target,
            origin: self.history.current().clone(),
            error: None,
            pending: false,
            placement,
            _blur: None,
        });
        self.attach_name_editor_window(window, cx);
        cx.notify();
    }

    pub(super) fn new_item_pattern(kind: NewItem, cx: &App) -> String {
        cx.try_global::<crate::settings::SharedPreferences>()
            .map(|p| p.0.read(cx).value.naming.get(kind).pattern(kind).to_owned())
            .unwrap_or_else(|| kind.standard().into())
    }

    /// Explorer-style creation: a worker creates the item under the first free default
    /// name, the folder reloads with it selected, and its name opens for inline editing.
    /// Cancelling that edit keeps the item under its default name.
    pub(super) fn create_new_item(&mut self, kind: NewItem, cx: &mut Context<Self>) {
        let pattern = Self::new_item_pattern(kind, cx);
        self.create_and_edit(
            move |parent| name_operations::create_from_pattern(parent, kind, &pattern),
            cx,
        );
    }

    pub(super) fn create_and_edit(
        &mut self,
        create: impl FnOnce(&Path) -> Result<PathBuf, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.descendants.selected.is_some() {
            return;
        }
        let Some(parent) = self.path().map(Path::to_path_buf) else {
            return;
        };
        // An open draft commits on blur; creating meanwhile would race its reload.
        if self.name_editor.is_some() {
            return;
        }
        self.context_menu = None;
        let origin = self.history.current().clone();
        let generation = self.cancel.clone();
        let worker = cx
            .background_executor()
            .spawn(async move { create(&parent) });
        cx.spawn(async move |view, cx| {
            let result = worker.await;
            let _ = Self::with_owner(&view, cx, |view, _, cx| {
                if generation.is_cancelled() || *view.history.current() != origin {
                    return;
                }
                match result {
                    Ok(path) => {
                        if view.name_editor.is_some() {
                            // Never discard a rename started meanwhile; the watcher still
                            // lists the new item under its default name.
                            return;
                        }
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                        view.load(origin, name.clone(), cx);
                        // On macOS a custom template can produce a hidden dotfile. Keep
                        // just that item visible for inline editing until the next load.
                        view.launch_reveal = name.filter(|name| name.starts_with('.'));
                        view.pending_rename = Some(path);
                    }
                    Err(error) => view.notice = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Called after each listing batch: opens the inline editor once the item is listed.
    pub(super) fn begin_pending_rename(&mut self, cx: &mut Context<Self>) {
        let Some(path) = &self.pending_rename else {
            return;
        };
        if !self.visible.iter().any(|&i| &self.entries[i].path == path) {
            return;
        }
        let path = self.pending_rename.take().unwrap();
        // Listing events arrive without a window; open the editor through the owner.
        cx.spawn(async move |view, cx| {
            let _ = Self::with_owner(&view, cx, |view, window, cx| {
                if view.name_editor.is_none()
                    && !view.input_focused(window, cx)
                    && (view.focus.contains_focused(window, cx) || view.focus.is_focused(window))
                {
                    view.begin_rename(path, window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn attach_name_editor_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.name_editor else {
            return;
        };
        editor._blur = None;
        let input_id = editor.input.entity_id();
        let owner = window.window_handle();
        editor._blur = Some(cx.on_blur(
            &editor.input.focus_handle(cx),
            window,
            move |this, window, cx| {
                // A callback already queued by the previous host must not submit a
                // migrated draft or a newer editor when that old window changes focus.
                if this.owner_window != owner
                    || window.window_handle() != owner
                    || this
                        .name_editor
                        .as_ref()
                        .is_none_or(|editor| editor.input.entity_id() != input_id)
                {
                    return;
                }
                this.submit_name(window, cx);
            },
        ));
    }

    pub(super) fn rename_selected(
        &mut self,
        _: &RenameSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.input_focused(window, cx) || self.multi_selection.len() > 1 {
            return;
        }
        if let Some(entry) = self.selected_entry() {
            self.begin_rename(entry.path.clone(), window, cx);
        }
    }

    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.name_editor else {
            return;
        };
        if editor.pending || editor.input.read(cx).is_composing() {
            return;
        }
        let name = editor.input.read(cx).content.to_string();
        if let Err(error) = name_operations::validate_name(&name) {
            editor.error = Some(error);
            window.focus(&editor.input.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        editor.pending = true;
        let target = editor.target.clone();
        let origin = editor.origin.clone();
        let editor_id = editor.input.entity_id();
        let worker = cx
            .background_executor()
            .spawn(async move { name_operations::rename(&target, &name) });
        cx.spawn(async move |view, cx| {
            let result = worker.await;
            let _ = Self::with_owner(&view, cx, |view, window, cx| {
                if *view.history.current() != origin {
                    return;
                }
                if view
                    .name_editor
                    .as_ref()
                    .is_none_or(|editor| editor.input.entity_id() != editor_id)
                {
                    return;
                }
                match result {
                    Ok(path) => {
                        let editing_focused = view
                            .name_editor
                            .as_ref()
                            .is_some_and(|editor| editor.input.focus_handle(cx).is_focused(window));
                        view.name_editor = None;
                        if editing_focused {
                            window.focus(&view.focus, cx);
                        }
                        view.load(
                            origin,
                            path.file_name().map(|n| n.to_string_lossy().into_owned()),
                            cx,
                        );
                    }
                    Err(error) => {
                        if let Some(editor) = &mut view.name_editor {
                            editor.pending = false;
                            editor.error = Some(error);
                            if view.focus.contains_focused(window, cx) {
                                window.focus(&editor.input.focus_handle(cx), cx);
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
