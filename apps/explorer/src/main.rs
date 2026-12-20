#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod archive_jobs;
mod assets;
mod atomic_file;
#[cfg(windows)]
#[path = "cloud_drive/windows.rs"]
mod cloud_drive;
mod crash_report;
mod diagnostics;
mod directory_watch;
mod explorer;
mod file_open;
#[cfg(windows)]
mod file_operation_progress;
mod folder;
mod folder_integration;
mod launch_request;
mod macos_finder_integration;
mod macos_permissions;
mod macos_volumes;
mod motion;
mod motion_preferences;
mod name_search;
mod naming;
mod native_shell;
mod operation_center;
mod search;
mod selectable_text;
mod session;
mod session_data;
mod settings;
mod settings_data;
mod shell_handoff;
mod shell_icons;
mod size_service;
mod theme;
mod theme_tokens;
mod url_launch;
mod window_chrome;
mod actions {
    gpui::actions!(
        explorer,
        [
            SelectPrev,
            SelectLeft,
            SelectRight,
            SelectNext,
            SelectFirst,
            SelectLast,
            PageUp,
            PageDown,
            OpenSelected,
            GoBack,
            GoForward,
            GoUp,
            Refresh,
            ToggleHidden,
            Quit,
            NewTab,
            NewWindow,
            CloseTab,
            NextTab,
            PrevTab,
            CycleTheme,
            ToggleDensity,
            FocusSearch,
            EditAddress,
            OpenSettings,
            OpenPermissions,
            ShowContextMenu,
            QuickPreview,
            SelectAllFiles,
            CopyFiles,
            CutFiles,
            PasteFiles,
            RenameSelected,
            DeleteFiles,
            DeletePermanently,
            NewFolderSelected,
            CopySelectedPaths,
            ShowProperties,
            DetachTab,
            MergeWindowTabs,
            ClearSearch
        ]
    );
}
use actions::*;
use gpui::{App, Bounds, KeyBinding, prelude::*, px, size};

