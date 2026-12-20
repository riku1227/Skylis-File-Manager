use super::name_operations::NewItem;
use super::*;
use gpui::{KeyDownEvent, Point, anchored, deferred};

#[derive(Clone)]
pub(super) struct ContextMenu {
    position: Point<Pixels>,
    item: Option<usize>,
    target: Option<PathBuf>,
    place: Option<Location>,
    /// Volume mount ID captured when the place context menu opened so a medium swap
    /// while the menu is open can never eject the newly mounted volume.
    place_volume_id: Option<platform::VolumeId>,
    active: usize,
    // Stable for the lifetime of this menu, even while preferences change in another window.
    naming: Option<std::sync::Arc<crate::naming::Templates>>,
    choosing: Option<NewItem>,
}

impl ContextMenu {
    fn naming_snapshot(cx: &App) -> Option<std::sync::Arc<crate::naming::Templates>> {
        let prefs = cx.try_global::<crate::settings::SharedPreferences>()?;
        let naming = &prefs.0.read(cx).value.naming;
        (naming.folders.items.len() > 1 || naming.text.items.len() > 1)
            .then(|| std::sync::Arc::new(naming.clone()))
    }

    fn template_choices(&self) -> Option<&crate::naming::Choices> {
        Some(self.naming.as_ref()?.get(self.choosing?))
    }
}
#[derive(Clone, Copy)]
pub(super) enum Command {
    Open,
    NewTab,
    NewWindow,
    Preview,
    Copy,
    Cut,
    Paste,
    Rename,
    Delete,
    Extract,
    ExtractAll,
    CompressZip,
    Compress7z,
    OpenExternal,
    Properties,
    NewFolder,
    NewText,
    Templates(Option<NewItem>),
    CreateWith(usize),
    Pin,
    CopyPath,
    Refresh,
    Shell,
    Reveal,
    Share,
    Services,
    Eject,
}

pub(crate) fn bind_keys(cx: &mut App) {
    // Let the popup's keyboard handler own these keys instead of the file list.
    cx.bind_keys(
        [
            "up",
            "down",
            "left",
            "right",
            "home",
            "end",
            "enter",
            "space",
            "escape",
            "tab",
            "shift-tab",
            "backspace",
            "alt-left",
            "alt-right",
            "alt-up",
            "f5",
            "ctrl-r",
        ]
        .map(|key| gpui::KeyBinding::new(key, gpui::NoAction, Some("PlaceContextMenu"))),
    );
}

impl FolderView {
    pub(super) fn place_context_menu_open(&self) -> bool {
        self.context_menu
            .as_ref()
            .is_some_and(|menu| menu.place.is_some())
    }

    pub(super) fn place_menu_volume_changed(&self) -> bool {
        let Some(menu) = self.context_menu.as_ref() else {
            return false;
        };
        let (Some(Location::Folder(path)), Some(expected_id)) = (&menu.place, menu.place_volume_id)
        else {
            return false;
        };
        !self
            .drives
            .iter()
            .any(|drive| drive.place.path == *path && drive.volume_id == Some(expected_id))
    }

