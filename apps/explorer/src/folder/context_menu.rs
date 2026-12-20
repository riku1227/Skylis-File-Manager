mod item_presets;
use super::name_operations::NewItem;
use super::*;
use explorer_core::name_search::Hit;
use gpui::{KeyDownEvent, Point, anchored, deferred};
use item_presets::{GAP, HoverTimer, ItemPresets, MenuLayout, PresetTarget};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
enum MenuTarget {
    Background,
    Entry(PathBuf),
    Search(Arc<Hit>),
    // Identify the mounted volume, even if another disk later takes its path.
    Place(Location, Option<platform::VolumeId>),
}

#[derive(Clone)]
pub(super) struct ContextMenu {
    position: Point<Pixels>,
    target: MenuTarget,
    active: usize,
    presets: Option<ItemPresets>,
    hover: Option<Rc<HoverTimer>>,
}

impl ContextMenu {
    /// A fading menu keeps its rendered rows but owns no timers or pending I/O.
    pub(super) fn snapshot(&self) -> Self {
        let mut snapshot = self.clone();
        snapshot.hover = None;
        if let Some(panel) = &mut snapshot.presets {
            panel.pending = None;
        }
        snapshot
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Open,
    NewTab,
    NewWindow,
    Terminal,
    Preview,
    RevealParent,
    RevealParentInTab,
    Copy,
    Cut,
    Paste,
    Rename,
    GroupSelected,
    Delete,
    Extract,
    ExtractAll,
    Compress,
    OpenExternal,
    Properties,
    NewFolder,
    NewText,
    Pin,
    CopyPath,
    Refresh,
    Shell,
    Reveal,
    Share,
    Services,
    Eject,
    #[cfg(windows)]
    DriveSettings,
}

pub(crate) fn bind_keys(cx: &mut App) {
    // Let the popup's keyboard handler own these keys instead of the file list.
    cx.bind_keys(
        [
            "left",
            "right",
            "up",
            "down",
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
        .map(|key| gpui::KeyBinding::new(key, gpui::NoAction, Some("ExplorerContextMenu"))),
    );
}

impl FolderView {
    fn menu_target(&self) -> Option<&MenuTarget> {
        self.context_menu.as_ref().map(|menu| &menu.target)
    }

    pub(super) fn search_menu_open(&self) -> bool {
        matches!(self.menu_target(), Some(MenuTarget::Search(_)))
    }

    pub(super) fn place_context_menu_open(&self) -> bool {
        matches!(self.menu_target(), Some(MenuTarget::Place(..)))
    }

    pub(super) fn place_menu_volume_changed(&self) -> bool {
        let Some(MenuTarget::Place(Location::Folder(path), Some(expected_id))) = self.menu_target()
        else {
            return false;
        };
        !self
            .drives
            .iter()
            .any(|drive| drive.place.path == *path && drive.volume_id == Some(*expected_id))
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
                let place_volume_id = match &location {
                    Location::Folder(path) => view
                        .drives
                        .iter()
                        .find(|drive| drive.place.path == *path)
                        .and_then(|drive| drive.volume_id),
                    _ => None,
                };
                view.show_menu(
                    MenuTarget::Place(location.clone(), place_volume_id),
                    event.position,
                    w,
                    cx,
                );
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
    pub(super) fn copy_selected_paths(&mut self, cx: &mut Context<Self>) {
        if self.path().is_none() {
            return;
        }
        let paths = if let Some(hit) = self.descendant() {
            vec![hit.path.clone()]
        } else {
            self.selected_paths()
        };
        self.copy_path_list(&paths, cx);
    }

    fn copy_path_list(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if !paths.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                paths
                    .iter()
                    .map(|p| format!("\"{}\"", p.display()))
                    .collect::<Vec<_>>()
                    .join("\r\n"),
            ));
            self.notice = Some("パスをコピーしました".into());
            cx.notify();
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
        if let Some(ix) = item {
            let Some(&index) = self.visible.get(ix) else {
                return;
            };
            let path = &self.entries[index].path;
            if !self.multi_selection.contains(path) {
                self.multi_selection.clear();
                self.multi_selection.insert(path.clone());
            }
        } else {
            self.multi_selection.clear();
        }
        self.selected = item;
        self.show_selection_menu(event.position, window, cx);
        if event.modifiers.shift && cfg!(windows) && self.path().is_some() {
            self.execute_menu(Command::Shell, window, cx);
        }
    }

    pub(super) fn keyboard_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_display_settings(cx);
        if self.input_focused(window, cx) || self.is_home() {
            return;
        }
        self.show_selection_menu(self.menu_anchor(), window, cx);
    }