#[cfg(windows)]
fn mark_running_for_uninstall() -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    // The uninstaller checks for this marker. Every process may hold a handle.
    let name: Vec<u16> = "Local\\Skylis.Running\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn main() {
    crash_report::install();
    match launch_request::restore_integration_command(std::env::args_os().skip(1)) {
        Some(Ok(())) => std::process::exit(folder_integration::restore_from_command_line()),
        Some(Err(error)) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
        None => {}
    }
    #[cfg(windows)]
    let _running = mark_running_for_uninstall();
    if launch_request::current().shell_command_server {
        shell_handoff::run_command_server();
        return;
    }
    let preferences = settings::load();
    let previous = session::load();
    let (url_tx, url_rx) = async_channel::bounded::<Vec<String>>(16);
    let app = gpui_platform::application().with_assets(assets::Assets);
    app.on_open_urls(move |urls| {
        let _ = url_tx.try_send(urls);
    });
    app.run(move |cx: &mut App| {
        motion_preferences::init(cx);
        macos_volumes::init(cx);
        let preferences = cx.new(|cx| settings::Preferences::new(preferences, cx));
        cx.set_global(settings::SharedPreferences(preferences));
        let startup = previous.0.startup(
            cx.global::<settings::SharedPreferences>()
                .0
                .read(cx)
                .value
                .restore_tabs,
            session::explicit_launch(launch_request::current()),
        );
        session::init(previous, cx);
        let ctx = Some("Explorer");
        cx.bind_keys([
            KeyBinding::new("up", SelectPrev, ctx),
            KeyBinding::new("left", SelectLeft, ctx),
            KeyBinding::new("right", SelectRight, ctx),
            KeyBinding::new("down", SelectNext, ctx),
            KeyBinding::new("home", SelectFirst, ctx),
            KeyBinding::new("end", SelectLast, ctx),
            KeyBinding::new("pageup", PageUp, ctx),
            KeyBinding::new("pagedown", PageDown, ctx),
            KeyBinding::new("enter", OpenSelected, ctx),
            KeyBinding::new("backspace", GoBack, ctx),
            KeyBinding::new("alt-left", GoBack, ctx),
            KeyBinding::new("alt-right", GoForward, ctx),
            KeyBinding::new("alt-up", GoUp, ctx),
            KeyBinding::new("f5", Refresh, ctx),
            KeyBinding::new("f2", RenameSelected, ctx),
            KeyBinding::new("delete", DeleteFiles, ctx),
            KeyBinding::new("shift-delete", DeletePermanently, ctx),
            KeyBinding::new("ctrl-shift-c", CopySelectedPaths, ctx),
            KeyBinding::new("alt-enter", ShowProperties, ctx),
            KeyBinding::new("ctrl-r", Refresh, ctx),
            KeyBinding::new("ctrl-h", ToggleHidden, ctx),
            KeyBinding::new("ctrl-f", FocusSearch, ctx),
            KeyBinding::new("ctrl-l", EditAddress, ctx),
            KeyBinding::new("alt-d", EditAddress, ctx),
            KeyBinding::new("cmd-l", EditAddress, ctx),
            KeyBinding::new("escape", ClearSearch, ctx),
            KeyBinding::new("ctrl-t", NewTab, Some("ExplorerTabs")),
            KeyBinding::new("ctrl-n", NewWindow, Some("ExplorerTabs")),
            KeyBinding::new("ctrl-w", CloseTab, Some("ExplorerTabs")),
            KeyBinding::new("ctrl-tab", NextTab, Some("ExplorerTabs")),
            KeyBinding::new("ctrl-shift-tab", PrevTab, Some("ExplorerTabs")),
            KeyBinding::new("ctrl-shift-l", CycleTheme, Some("ExplorerTabs")),
            KeyBinding::new("cmd-t", NewTab, Some("ExplorerTabs")),
            KeyBinding::new("cmd-w", CloseTab, Some("ExplorerTabs")),
            KeyBinding::new("cmd-f", FocusSearch, ctx),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.bind_keys([
            KeyBinding::new(
                "ctrl-shift-j",
                explorer::activity::ToggleActivity,
                Some("ExplorerTabs"),
            ),
            KeyBinding::new(
                "cmd-shift-j",
                explorer::activity::ToggleActivity,
                Some("ExplorerTabs"),
            ),
            KeyBinding::new("ctrl-,", OpenSettings, Some("ExplorerTabs")),
            KeyBinding::new("cmd-,", OpenSettings, Some("ExplorerTabs")),
        ]);
        cx.bind_keys([
            KeyBinding::new("shift-f10", ShowContextMenu, ctx),
            KeyBinding::new("menu", ShowContextMenu, ctx),
        ]);
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-n", NewFolderSelected, ctx),
            KeyBinding::new("cmd-shift-n", NewFolderSelected, ctx),
        ]);
        cx.bind_keys([KeyBinding::new("space", QuickPreview, ctx)]);
        cx.bind_keys([
            KeyBinding::new("ctrl-a", SelectAllFiles, ctx),
            KeyBinding::new("cmd-a", SelectAllFiles, ctx),
            KeyBinding::new("ctrl-c", CopyFiles, ctx),
            KeyBinding::new("ctrl-x", CutFiles, ctx),
            KeyBinding::new("ctrl-v", PasteFiles, ctx),
        ]);
        cx.bind_keys([
            KeyBinding::new("cmd-c", CopyFiles, ctx),
            KeyBinding::new("cmd-v", PasteFiles, ctx),
        ]);
        search::bind_keys(cx);
        selectable_text::bind_keys(cx);
        folder::keyboard::bind_keys(cx);
        explorer::bind_workflow_keys(cx);
        explorer::activity::bind_trigger_keys(cx);
        folder::display_settings::bind_keys(cx);
        folder::search_filters::bind_keys(cx);
        folder::context_menu::bind_keys(cx);
        cx.on_action(|_: &Quit, cx| explorer::request_quit(cx));
        operation_center::init(cx);
        if startup.is_empty() {
            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            cx.open_window(window_chrome::window_options(bounds, "Skylis"), |w, cx| {
                cx.new(|cx| explorer::Explorer::new(w, cx))
            })
            .expect("failed to open window");
        } else {
            let restore = !session::explicit_launch(launch_request::current());
            for saved in startup {
                let options = session::window_options(&saved, cx);
                cx.open_window(options, move |w, cx| {
                    cx.new(|cx| {
                        if restore {
                            explorer::Explorer::restore(saved, w, cx)
                        } else {
                            explorer::Explorer::new(w, cx)
                        }
                    })
                })
                .expect("failed to restore window");
            }
        }
        cx.spawn(async move |cx| {
            while let Ok(urls) = url_rx.recv().await {
                let mut requests = Vec::new();
                for raw in urls.into_iter().take(url_launch::MAX_URLS_PER_BATCH) {
                    match url_launch::parse_open_url(&raw) {
                        Ok(req) => requests.push(req),
                        Err(error) => eprintln!("Skylis: ignored external URL: {error}"),
                    }
                }
                if requests.is_empty() {
                    continue;
                }
                let resolved = cx
                    .background_executor()
                    .spawn(async move {
                        let mut verified: Vec<_> = requests
                            .into_iter()
                            .map(url_launch::verify_and_consume_finder_ticket)
                            .map(url_launch::resolve_target)
                            .collect();
                        // Attach at most one Finder tab-close handoff per batch to avoid duplicate closes.
                        let last_switch = verified.iter().rposition(|r| r.from_finder_switch);
                        for (idx, req) in verified.iter_mut().enumerate() {
                            if req.from_finder_switch && Some(idx) != last_switch {
                                req.from_finder_switch = false;
                            }
                        }
                        verified
                    })
                    .await;
                let _ = cx.update(|cx| {
                    for request in resolved {
                        let target_window = cx
                            .active_window()
                            .and_then(|w| w.downcast::<explorer::Explorer>())
                            .or_else(|| {
                                cx.windows()
                                    .into_iter()
                                    .find_map(|w| w.downcast::<explorer::Explorer>())
                            });
                        if let Some(handle) = target_window {
                            let _ = handle.update(cx, |explorer, window, cx| {
                                explorer.open_external_request(request, window, cx);
                            });
                        } else {
                            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
                            let _ = cx.open_window(
                                window_chrome::window_options(bounds, "Skylis"),
                                move |w, cx| {
                                    cx.new(|cx| {
                                        explorer::Explorer::new_with_external_request(
                                            request, w, cx,
                                        )
                                    })
                                },
                            );
                        }
                    }
                    cx.activate(true);
                });
            }
        })
        .detach();
        cx.activate(true);
    });
}

mod media;

mod file_operations;