    pub(super) fn place_menu_target(
        target: gpui::Stateful<gpui::Div>,
        location: Location,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        target.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, event: &MouseDownEvent, w, cx| {
                cx.stop_propagation();
                view.close_display_settings(cx);
                view.close_search_filters(cx);
                view.cancel_scroll_motion();
                let place_volume_id = match &location {
                    Location::Folder(path) => view
                        .drives
                        .iter()
                        .find(|drive| drive.place.path == *path)
                        .and_then(|drive| drive.volume_id),
                    _ => None,
                };
                view.context_menu = Some(ContextMenu {
                    position: event.position,
                    item: None,
                    target: None,
                    place: Some(location.clone()),
                    place_volume_id,
                    naming: None,
                    choosing: None,
                    active: 0,
                });
                w.focus(&view.menu_focus, cx);
                cx.notify();
            }),
        )
    }

    pub(super) fn show_properties(
        &mut self,
        _: &ShowProperties,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.descendants.selected.is_some() {
            return;
        }
        if self.path().is_none() || self.input_focused(w, cx) {
            return;
        }
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        match crate::native_shell::properties(paths, w) {
            Ok(receiver) => {
                cx.spawn(async move |view, cx| {
                    if let Ok(Err(error)) = receiver.recv().await {
                        let _ = view.update(cx, |view, cx| {
                            view.notice = Some(error);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Err(error) => self.notice = Some(error),
        }
        cx.notify();
    }
    pub(super) fn copy_path_list(&self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if !paths.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                paths
                    .iter()
                    .map(|p| format!("\"{}\"", p.display()))
                    .collect::<Vec<_>>()
                    .join("\r\n"),
            ));
        }
    }
    pub(super) fn open_context_menu(
        &mut self,
        item: Option<usize>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if item.is_none() && self.descendant_area(event.position) {
            return;
        }
        self.descendants.selected = None;
        self.close_display_settings(cx);
        self.cancel_scroll_motion();
        window.focus(&self.menu_focus, cx);
        if let Some(ix) = item {
            let path = self.entries[self.visible[ix]].path.clone();
            if !self.multi_selection.contains(&path) {
                self.multi_selection.clear();
                self.multi_selection.insert(path);
            }
        } else {
            self.multi_selection.clear();
        }
        self.selected = item;
        self.context_menu = Some(ContextMenu {
            position: event.position,
            target: item.map(|ix| self.entries[self.visible[ix]].path.clone()),
            item,
            place: None,
            naming: if item.is_none() {
                ContextMenu::naming_snapshot(cx)
            } else {
                None
            },
            choosing: None,
            place_volume_id: None,
            active: 0,
        });
        if event.modifiers.shift && cfg!(windows) && self.path().is_some() {
            self.execute_menu(Command::Shell, window, cx);
        }
        cx.notify();
    }
    pub(super) fn keyboard_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.descendants.selected.is_some() {
            return;
        }
        self.close_display_settings(cx);
        if self.input_focused(window, cx) || self.is_home() {
            return;
        }
        self.cancel_scroll_motion();
        self.context_menu = Some(ContextMenu {
            position: self.menu_anchor(),
            target: self.selected_entry().map(|e| e.path.clone()),
            item: self.selected,
            place: None,
            naming: if self.selected.is_none() {
                ContextMenu::naming_snapshot(cx)
            } else {
                None
            },
            choosing: None,
            place_volume_id: None,
            active: 0,
        });
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }
    fn menu_anchor(&self) -> Point<Pixels> {
        let handle = self.scroll.0.borrow();
        let bounds = handle.base_handle.bounds();
        let height = if self.gallery {
            if self.compact { 156. } else { 172. }
        } else if self.compact {
            24.
        } else {
            28.
        };
        let row = self
            .selected
            .and_then(|i| self.entry_rows.get(i).copied())
            .unwrap_or(0);
        let y = (px((row + 1) as f32 * height) + handle.base_handle.offset().y)
            .clamp(px(8.), bounds.size.height.max(px(8.)));
        bounds.origin + gpui::point(px(24.), y)
    }
    fn is_ejectable_place(
        &self,
        location: &Location,
        expected_id: Option<platform::VolumeId>,
    ) -> bool {
        cfg!(target_os = "macos")
            && matches!(location, Location::Folder(path) if self.drives.iter().any(|drive| {
                drive.place.path == *path && drive.ejectable && drive.volume_id == expected_id
            }))
    }

    pub(super) fn menu_commands(&self) -> Vec<(&'static str, Command)> {
        if self.place_context_menu_open() {
            let mut commands = vec![
                ("新しいタブで開く", Command::NewTab),
                ("新しいウィンドウで開く", Command::NewWindow),
            ];
            if self.context_menu.as_ref().is_some_and(|menu| {
                menu.place
                    .as_ref()
                    .is_some_and(|location| self.is_ejectable_place(location, menu.place_volume_id))
            }) {
                commands.push(("取り出し", Command::Eject));
            }
            return commands;
        }
        let mut commands = Vec::new();
        let item = self.context_menu.as_ref().is_some_and(|m| m.item.is_some());
        let single = item && self.multi_selection.len() <= 1;
        let directory = single && self.selected_entry().is_some_and(Entry::is_dir_like);
        if self.is_archive() {
            if directory {
                commands.push(("開く", Command::Open));
            }
            if item {
                commands.push(("選択した項目を解凍…", Command::Extract));
            }
            commands.push(("すべて解凍…", Command::ExtractAll));
            commands.push(("圧縮ファイルを既定のアプリで開く", Command::OpenExternal));
            commands.push(("更新", Command::Refresh));
            return commands;
        }
        if single {
            commands.push(("開く", Command::Open));
            if directory {
                commands.push(("新しいタブで開く", Command::NewTab));
            } else {
                commands.push(("クイックプレビュー", Command::Preview));
            }
        }
        if !item && self.path().is_some() {
            if let Some(choices) = self
                .context_menu
                .as_ref()
                .and_then(ContextMenu::template_choices)
            {
                commands.push(("‹ 戻る", Command::Templates(None)));
                for i in 0..choices.items.len() {
                    commands.push(("", Command::CreateWith(i)));
                }
                return commands;
            }
            commands.push(("新しいフォルダー", Command::NewFolder));
            commands.push(("新しいテキスト ドキュメント", Command::NewText));
            if let Some(naming) = self.context_menu.as_ref().and_then(|m| m.naming.as_ref()) {
                if naming.folders.items.len() > 1 {
                    commands.push((
                        "フォルダーのテンプレート",
                        Command::Templates(Some(NewItem::Folder)),
                    ));
                }
                if naming.text.items.len() > 1 {
                    commands.push((
                        "テキストのテンプレート",
                        Command::Templates(Some(NewItem::Text)),
                    ));
                }
            }
        }
        if item {
            if cfg!(windows) {
                commands.push(("切り取り", Command::Cut));
            }
            commands.push(("コピー", Command::Copy));
        }
        if cfg!(any(windows, target_os = "macos")) && (!item || directory) && self.path().is_some()
        {
            commands.push(("貼り付け", Command::Paste));
        }
        if single {
            commands.push(("名前の変更", Command::Rename));
        }
        if item
            && self.path().is_some()
            && crate::file_operations::supports_delete(crate::file_operations::DeleteKind::Recycle)
        {
            commands.push(("削除", Command::Delete));
        }
        if single
            && self
                .selected_entry()
                .is_some_and(|e| explorer_core::archive::detect_format(&e.path).is_some())
        {
            commands.push(("解凍…", Command::ExtractAll));
            commands.push(("既定のアプリで開く", Command::OpenExternal));
        }
        if item && self.path().is_some() {
            commands.push(("ZIPに圧縮…", Command::CompressZip));
            commands.push(("7zに圧縮…", Command::Compress7z));
        }
        if directory || !item {
            let path = self
                .context_menu
                .as_ref()
                .and_then(|m| m.target.as_deref())
                .or(self.path());
            let pinned = path.is_some_and(|p| self.is_pinned(p));
            commands.push((
                if pinned {
                    "ピン留めを外す"
                } else {
                    "よく使う場所にピン留め"
                },
                Command::Pin,
            ));
        }
        commands.push(("パスをコピー", Command::CopyPath));
        if !item {
            commands.push(("更新", Command::Refresh));
        }
        if cfg!(target_os = "macos") && item {
            if single {
                commands.push(("Finderで表示", Command::Reveal));
            }
            commands.push(("共有…", Command::Share));
            commands.push(("サービス…", Command::Services));
        }
        if cfg!(windows) {
            if item {
                commands.push(("プロパティ", Command::Properties));
            }
            commands.push(("その他のオプションを表示…", Command::Shell));
        }
        commands
    }
    fn execute_menu(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((location, expected_id)) = self
            .context_menu
            .as_ref()
            .and_then(|menu| menu.place.clone().map(|loc| (loc, menu.place_volume_id)))
        {
            if matches!(command, Command::Eject) {
                if !self.is_ejectable_place(&location, expected_id) {
                    self.context_menu = None;
                    window.focus(&self.focus, cx);
                    self.notice = Some(
                        "同じ場所に別のボリュームが接続されたため、取り出しを中止しました".into(),
                    );
                    cx.notify();
                    return;
                }
                let Location::Folder(path) = location else {
                    return;
                };
                let label = self
                    .drives
                    .iter()
                    .find(|drive| drive.place.path == path && drive.volume_id == expected_id)
                    .map(|drive| drive.place.label.clone())
                    .unwrap_or_else(|| path.display().to_string());
                self.context_menu = None;
                window.focus(&self.focus, cx);
                self.eject_volume(path, label, expected_id, cx);
                return;
            }
            let event = match command {
                Command::NewTab => FolderEvent::OpenInTab(location),
                Command::NewWindow => FolderEvent::OpenInWindow(location),
                _ => return,
            };
            self.context_menu = None;
            window.focus(&self.focus, cx);
            cx.emit(event);
            cx.notify();
            return;
        }
        if self.descendants.selected.is_some() {
            return;
        }
        // A stale or directly dispatched command cannot treat virtual members as disk paths.
        if self.is_archive()
            && !matches!(
                command,
                Command::Open
                    | Command::Extract
                    | Command::ExtractAll
                    | Command::OpenExternal
                    | Command::Refresh
            )
        {
            return;
        }
        if let Command::Templates(kind) = command {
            if let Some(menu) = self.context_menu.as_mut() {
                menu.choosing = kind;
                menu.active = usize::from(kind.is_some());
                cx.notify();
            }
            return;
        }
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        window.focus(&self.focus, cx);
        let path = menu
            .target
            .clone()
            .or_else(|| self.path().map(Path::to_path_buf));
        match command {
            Command::Open => {
                if let Some(ix) = menu.target.as_ref().and_then(|path| {
                    self.visible
                        .iter()
                        .position(|&i| &self.entries[i].path == path)
                }) {
                    self.open_entry(ix, window, cx);
                }
            }
            Command::NewTab => {
                if let Some(path) = path {
                    cx.emit(FolderEvent::OpenInTab(Location::Folder(path)));
                }
            }
            Command::NewWindow => (),
            Command::Preview => self.toggle_preview(&QuickPreview, window, cx),
            Command::Copy => self.copy_files(&CopyFiles, window, cx),
            Command::Cut => self.cut_files(&CutFiles, window, cx),
            Command::Paste => {
                if let Some(path) = path {
                    self.paste_into(path, window, cx);
                }
            }
            Command::Rename => {
                if let Some(path) = path {
                    self.begin_rename(path, window, cx);
                }
            }
            Command::Delete => self.delete_selected(&DeleteFiles, window, cx),
            Command::Extract => self.begin_extract(true, window, cx),
            Command::ExtractAll => self.begin_extract(false, window, cx),
            Command::CompressZip => {
                self.begin_compress(explorer_core::archive::ArchiveFormat::Zip, window, cx)
            }
            Command::Compress7z => {
                self.begin_compress(explorer_core::archive::ArchiveFormat::SevenZip, window, cx)
            }
            Command::OpenExternal => self.open_archive_external(cx),
            Command::Properties => self.show_properties(&ShowProperties, window, cx),
            Command::NewFolder => self.create_new_item(NewItem::Folder, cx),
            Command::NewText => self.create_new_item(NewItem::Text, cx),
            Command::Templates(_) => unreachable!(),
            Command::CreateWith(i) => {
                if let Some(kind) = menu.choosing
                    && let Some(item) = menu.template_choices().and_then(|c| c.items.get(i))
                {
                    self.create_named_item(kind, item.pattern.clone(), cx);
                }
            }
            Command::Pin => {
                if let Some(path) = path {
                    self.toggle_pin_path(path, cx);
                }
            }
            Command::Share | Command::Services => {
                #[cfg(target_os = "macos")]
                {
                    let paths = self.selected_paths();
                    let result = if matches!(command, Command::Share) {
                        crate::media::macos_actions::show_share(&paths, window, menu.position)
                    } else {
                        crate::media::macos_actions::show_services(&paths, window, menu.position)
                    };
                    if let Err(error) = result {
                        self.notice = Some(error);
                    }
                }
            }
            Command::Reveal => {
                if let Some(path) = path {
                    std::thread::spawn(move || {
                        let _ = std::process::Command::new("/usr/bin/open")
                            .arg("-R")
                            .arg(path)
                            .status();
                    });
                }
            }
            Command::CopyPath => {
                let paths = if menu.item.is_some() {
                    self.selected_paths()
                } else {
                    path.into_iter().collect()
                };
                self.copy_path_list(&paths, cx);
            }
            Command::Refresh => self.refresh(&Refresh, window, cx),
            Command::Eject => (),
            Command::Shell => {
                let Some(path) = path else {
                    return;
                };
                let request = if menu.item.is_some() {
                    crate::native_shell::show_context_menu(
                        self.selected_paths(),
                        window,
                        menu.position,
                    )
                } else {
                    crate::native_shell::show_background_menu(path, window, menu.position)
                };
                match request {
                    Err(error) => self.notice = Some(error.to_string()),
                    Ok(receiver) => {
                        self._shell_menu = Some(cx.spawn(async move |view, cx| {
                            if let Ok(result) = receiver.recv().await {
                                let _ = view.update(cx, |view, cx| {
                                    match result {
                                        Ok(crate::native_shell::MenuOutcome::Invoked) => view.load(
                                            view.history.current().clone(),
                                            view.selected_name(),
                                            cx,
                                        ),
                                        Err(error) => view.notice = Some(error),
                                        _ => (),
                                    }
                                    cx.notify();
                                });
                            }
                        }));
                    }
                }
            }
        }
        cx.notify();
    }
    pub(super) fn render_context_menu(&self, t: Theme, cx: &mut Context<Self>) -> AnyElement {
        // The ghost draws the commands it had when it closed: the selection they
        // were derived from may already be gone.
        let Some(shown) = self.menu_presence.shown() else {
            return div().into_any_element();
        };
        let (progress, live) = (shown.progress, shown.live);
        let (menu, commands) = shown.content.clone();
        deferred(
            anchored().position(menu.position).snap_to_window().child(
                div()
                    .id("context-menu")
                    .debug_selector(|| "context-menu".into())
                    .occlude()
                    .when(
                        live && (menu.place.is_some() || menu.naming.is_some()),
                        |d| d.key_context("PlaceContextMenu"),
                    )
                    .when(live, |d| d.track_focus(&self.menu_focus))
                    .w(px(if menu.place.is_some() { 160. } else { 300. }))
                    .text_size(px(13.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .bg(t.c("surface.raised"))
                    .border_1()
                    .border_color(t.c("border.subtle"))
                    .shadow_md()
                    .on_mouse_down_out(cx.listener(|this, _, w, cx| {
                        // A ghost is already closed and must not move focus again.
                        if this.context_menu.take().is_some() {
                            w.focus(&this.focus, cx);
                            cx.notify();
                        }
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                        let commands = this.menu_commands();
                        if let Some(menu) = &mut this.context_menu {
                            match event.keystroke.key.as_str() {
                                "escape" | "left" if menu.choosing.is_some() => {
                                    menu.choosing = None;
                                    menu.active = 0;
                                }
                                "escape" | "tab" => {
                                    this.context_menu = None;
                                    w.focus(&this.focus, cx);
                                }
                                "home" => menu.active = 0,
                                "right" => {
                                    if let Some((_, command @ Command::Templates(Some(_)))) =
                                        commands.get(menu.active)
                                    {
                                        this.execute_menu(*command, w, cx);
                                    }
                                }
                                "end" => menu.active = commands.len().saturating_sub(1),
                                "down" => menu.active = (menu.active + 1) % commands.len().max(1),
                                "up" => {
                                    menu.active = (menu.active + commands.len().saturating_sub(1))
                                        % commands.len().max(1)
                                }
                                "enter" | "space" => {
                                    if let Some((_, command)) = commands.get(menu.active) {
                                        this.execute_menu(*command, w, cx);
                                    }
                                }
                                _ => (),
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .children(
                        commands
                            .iter()
                            .copied()
                            .enumerate()
                            .map(|(ix, (label, command))| {
                                let (label, hint) = match command {
                                    Command::CreateWith(i) => {
                                        let choices = menu
                                            .template_choices()
                                            .expect("template choices from this menu");
                                        (
                                            gpui::SharedString::from(choices.items[i].name.clone()),
                                            if choices.default == i { "既定" } else { "" },
                                        )
                                    }
                                    Command::Templates(Some(_)) => (label.into(), "›"),
                                    _ => (label.into(), command.shortcut()),
                                };
                                let separator =
                                    ix > 0 && commands[ix - 1].1.group() != command.group();
                                div()
                                    .when(separator, |d| {
                                        d.child(
                                            div()
                                                .h(px(1.))
                                                .mx(px(8.))
                                                .my(px(4.))
                                                .bg(t.c("border.subtle")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(("menu-command", ix))
                                            .debug_selector(move || {
                                                format!("context-menu-command-{ix}")
                                            })
                                            .h(px(if self.compact { 28. } else { 30. }))
                                            .px(px(10.))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .rounded(px(4.))
                                            .text_color(if ix == menu.active {
                                                t.c("menu.highlight.fg")
                                            } else {
                                                t.c("text.primary")
                                            })
                                            .when(ix == menu.active, |d| {
                                                d.bg(t.c("menu.highlight.bg"))
                                            })
                                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                                if let Some(menu) = &mut this.context_menu {
                                                    if menu.active != ix {
                                                        menu.active = ix;
                                                        cx.notify();
                                                    }
                                                }
                                            }))
                                            .cursor_pointer()
                                            .child(div().flex_1().min_w_0().truncate().child(label))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(if ix == menu.active {
                                                        t.c("menu.highlight.kbd")
                                                    } else {
                                                        t.c("text.muted")
                                                    })
                                                    .child(hint),
                                            )
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                this.execute_menu(command, w, cx)
                                            })),
                                    )
                            }),
                    )
                    .when(!live, |d| d.child(crate::motion::ghost_shield()))
                    .opacity(progress),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

impl Command {
    fn group(self) -> u8 {
        match self {
            Self::Open
            | Self::NewTab
            | Self::NewWindow
            | Self::Preview
            | Self::NewFolder
            | Self::NewText
            | Self::Templates(_)
            | Self::CreateWith(_) => 0,
            Self::Copy | Self::Cut | Self::Paste | Self::Rename | Self::Delete => 1,
            Self::Pin | Self::CopyPath | Self::Refresh => 2,
            _ => 3,
        }
    }
    fn shortcut(self) -> &'static str {
        match self {
            Self::Open => "Enter",
            Self::Preview => "Space",
            Self::Rename => "F2",
            Self::Delete => "Delete",
            Self::Properties => "Alt+Enter",
            Self::CopyPath => "Ctrl+Shift+C",
            Self::NewFolder => {
                if cfg!(target_os = "macos") {
                    "⌘⇧N"
                } else {
                    "Ctrl+Shift+N"
                }
            }
            Self::Refresh => "F5",
            Self::Copy => {
                if cfg!(target_os = "macos") {
                    "⌘C"
                } else {
                    "Ctrl+C"
                }
            }
            Self::Cut => "Ctrl+X",
            Self::Paste => {
                if cfg!(target_os = "macos") {
                    "⌘V"
                } else {
                    "Ctrl+V"
                }
            }
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[gpui::test]
    fn naming_menu_uses_one_off_choice_without_changing_default(cx: &mut gpui::TestAppContext) {
        use crate::settings::{Preferences, SharedPreferences};
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            cx.bind_keys([
                gpui::KeyBinding::new("down", SelectNext, Some("Explorer")),
                gpui::KeyBinding::new("enter", OpenSelected, Some("Explorer")),
                gpui::KeyBinding::new("left", SelectLeft, Some("Explorer")),
            ]);
            bind_keys(cx);
            let mut settings = crate::settings_data::Settings::default();
            settings.naming.text.items.push(crate::naming::Template {
                name: "議事録".into(),
                pattern: ".議事録_{NUMBER}".into(),
            });
            let prefs = cx.new(|cx| Preferences::new((settings, Some("memory only".into())), cx));
            cx.set_global(SharedPreferences(prefs));
        });
        let window = super::super::tests::workflow_window(cx);
        window
            .update(cx, |view, w, cx| {
                view.history = History::new(Location::Folder(dir.path().to_owned()));
                view.keyboard_context_menu(&ShowContextMenu, w, cx);
                assert_eq!(view.menu_commands()[2].0, "テキストのテンプレート");
            })
            .unwrap();
        cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
            .unwrap();
        cx.simulate_keystrokes(window.into(), "down down enter");
        window
            .read_with(cx, |view, _| {
                assert_eq!(
                    view.context_menu.as_ref().unwrap().choosing,
                    Some(NewItem::Text)
                );
                assert_eq!(view.menu_commands().len(), 3);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "left");
        window
            .read_with(cx, |view, _| {
                assert_eq!(view.context_menu.as_ref().unwrap().choosing, None);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "down down enter down enter");
        window
            .read_with(cx, |_, cx| {
                assert_eq!(
                    cx.global::<SharedPreferences>()
                        .0
                        .read(cx)
                        .value
                        .naming
                        .text
                        .default,
                    0
                );
            })
            .unwrap();
        for _ in 0..200 {
            cx.run_until_parked();
            if window
                .read_with(cx, |view, _| view.name_editor.is_some())
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(dir.path().join(".議事録_001.txt").is_file());
        window
            .update(cx, |view, _, _| {
                // Simulate macOS dotfile filtering even on Windows.
                let target = view
                    .entries
                    .iter_mut()
                    .find(|entry| entry.name == ".議事録_001.txt")
                    .unwrap();
                target.hidden = true;
                view.rebuild_visible(None);
                assert!(!view.show_hidden);
                assert_eq!(view.visible.len(), 1);
            })
            .unwrap();
        assert!(
            window
                .read_with(cx, |view, _| view.name_editor.is_some())
                .unwrap()
        );
    }

    #[gpui::test]
    fn navigable_cards_and_sidebar_places_offer_only_open_commands(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            cx.bind_keys([
                gpui::KeyBinding::new("enter", OpenSelected, Some("Explorer")),
                gpui::KeyBinding::new("down", SelectNext, Some("Explorer")),
                gpui::KeyBinding::new("escape", ClearSearch, Some("Explorer")),
            ]);
            bind_keys(cx);
        });
        let window = super::super::tests::workflow_window(cx);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let drive = std::env::temp_dir();
        let pin = drive.join("Fixture pin");
        let favorite = drive.join("Fixture favorite");
        let distro = explorer_core::WslDistribution::from_name("SkylisFixture").unwrap();
        let captured = opened.clone();
        let _events = window
            .update(cx, |view, _, cx| {
                view.history = History::new(Location::Home);
                view.pinned = vec![Place {
                    label: "Test pin".into(),
                    path: pin.clone(),
                    icon: platform::PlaceIcon::Documents,
                }];
                view.favorites = vec![Place {
                    label: "Test favorite".into(),
                    path: favorite.clone(),
                    icon: platform::PlaceIcon::Documents,
                }];
                view.drives = vec![platform::MountedDrive::fixed(Place {
                    label: "Test drive".into(),
                    path: drive.clone(),
                    icon: platform::PlaceIcon::Drive,
                })];
                view.wsl = vec![distro.clone()];
                cx.notify();
                cx.subscribe(
                    &cx.entity(),
                    move |_, _, event: &FolderEvent, _| match event {
                        FolderEvent::OpenInTab(location) => {
                            captured.borrow_mut().push((false, location.clone()))
                        }
                        FolderEvent::OpenInWindow(location) => {
                            captured.borrow_mut().push((true, location.clone()))
                        }
                        FolderEvent::SetPane(_) => (),
                    },
                )
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(gpui::size(px(1200.), px(680.)));
        let right_click = |visual: &mut gpui::VisualTestContext, selector| {
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let target = visual.debug_bounds(selector).unwrap().center();
            visual.simulate_mouse_down(target, MouseButton::Right, gpui::Modifiers::none());
            visual.simulate_mouse_up(target, MouseButton::Right, gpui::Modifiers::none());
        };
        // A second right-click replaces the destination while the first menu is open.
        right_click(&mut visual, "home-card-1");
        right_click(&mut visual, "sidebar-home");
        visual.simulate_keystrokes("enter");
        assert_eq!(opened.borrow_mut().pop(), Some((false, Location::Home)));

        for (selector, location, new_window) in [
            ("home-card-1", Location::Folder(drive.clone()), false),
            ("sidebar-home", Location::Home, true),
            ("sidebar-pin-0", Location::Folder(pin), false),
            ("sidebar-fav-0", Location::Folder(favorite), true),
            ("sidebar-drive-0", Location::Folder(drive), true),
            ("sidebar-wsl-0", Location::Folder(distro.path), false),
        ] {
            right_click(&mut visual, selector);
            window
                .read_with(&visual, |view, _| {
                    let labels = view
                        .menu_commands()
                        .into_iter()
                        .map(|(label, _)| label)
                        .collect::<Vec<_>>();
                    assert_eq!(labels, ["新しいタブで開く", "新しいウィンドウで開く"]);
                })
                .unwrap();
            if selector == "home-card-1" {
                visual.update(|w, cx| w.draw(cx).clear(cx));
                let menu = visual.debug_bounds("context-menu").unwrap();
                assert_eq!(menu.size.width, px(160.));
                let command = visual.debug_bounds("context-menu-command-0").unwrap();
                visual.simulate_click(command.center(), gpui::Modifiers::none());
            } else {
                visual.simulate_keystrokes(if new_window { "down enter" } else { "enter" });
            }
            assert_eq!(opened.borrow_mut().pop(), Some((new_window, location)));
            window
                .read_with(&visual, |view, _| {
                    assert!(view.context_menu.is_none());
                    assert!(view.is_home());
                })
                .unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn external_drive_offers_eject_in_place_context_menu_on_macos(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            bind_keys(cx);
        });
        let window = super::super::tests::workflow_window(cx);
        let root = PathBuf::from("/");
        let external = PathBuf::from("/Volumes/FixtureExternal");
        window
            .update(cx, |view, _, cx| {
                view.history = History::new(Location::Home);
                view.pinned.clear();
                view.favorites.clear();
                view.drives = vec![
                    platform::MountedDrive {
                        place: Place {
                            label: "Macintosh HD".into(),
                            path: root.clone(),
                            icon: platform::PlaceIcon::Drive,
                        },
                        volume_id: Some(platform::VolumeId(1)),
                        ejectable: false,
                    },
                    platform::MountedDrive {
                        place: Place {
                            label: "InternalData".into(),
                            path: PathBuf::from("/Volumes/InternalData"),
                            icon: platform::PlaceIcon::Drive,
                        },
                        volume_id: Some(platform::VolumeId(2)),
                        ejectable: false,
                    },
                    platform::MountedDrive {
                        place: Place {
                            label: "FixtureExternal".into(),
                            path: external.clone(),
                            icon: platform::PlaceIcon::ExternalDrive,
                        },
                        volume_id: Some(platform::VolumeId(3)),
                        ejectable: true,
                    },
                ];
                cx.notify();
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(gpui::size(px(1200.), px(680.)));
        let right_click = |visual: &mut gpui::VisualTestContext, selector| {
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let target = visual.debug_bounds(selector).unwrap().center();
            visual.simulate_mouse_down(target, MouseButton::Right, gpui::Modifiers::none());
            visual.simulate_mouse_up(target, MouseButton::Right, gpui::Modifiers::none());
        };

        for selector in ["sidebar-drive-0", "sidebar-drive-1"] {
            right_click(&mut visual, selector);
            window
                .read_with(&visual, |view, _| {
                    let labels: Vec<_> = view.menu_commands().into_iter().map(|(l, _)| l).collect();
                    assert_eq!(
                        labels,
                        ["新しいタブで開く", "新しいウィンドウで開く"],
                        "non-ejectable drive {selector} must not offer eject"
                    );
                })
                .unwrap();
            visual.simulate_keystrokes("escape");
        }

        for selector in ["sidebar-drive-2", "home-card-2"] {
            right_click(&mut visual, selector);
            window
                .read_with(&visual, |view, _| {
                    let labels: Vec<_> = view.menu_commands().into_iter().map(|(l, _)| l).collect();
                    assert_eq!(
                        labels,
                        ["新しいタブで開く", "新しいウィンドウで開く", "取り出し"],
                        "selector={selector}, menu_place={:?}",
                        view.context_menu.as_ref().and_then(|m| m.place.as_ref())
                    );
                })
                .unwrap();
            visual.simulate_keystrokes("escape");
        }

        // Swapping the medium at the same path while the menu is open must reject eject.
        right_click(&mut visual, "home-card-2");
        window
            .update(&mut visual, |view, w, cx| {
                // Swap VolumeId 3 -> 99 directly before executing Eject.
                view.drives[2].volume_id = Some(platform::VolumeId(99));
                view.execute_menu(Command::Eject, w, cx);
                assert!(view.context_menu.is_none());
                assert!(!view.volumes.read(cx).is_ejecting(&external));
                assert_eq!(
                    view.notice.as_deref(),
                    Some("同じ場所に別のボリュームが接続されたため、取り出しを中止しました")
                );
            })
            .unwrap();

        // Snapshot update for a swapped medium also closes an open place menu immediately.
        right_click(&mut visual, "home-card-2");
        window
            .update(&mut visual, |view, _, cx| {
                assert!(view.place_context_menu_open());
                let mut swapped = view.drives.clone();
                swapped[2].volume_id = Some(platform::VolumeId(123));
                view.volumes.update(cx, |m, cx| {
                    m.apply_snapshot(
                        crate::macos_volumes::VolumeSnapshot {
                            drives: swapped,
                            space: Some(HashMap::new()),
                            renames: Vec::new(),
                        },
                        cx,
                    );
                });
            })
            .unwrap();
        visual.run_until_parked();
        window
            .read_with(&visual, |view, _| {
                assert!(view.context_menu.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn place_menu_keeps_navigation_and_refresh_keys_out_of_the_source_tab(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let context = Some("Explorer");
            cx.bind_keys([
                gpui::KeyBinding::new("backspace", GoBack, context),
                gpui::KeyBinding::new("alt-left", GoBack, context),
                gpui::KeyBinding::new("alt-right", GoForward, context),
                gpui::KeyBinding::new("alt-up", GoUp, context),
                gpui::KeyBinding::new("f5", Refresh, context),
                gpui::KeyBinding::new("ctrl-r", Refresh, context),
            ]);
            bind_keys(cx);
        });
        let window = super::super::tests::workflow_window(cx);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let folder = Location::Folder(root.join("src"));
        window
            .update(cx, |view, _, cx| {
                view.history = History::new(Location::Folder(root.to_path_buf()));
                view.history.push(folder.clone(), None);
                view.history
                    .push(Location::Folder(root.join("assets")), None);
                view.history.go_back(None);
                cx.notify();
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        for (source, keys) in [
            (folder, "backspace alt-left alt-right alt-up"),
            (Location::Home, "f5 ctrl-r"),
        ] {
            if source == Location::Home {
                window
                    .update(&mut visual, |view, _, cx| {
                        view.history = History::new(Location::Home);
                        cx.notify();
                    })
                    .unwrap();
            }
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let point = visual.debug_bounds("sidebar-home").unwrap().center();
            visual.simulate_mouse_down(point, MouseButton::Right, gpui::Modifiers::none());
            visual.simulate_mouse_up(point, MouseButton::Right, gpui::Modifiers::none());
            visual.simulate_keystrokes(keys);
            window
                .update(&mut visual, |view, w, _| {
                    assert_eq!(view.tab_location(), &source);
                    assert!(view.place_context_menu_open());
                    assert!(view.menu_focus.is_focused(w));
                })
                .unwrap();
            visual.simulate_keystrokes("escape");
        }
    }

    #[gpui::test]
    fn archive_menu_and_shortcuts_cannot_mutate_members(cx: &mut gpui::TestAppContext) {
        cx.background_executor.allow_parking();
        let window = cx.add_window(|w, cx| {
            let icons = cx.new(ShellIcons::new);
            FolderView::new(Location::Home, ThemeMode::Light, icons, w, cx)
        });
        window
            .update(cx, |view, w, cx| {
                view.history.push(
                    Location::Archive {
                        archive: PathBuf::from("C:/sample.zip"),
                        prefix: String::new(),
                    },
                    None,
                );
                view.entries = vec![Entry::virtual_entry(
                    "member.txt".into(),
                    PathBuf::from("member.txt"),
                    EntryKind::File,
                    Some(1),
                    None,
                )];
                view.rebuild_visible(None);
                view.select(0, cx);
                view.keyboard_context_menu(&ShowContextMenu, w, cx);
                let labels: Vec<_> = view
                    .menu_commands()
                    .iter()
                    .map(|(label, _)| *label)
                    .collect();
                assert_eq!(
                    labels,
                    [
                        "選択した項目を解凍…",
                        "すべて解凍…",
                        "圧縮ファイルを既定のアプリで開く",
                        "更新"
                    ]
                );
                for command in [
                    Command::Rename,
                    Command::Delete,
                    Command::Paste,
                    Command::Shell,
                    Command::NewFolder,
                    Command::NewText,
                    Command::Cut,
                    Command::Copy,
                ] {
                    view.execute_menu(command, w, cx);
                    assert!(
                        view.context_menu.is_some(),
                        "disallowed action must not dispatch"
                    );
                }
                view.context_menu = None;
                view.rename_selected(&RenameSelected, w, cx);
                view.delete_selected(&DeleteFiles, w, cx);
                view.delete_permanently(&DeletePermanently, w, cx);
                view.copy_files(&CopyFiles, w, cx);
                view.paste_into(PathBuf::from("C:/sample.zip/inside"), w, cx);
                view.receive_files(
                    vec![PathBuf::from("C:/source.txt")],
                    PathBuf::from("C:/sample.zip/inside"),
                    crate::file_operations::TransferKind::Move,
                    w,
                    cx,
                );
                view.request_size(PathBuf::from("member.txt"), cx);
                assert!(view.path().is_none());
                assert!(view.name_editor.is_none());
                assert!(view.notice.is_none());
            })
            .unwrap();
    }
}