    pub(super) fn show_selection_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if let Some(hit) = self.descendant() {
            MenuTarget::Search(hit.clone())
        } else if self.descendants.selected.is_some() {
            return;
        } else if let Some(entry) = self.selected_entry() {
            MenuTarget::Entry(entry.path.clone())
        } else {
            MenuTarget::Background
        };
        self.show_menu(target, position, window, cx);
    }

    fn show_menu(
        &mut self,
        target: MenuTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_display_settings(cx);
        self.close_search_filters(cx);
        self.cancel_scroll_motion();
        self.context_menu = Some(ContextMenu {
            position,
            target,
            active: 0,
            presets: None,
            hover: None,
        });
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    fn menu_anchor(&self) -> Point<Pixels> {
        let handle = self.scroll.0.borrow();
        let bounds = handle.base_handle.bounds();
        let height = if self.list_gallery() {
            if self.compact { 156. } else { 172. }
        } else if self.compact {
            24.
        } else {
            28.
        };
        let row = self
            .selected
            .and_then(|i| self.entry_rows.get(i).copied())
            .or_else(|| {
                self.descendants
                    .selected
                    .map(|i| self.display_rows.len() + i)
            })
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

    #[cfg(windows)]
    fn settings_drive_root(&self) -> Option<&Path> {
        let MenuTarget::Place(location, _) = self.menu_target()? else {
            return None;
        };
        let path = location.path()?;
        (path.parent().is_none()
            && crate::cloud_drive::drive_letter(path).is_some()
            && self.drives.iter().any(|d| d.place.path == path))
        .then_some(path)
    }

    pub(super) fn search_commands(
        kind: EntryKind,
    ) -> impl Iterator<Item = (&'static str, Command)> {
        [
            ("開く", Command::Open),
            ("新しいタブで開く", Command::NewTab),
            ("親フォルダーで表示", Command::RevealParent),
            ("親フォルダーを新しいタブで開く", Command::RevealParentInTab),
            ("コピー", Command::Copy),
            ("パスをコピー", Command::CopyPath),
        ]
        .into_iter()
        .filter(move |(_, action)| kind == EntryKind::Dir || !matches!(action, Command::NewTab))
    }

    pub(super) fn run_search_command(
        &mut self,
        command: Command,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = self.actionable_descendant() else {
            return;
        };
        match command {
            Command::Open => self.open_descendant(w, cx),
            Command::NewTab if hit.kind == EntryKind::Dir => {
                cx.emit(FolderEvent::OpenInTab(Location::Folder(hit.path.clone())))
            }
            Command::RevealParent => self.reveal_descendant(w, cx),
            Command::RevealParentInTab => cx.emit(FolderEvent::RevealInTab(hit.path.clone())),
            Command::Copy => self.copy_files(&CopyFiles, w, cx),
            Command::CopyPath => self.copy_selected_paths(cx),
            _ => (),
        }
    }

    fn terminal_directory(&self) -> Option<&Path> {
        if self.recursive_search() {
            return None;
        }
        let current = self.path()?;
        match self.menu_target()? {
            MenuTarget::Background => Some(current),
            MenuTarget::Entry(path) if self.multi_selection.len() <= 1 => {
                // A link can point to a file. Never follow it while building the menu.
                let entry = self.selected_entry()?;
                (entry.kind == EntryKind::Dir && entry.path == *path).then_some(path)
            }
            _ => None,
        }
    }

    pub(super) fn menu_commands(&self) -> Vec<(&'static str, Command)> {
        if let Some(MenuTarget::Search(hit)) = self.menu_target() {
            return Self::search_commands(hit.kind).collect();
        }
        if let Some(MenuTarget::Place(location, id)) = self.menu_target() {
            let mut commands = vec![
                ("新しいタブで開く", Command::NewTab),
                ("新しいウィンドウで開く", Command::NewWindow),
            ];
            #[cfg(windows)]
            if self.settings_drive_root().is_some() {
                commands.push(("ドライブ設定…", Command::DriveSettings));
            }
            if self.is_ejectable_place(location, *id) {
                commands.push(("取り出し", Command::Eject));
            }
            return commands;
        }
        let mut commands = Vec::new();
        let item = matches!(self.menu_target(), Some(MenuTarget::Entry(_)));
        let single = item && self.multi_selection.len() <= 1;
        let directory = single && self.selected_entry().is_some_and(Entry::is_dir_like);
        if self.is_archive() {
            if directory {
                commands.push(("開く", Command::Open));
            }
            if item {
                commands.push(("選択した項目を解凍…", Command::Extract));
            } else {
                commands.push(("すべて解凍…", Command::ExtractAll));
                commands.push(("圧縮ファイルを既定のアプリで開く", Command::OpenExternal));
                commands.push(("更新", Command::Refresh));
            }
            return commands;
        }
        if single {
            commands.push(("開く", Command::Open));
            if directory {
                commands.push(("新しいタブで開く", Command::NewTab));
            } else if self.selected_archive_file().is_some() {
                commands.push(("解凍…", Command::ExtractAll));
                commands.push(("既定のアプリで開く", Command::OpenExternal));
                if cfg!(target_os = "macos") {
                    commands.push(("クイックプレビュー", Command::Preview));
                }
            } else {
                commands.push(("クイックプレビュー", Command::Preview));
            }
        }
        if !item && self.path().is_some() {
            commands.push(("新しいフォルダー", Command::NewFolder));
            commands.push(("新しいテキスト ドキュメント", Command::NewText));
        }
        if cfg!(any(windows, target_os = "macos")) && self.terminal_directory().is_some() {
            commands.push(("ターミナルで開く", Command::Terminal));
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
        } else if item && self.can_group_selected() {
            commands.push((
                "選択項目を新しいフォルダーにまとめる",
                Command::GroupSelected,
            ));
        }
        if item
            && self.path().is_some()
            && crate::file_operations::supports_delete(crate::file_operations::DeleteKind::Recycle)
        {
            commands.push(("削除", Command::Delete));
        }
        if item && self.path().is_some() {
            commands.push(("圧縮…", Command::Compress));
        }
        if directory || !item {
            let pinned = match self.menu_target() {
                Some(MenuTarget::Entry(path)) => self.is_pinned(path),
                _ => self.path().is_some_and(|path| self.is_pinned(path)),
            };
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
        if let Some(MenuTarget::Search(hit)) = self.menu_target() {
            let current = self
                .descendant()
                .is_some_and(|selected| Arc::ptr_eq(selected, hit));
            self.context_menu = None;
            window.focus(&self.focus, cx);
            if current {
                self.run_search_command(command, window, cx);
            }
            cx.notify();
            return;
        }
        if let Some(MenuTarget::Place(location, expected_id)) = self.menu_target() {
            let (location, expected_id) = (location.clone(), *expected_id);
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
                #[cfg(windows)]
                Command::DriveSettings => {
                    let Some(root) = self.settings_drive_root() else {
                        return;
                    };
                    FolderEvent::DriveSettings(root.to_owned())
                }
                _ => return,
            };
            self.context_menu = None;
            window.focus(&self.focus, cx);
            cx.emit(event);
            cx.notify();
            return;
        }
        // Recheck the live menu so a stale row cannot dispatch an action for a
        // different scope (especially "extract all" on selected members).
        if self.descendants.selected.is_some()
            || !self
                .menu_commands()
                .iter()
                .any(|(_, available)| *available == command)
        {
            return;
        }
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        window.focus(&self.focus, cx);
        let item = matches!(menu.target, MenuTarget::Entry(_));
        let path = match menu.target {
            MenuTarget::Entry(path) if self.selected_entry().is_some_and(|e| e.path == path) => {
                Some(path)
            }
            MenuTarget::Background => self.path().map(Path::to_path_buf),
            _ => {
                cx.notify();
                return;
            }
        };
        match command {
            Command::Open => {
                if let Some(ix) = self.selected {
                    self.open_entry(ix, window, cx);
                }
            }
            Command::NewTab => {
                if let Some(path) = path {
                    cx.emit(FolderEvent::OpenInTab(Location::Folder(path)));
                }
            }
            Command::NewWindow | Command::RevealParent | Command::RevealParentInTab => (),
            Command::Terminal => {
                if let Some(path) = path {
                    self.request_open(path, crate::file_open::Action::Terminal, cx);
                }
            }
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
            Command::GroupSelected => self.begin_group_selected(window, cx),
            Command::Delete => self.delete_selected(&DeleteFiles, window, cx),
            Command::Extract => self.begin_extract(true, window, cx),
            Command::ExtractAll => self.begin_extract(false, window, cx),
            Command::Compress => self.begin_compress(window, cx),
            Command::OpenExternal => self.open_archive_external(cx),
            Command::Properties => self.show_properties(&ShowProperties, window, cx),
            Command::NewFolder => self.create_new_item(NewItem::Folder, cx),
            Command::NewText => self.create_new_item(NewItem::Text, cx),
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
                if item {
                    self.copy_selected_paths(cx);
                } else if let Some(path) = path {
                    self.copy_path_list(&[path], cx);
                }
            }
            Command::Refresh => self.refresh(&Refresh, window, cx),
            Command::Eject => (),
            #[cfg(windows)]
            Command::DriveSettings => (),
            Command::Shell => {
                let Some(path) = path else {
                    return;
                };
                let request = if item {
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
    fn menu_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let commands = self.menu_commands();
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        menu.hover = None;
        // The old panel may still be visible while the pointer crosses the menu.
        // Keyboard navigation belongs to the highlighted command immediately.
        if menu
            .presets
            .as_ref()
            .is_some_and(|p| p.target.row != menu.active)
        {
            menu.presets = None;
        }
        let key = event.keystroke.key.as_str();
        let command = commands.get(menu.active).map(|(_, cmd)| *cmd);
        match key {
            "escape" | "left" if menu.presets.is_some() => {
                menu.active = menu.presets.take().unwrap().target.row;
            }
            "escape" | "tab" => {
                self.context_menu = None;
                w.focus(&self.focus, cx);
            }
            "right" => {
                if let Some(target) = command.and_then(|command| command.preset_target(menu.active))
                {
                    self.open_presets(target, true, false, cx);
                }
            }
            "enter" | "space" => {
                if let Some(ix) = menu.presets.as_ref().and_then(|panel| panel.active) {
                    self.choose_preset(ix, w, cx);
                } else if let Some(command) = command {
                    self.execute_menu(command, w, cx);
                }
            }
            "home" | "end" | "up" | "down" => {
                if let Some(panel) = &mut menu.presets {
                    panel.active = Some(next_row(key, panel.active, panel.rows().len()));
                } else {
                    menu.active = next_row(key, Some(menu.active), commands.len());
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn hover_command(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        if ix == menu.active {
            return;
        }
        menu.active = ix;
        if let Some(panel) = &mut menu.presets {
            panel.active = None;
            if ix == panel.target.row {
                menu.hover = None;
            } else if menu.hover.is_none() {
                self.delay_presets(None, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_context_menu(
        &self,
        t: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The ghost draws the commands it had when it closed: the selection they
        // were derived from may already be gone.
        let Some(shown) = self.menu_presence.shown() else {
            return div().into_any_element();
        };
        let (progress, live) = (shown.progress, shown.live);
        let (menu, commands) = shown.content;
        let last_split = commands
            .iter()
            .rposition(|(_, command)| matches!(command, Command::NewFolder | Command::NewText));
        let row_height = px(if self.compact { 28. } else { 30. });
        let layout = MenuLayout::new(menu, window.viewport_size(), row_height, last_split);
        let stacked = layout.stacked && menu.presets.is_some();
        // Leave the expanded command under the pointer in narrow windows.
        let visible = menu
            .presets
            .as_ref()
            .filter(|_| stacked)
            .map_or(commands.len(), |p| p.target.row + 1);
        let main = menu_panel(layout.main, t).children(
            commands
                .iter()
                .copied()
                .enumerate()
                .take(visible)
                .map(|(ix, (label, command))| {
                    let separator = ix > 0 && commands[ix - 1].1.group() != command.group();
                    let active = ix == menu.active;
                    let color = t.c(if active {
                        "menu.highlight.fg"
                    } else {
                        "text.primary"
                    });
                    let target = command.preset_target(ix);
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
                                .debug_selector(move || format!("context-menu-command-{ix}"))
                                .h(row_height)
                                .pl(px(10.))
                                .when(target.is_none(), |d| d.pr(px(10.)))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(px(4.))
                                .text_color(color)
                                .when(active, |d| d.bg(t.c("menu.highlight.bg")))
                                .on_mouse_move(
                                    cx.listener(move |this, _, _, cx| this.hover_command(ix, cx)),
                                )
                                .cursor_pointer()
                                .child(div().flex_1().child(label))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.c(if active {
                                            "menu.highlight.kbd"
                                        } else {
                                            "text.muted"
                                        }))
                                        .child(command.shortcut()),
                                )
                                .when_some(target, |d, target| {
                                    d.child(Self::preset_arrow(
                                        target,
                                        &layout,
                                        color,
                                        menu.presets.as_ref().is_some_and(|p| p.target == target),
                                        cx,
                                    ))
                                })
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.execute_menu(command, w, cx)
                                })),
                        )
                }),
        );
        let popup = div()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .occlude()
            .flex()
            .items_start()
            .gap(GAP)
            .text_size(px(13.))
            .when(stacked, |d| d.flex_col())
            .when(layout.left, |d| d.flex_row_reverse())
            .when(
                live && (matches!(menu.target, MenuTarget::Place(..) | MenuTarget::Search(_))
                    || commands
                        .iter()
                        .any(|(_, cmd)| *cmd == Command::GroupSelected)
                    || last_split.is_some()),
                |d| d.key_context("ExplorerContextMenu"),
            )
            .when(live, |d| d.track_focus(&self.menu_focus))
            .on_mouse_down_out(cx.listener(|this, _, w, cx| {
                // A ghost is already closed and must not move focus again.
                if this.context_menu.take().is_some() {
                    w.focus(&this.focus, cx);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::menu_key))
            .child(main)
            .when_some(menu.presets.as_ref(), |d, panel| {
                d.child(Self::render_presets(panel, &layout, row_height, t, cx))
            })
            .when(!live, |d| d.child(crate::motion::ghost_shield()))
            .opacity(progress);
        deferred(
            anchored()
                .position(layout.position)
                .snap_to_window()
                .child(popup),
        )
        .with_priority(2)
        .into_any_element()
    }
}

fn menu_panel(width: Pixels, t: Theme) -> gpui::Div {
    div()
        .w(width)
        .flex_shrink_0()
        .p(px(4.))
        .rounded(px(8.))
        .bg(t.c("surface.raised"))
        .border_1()
        .border_color(t.c("border.subtle"))
        .shadow_md()
}

fn next_row(key: &str, current: Option<usize>, count: usize) -> usize {
    let last = count.saturating_sub(1);
    match key {
        "end" => last,
        "up" => current.and_then(|ix| ix.checked_sub(1)).unwrap_or(last),
        "down" => current.map_or(0, |ix| (ix + 1) % count.max(1)),
        _ => 0,
    }
}

impl Command {
    fn preset_target(self, row: usize) -> Option<PresetTarget> {
        let kind = match self {
            Self::NewFolder => NewItem::Folder,
            Self::NewText => NewItem::Text,
            _ => return None,
        };
        Some(PresetTarget { row, kind })
    }

    fn group(self) -> u8 {
        match self {
            Self::Open
            | Self::NewTab
            | Self::NewWindow
            | Self::Terminal
            | Self::RevealParent
            | Self::RevealParentInTab
            | Self::Preview
            | Self::Extract
            | Self::ExtractAll
            | Self::OpenExternal
            | Self::NewFolder
            | Self::NewText => 0,
            Self::Copy
            | Self::Cut
            | Self::Paste
            | Self::Rename
            | Self::GroupSelected
            | Self::Delete => 1,
            Self::Compress | Self::Pin | Self::CopyPath | Self::Refresh => 2,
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
    use std::cell::RefCell;

    #[gpui::test]
    fn terminal_menu_targets_only_real_folders(cx: &mut gpui::TestAppContext) {
        let window = super::super::tests::workflow_window(cx);
        window
            .update(cx, |view, w, cx| {
                let root = view.path().unwrap().to_owned();
                let child = root.join("資料 (1) & a;b");
                let event = MouseDownEvent {
                    button: MouseButton::Right,
                    ..Default::default()
                };
                let check = |view: &FolderView, expected: Option<&Path>| {
                    assert_eq!(view.terminal_directory(), expected);
                    assert_eq!(
                        view.menu_commands()
                            .contains(&("ターミナルで開く", Command::Terminal)),
                        expected.is_some() && cfg!(any(windows, target_os = "macos"))
                    );
                };
                view.entries = vec![Entry::virtual_entry(
                    "資料 (1) & a;b".into(),
                    child.clone(),
                    EntryKind::Dir,
                    None,
                    None,
                )];
                view.rebuild_visible(None);
                for gallery in [false, true] {
                    view.set_gallery(gallery, cx);
                    view.open_context_menu(None, &event, w, cx);
                    check(view, Some(&root));
                    view.open_context_menu(Some(0), &event, w, cx);
                    check(view, Some(&child));
                    view.multi_selection.insert(root.join("other"));
                    check(view, None);
                }
                view.select(0, cx);
                for kind in [EntryKind::File, EntryKind::Symlink] {
                    view.entries[0].kind = kind;
                    view.open_context_menu(Some(0), &event, w, cx);
                    check(view, None);
                }
                view.entries[0].kind = EntryKind::Dir;
                view.query = "資料".into();
                check(view, None);
                view.show_menu(MenuTarget::Background, event.position, w, cx);
                check(view, None);
                view.query.clear();
                view.show_menu(
                    MenuTarget::Place(Location::Folder(child), None),
                    event.position,
                    w,
                    cx,
                );
                check(view, None);
                for location in [
                    Location::Home,
                    Location::Archive {
                        archive: root.join("test.zip"),
                        prefix: String::new(),
                    },
                ] {
                    view.history = History::new(location);
                    view.open_context_menu(None, &event, w, cx);
                    check(view, None);
                    view.open_context_menu(Some(0), &event, w, cx);
                    check(view, None);
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn naming_keys_follow_the_hovered_command_during_submenu_close_delay(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            bind_keys(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let window = super::super::tests::workflow_window(cx);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(gpui::size(px(1100.), px(680.)));
        visual.run_until_parked();
        window
            .update(&mut visual, |view, w, cx| {
                view.history = History::new(Location::Folder(dir.path().to_owned()));
                view.keyboard_context_menu(&ShowContextMenu, w, cx);
            })
            .unwrap();
        visual.update(|w, cx| w.draw(cx).clear(cx));
        visual.simulate_keystrokes("right");
        visual.run_until_parked();
        visual.update(|w, cx| w.draw(cx).clear(cx));
        assert!(visual.debug_bounds("folder-preset-0").is_some());
        let text = visual
            .debug_bounds("context-menu-command-1")
            .unwrap()
            .center();
        visual.update(|w, cx| w.simulate_mouse_move(text, cx));
        visual.run_until_parked();
        // Navigate away and back before the pointer grace period expires.
        visual.simulate_keystrokes("down up enter");
        visual.run_until_parked();
        assert!(dir.path().join("新しいテキスト ドキュメント.txt").is_file());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[gpui::test]
    fn naming_split_menu_clicks_use_default_or_one_preview(cx: &mut gpui::TestAppContext) {
        use crate::settings::{Preferences, SharedPreferences};
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let mut settings = crate::settings_data::Settings::default();
            settings.naming.folders.custom = Some("原稿_{NUMBER}".into());
            settings.naming.folders.customized = true;
            settings.naming.text.custom = Some("議事録_{NUMBER}".into());
            settings.naming.text.customized = true;
            let prefs = cx.new(|cx| Preferences::new((settings, Some("memory only".into())), cx));
            cx.set_global(SharedPreferences(prefs));
            cx.bind_keys([
                gpui::KeyBinding::new("enter", OpenSelected, Some("Explorer")),
                gpui::KeyBinding::new("down", SelectNext, Some("Explorer")),
                gpui::KeyBinding::new("escape", ClearSearch, Some("Explorer")),
                gpui::KeyBinding::new("ctrl-shift-n", NewFolderSelected, Some("Explorer")),
            ]);
            bind_keys(cx);
        });
        for (action, kind, width, expected) in [
            ("click", NewItem::Folder, 1100., "イラスト_002"),
            ("keyboard", NewItem::Folder, 500., "イラスト_002"),
            ("default", NewItem::Folder, 1100., "原稿_001"),
            ("shortcut", NewItem::Folder, 1100., "原稿_001"),
            ("click", NewItem::Text, 1100., "イラスト_002.txt"),
            ("keyboard", NewItem::Text, 500., "イラスト_002.txt"),
            ("default", NewItem::Text, 1100., "議事録_001.txt"),
            ("switch", NewItem::Text, 1100., "イラスト_002.txt"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let parent = dir.path().join("イラスト");
            let text = kind == NewItem::Text;
            std::fs::create_dir(&parent).unwrap();
            if text {
                std::fs::write(parent.join("イラスト_001.txt"), "keep").unwrap();
            } else {
                std::fs::create_dir(parent.join("イラスト_001")).unwrap();
            }
            let window = super::super::tests::workflow_window(cx);
            let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
            visual.simulate_resize(gpui::size(px(width), px(680.)));
            // Finish resize callbacks before moving the test pointer.
            visual.run_until_parked();
            window
                .update(&mut visual, |view, w, cx| {
                    view.history = History::new(Location::Folder(parent.clone()));
                    view.keyboard_context_menu(&ShowContextMenu, w, cx);
                    view.context_menu.as_mut().unwrap().position = gpui::point(
                        px(if action == "shortcut" {
                            20.
                        } else {
                            width - 10.
                        }),
                        px(100.),
                    );
                })
                .unwrap();
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let (command, toggle, panel_id, row_id, next) = if text {
                (
                    "context-menu-command-1",
                    "text-presets-toggle",
                    "text-presets",
                    "text-preset-5",
                    "context-menu-command-2",
                )
            } else {
                (
                    "context-menu-command-0",
                    "folder-presets-toggle",
                    "folder-presets",
                    "folder-preset-5",
                    "context-menu-command-1",
                )
            };
            let main = visual.debug_bounds(command).unwrap();
            let arrow = visual.debug_bounds(toggle).unwrap().center();
            let modifiers = gpui::Modifiers::none();
            match action {
                "keyboard" => {
                    visual.simulate_keystrokes(if text {
                        "down right left"
                    } else {
                        "right escape"
                    });
                    visual.update(|w, cx| w.draw(cx).clear(cx));
                    assert!(visual.debug_bounds(panel_id).is_none());
                    assert!(visual.debug_bounds(next).is_some());
                    visual.simulate_keystrokes("right");
                }
                "default" | "switch" => {
                    if action == "switch" {
                        let folder_arrow = visual
                            .debug_bounds("folder-presets-toggle")
                            .unwrap()
                            .center();
                        visual.simulate_click(folder_arrow, modifiers);
                        visual.update(|w, cx| w.draw(cx).clear(cx));
                        assert!(visual.debug_bounds("folder-presets").is_some());
                    }
                    visual.update(|w, cx| w.simulate_mouse_move(arrow, cx));
                    visual.run_until_parked();
                    visual
                        .executor()
                        .advance_clock(std::time::Duration::from_millis(230));
                }
                _ => visual.simulate_click(arrow, modifiers),
            }
            visual.run_until_parked();
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let panel = visual.debug_bounds(panel_id).expect(action);
            let row = visual.debug_bounds(row_id).expect(action);
            if text {
                assert!(visual.debug_bounds("folder-presets").is_none());
            }
            assert!(panel.origin.x >= px(0.));
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
            if action == "keyboard" {
                assert!(panel.origin.y > main.origin.y);
                assert!(visual.debug_bounds(next).is_none());
                visual.simulate_keystrokes("down end enter");
            } else {
                if action == "shortcut" {
                    assert!(panel.origin.x >= main.right());
                } else {
                    assert!(panel.right() <= main.origin.x);
                }
                match action {
                    "default" => visual.simulate_click(main.center(), modifiers),
                    "shortcut" => visual.simulate_keystrokes("ctrl-shift-n"),
                    _ => visual.simulate_click(row.center(), modifiers),
                }
            }
            for _ in 0..200 {
                visual.run_until_parked();
                if window
                    .read_with(&visual, |view, _| view.name_editor.is_some())
                    .unwrap()
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let created = parent.join(expected);
            if text {
                assert!(created.is_file(), "{action}");
                assert!(std::fs::read(created).unwrap().is_empty());
                assert_eq!(
                    std::fs::read(parent.join("イラスト_001.txt")).unwrap(),
                    b"keep"
                );
            } else {
                assert!(created.is_dir(), "{action}");
            }
            assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 2);
            window
                .read_with(&visual, |view, cx| {
                    assert!(view.context_menu.is_none());
                    assert!(view.name_editor.is_some(), "{action}");
                    let naming = &cx.global::<SharedPreferences>().0.read(cx).value.naming;
                    assert_eq!(naming.folders.pattern(NewItem::Folder), "原稿_{NUMBER}");
                    assert_eq!(naming.text.pattern(NewItem::Text), "議事録_{NUMBER}");
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn naming_bottom_edge_hover_keeps_the_text_arrow_under_the_pointer(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let dir = tempfile::tempdir().unwrap();
        for width in [1100., 500.] {
            let window = super::super::tests::workflow_window(cx);
            let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
            visual.simulate_resize(gpui::size(px(width), px(680.)));
            visual.run_until_parked();
            window
                .update(&mut visual, |view, w, cx| {
                    view.history = History::new(Location::Folder(dir.path().to_owned()));
                    view.keyboard_context_menu(&ShowContextMenu, w, cx);
                    view.context_menu.as_mut().unwrap().position = gpui::point(px(25.), px(620.));
                })
                .unwrap();
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let arrow = visual.debug_bounds("text-presets-toggle").unwrap();
            visual.update(|w, cx| w.simulate_mouse_move(arrow.center(), cx));
            visual.run_until_parked();
            visual
                .executor()
                .advance_clock(std::time::Duration::from_millis(230));
            visual.run_until_parked();
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let last = visual.debug_bounds("text-preset-5").unwrap();
            assert!(last.bottom() <= px(680.));
            assert_eq!(
                visual.debug_bounds("text-presets-toggle"),
                Some(arrow),
                "width {width}"
            );
        }
    }

    #[gpui::test]
    fn naming_menu_creates_with_active_custom_rule(cx: &mut gpui::TestAppContext) {
        use crate::settings::{Preferences, SharedPreferences};
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            let mut settings = crate::settings_data::Settings::default();
            settings.naming.text.custom = Some(".議事録_{NUMBER}".into());
            settings.naming.text.customized = true;
            let prefs = cx.new(|cx| Preferences::new((settings, Some("memory only".into())), cx));
            cx.set_global(SharedPreferences(prefs));
        });
        let window = super::super::tests::workflow_window(cx);
        window
            .update(cx, |view, w, cx| {
                view.history = History::new(Location::Folder(dir.path().to_owned()));
                view.keyboard_context_menu(&ShowContextMenu, w, cx);
                let commands = view.menu_commands();
                assert_eq!(commands[1].0, "新しいテキスト ドキュメント");
                assert!(
                    !commands
                        .iter()
                        .any(|(label, _)| label.contains("テンプレート"))
                );
                view.execute_menu(commands[1].1, w, cx);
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
                        FolderEvent::RevealInTab(_) => panic!("not a search result"),
                        #[cfg(windows)]
                        FolderEvent::DriveSettings(_) => panic!("not a drive root"),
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
                        "selector={selector}"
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
                assert_eq!(labels, ["選択した項目を解凍…"]);
                view.multi_selection.clear();
                view.begin_extract(true, w, cx);
                assert!(
                    view.archive_dialog.is_none(),
                    "an empty selection must never mean extract all"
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
                    Command::ExtractAll,
                ] {
                    view.execute_menu(command, w, cx);
                    assert!(
                        view.context_menu.is_some(),
                        "disallowed action must not dispatch"
                    );
                }
                view.selected = None;
                view.keyboard_context_menu(&ShowContextMenu, w, cx);
                let labels = view
                    .menu_commands()
                    .into_iter()
                    .map(|(label, _)| label)
                    .collect::<Vec<_>>();
                assert_eq!(
                    labels,
                    ["すべて解凍…", "圧縮ファイルを既定のアプリで開く", "更新"]
                );
                view.context_menu = None;
                view.select(0, cx);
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
