use super::*;
use crate::settings::{Preferences, SharedPreferences};
use explorer_core::platform::{MountedDrive, Place, PlaceIcon};
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};

fn fixture(cx: &mut TestAppContext) -> (WindowHandle<Explorer>, DriveId) {
    cx.background_executor.allow_parking();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .last()
        .unwrap()
        .to_owned();
    let id = crate::cloud_drive::probe(&root).expect("local project drive");
    cx.update(|cx| {
        crate::motion_preferences::set_reduce_motion_for_test(cx, true);
        crate::folder::context_menu::bind_keys(cx);
        cx.bind_keys([
            gpui::KeyBinding::new("ctrl-t", NewTab, Some("ExplorerTabs")),
            gpui::KeyBinding::new("ctrl-n", NewWindow, Some("ExplorerTabs")),
            gpui::KeyBinding::new("ctrl-w", CloseTab, Some("ExplorerTabs")),
        ]);
        let prefs =
            cx.new(|cx| Preferences::new((Default::default(), Some("memory-only".into())), cx));
        // The test preferences cannot write to the user's settings file.
        prefs.update(cx, |p, _| p.error = None);
        cx.set_global(SharedPreferences(prefs));
    });
    let window = cx.add_window(|w, cx| {
        let icons = cx.new(ShellIcons::new);
        let tab =
            cx.new(|cx| FolderView::new(Location::Home, ThemeMode::Light, icons.clone(), w, cx));
        Explorer::with_tabs(vec![tab], icons, ThemeMode::Light, false, w, cx)
    });
    window
        .update(cx, |_, w, cx| {
            w.activate_window();
            crate::macos_volumes::init(cx).update(cx, |monitor, cx| {
                monitor.apply_snapshot(
                    crate::macos_volumes::VolumeSnapshot {
                        drives: vec![MountedDrive::fixed(Place {
                            label: "Fixture".into(),
                            path: root,
                            icon: PlaceIcon::Drive,
                        })],
                        space: None,
                        renames: vec![],
                    },
                    cx,
                );
            });
        })
        .unwrap();
    (window, id)
}

fn redraw(visual: &mut VisualTestContext) {
    visual.run_until_parked();
    visual.update(|w, cx| w.draw(cx).clear(cx));
}

fn click(visual: &mut VisualTestContext, selector: &'static str) {
    redraw(visual);
    let p = visual.debug_bounds(selector).expect(selector).center();
    visual.simulate_click(p, Modifiers::none());
    redraw(visual);
}

fn open(visual: &mut VisualTestContext, selector: &'static str) {
    redraw(visual);
    let p = visual.debug_bounds(selector).unwrap().center();
    visual.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
    visual.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
    if selector == "home-card-0" {
        click(visual, "context-menu-command-2");
    } else {
        visual.simulate_keystrokes("end enter");
        redraw(visual);
    }
    assert!(visual.debug_bounds("context-menu").is_none());
    assert!(visual.debug_bounds("settings-panel").is_none());
    let modal = visual
        .debug_bounds("drive-settings")
        .expect("drive settings");
    let viewport = visual.update(|w, _| w.viewport_size());
    assert!(
        (modal.center().x - viewport.width * 0.5).abs() <= px(1.),
        "{modal:?}"
    );
    assert!(
        (modal.center().y - viewport.height * 0.5).abs() <= px(1.),
        "{modal:?}"
    );
    for control in [
        "drive-cloud",
        "drive-prefetch-extended",
        "drive-save",
        "drive-cancel",
    ] {
        let bounds = visual.debug_bounds(control).expect(control);
        assert!(
            modal.contains(&bounds.center()),
            "{control}: {bounds:?}, {modal:?}"
        );
    }
}

#[gpui::test]
fn drive_modal_saves_only_on_confirmation_from_home_and_sidebar(cx: &mut TestAppContext) {
    let (window, id) = fixture(cx);
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(gpui::size(px(1000.), px(680.)));
    let saved = |visual: &VisualTestContext| {
        window
            .read_with(visual, |view, cx| {
                view.preferences.read(cx).value.drive_mode(id)
            })
            .unwrap()
    };
    open(&mut visual, "home-card-0");
    click(&mut visual, "drive-cloud");
    click(&mut visual, "drive-prefetch-extended");
    assert_eq!(saved(&visual), DriveMode::Local);
    visual.simulate_keystrokes("ctrl-t ctrl-n ctrl-w");
    window
        .update(&mut visual, |view, w, cx| {
            assert_eq!(view.tabs.len(), 1);
            assert_eq!(cx.windows().len(), 1);
            assert!(view.settings_focus.is_focused(w));
            assert_eq!(
                view.drive_settings.as_ref().unwrap().mode(),
                DriveMode::Extended
            );
        })
        .unwrap();
    click(&mut visual, "drive-cancel");
    assert_eq!(saved(&visual), DriveMode::Local);
    window
        .update(&mut visual, |view, w, cx| {
            assert!(!view.settings_open);
            assert!(view.focus_handle(cx).is_focused(w));
        })
        .unwrap();

    open(&mut visual, "sidebar-drive-0");
    click(&mut visual, "drive-cloud");
    click(&mut visual, "drive-save");
    assert_eq!(saved(&visual), DriveMode::Nearby);
    assert!(visual.debug_bounds("drive-settings").is_none());
    open(&mut visual, "home-card-0");
    visual.simulate_keystrokes("right enter");
    redraw(&mut visual);
    assert_eq!(saved(&visual), DriveMode::Extended);

    open(&mut visual, "sidebar-drive-0");
    click(&mut visual, "drive-prefetch-off");
    click(&mut visual, "drive-save");
    assert_eq!(saved(&visual), DriveMode::Cloud);
    open(&mut visual, "sidebar-drive-0");
    visual.simulate_keystrokes("space enter");
    redraw(&mut visual);
    assert_eq!(saved(&visual), DriveMode::Local);
}

#[gpui::test]
fn drive_modal_rejects_swapped_volumes_and_discards_dismissed_edits(cx: &mut TestAppContext) {
    let (window, id) = fixture(cx);
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(gpui::size(px(920.), px(620.)));
    for close in ["escape", "outside", "drive-settings-close"] {
        open(&mut visual, "sidebar-drive-0");
        visual.simulate_keystrokes("space right");
        match close {
            "escape" => visual.simulate_keystrokes("escape"),
            "outside" => visual.simulate_click(gpui::point(px(10.), px(12.)), Modifiers::none()),
            _ => click(&mut visual, close),
        }
        redraw(&mut visual);
        assert!(visual.debug_bounds("drive-settings").is_none());
        window
            .read_with(&visual, |view, cx| {
                assert_eq!(
                    view.preferences.read(cx).value.drive_mode(id),
                    DriveMode::Local
                );
            })
            .unwrap();
    }
    open(&mut visual, "home-card-0");
    window
        .update(&mut visual, |view, _, _| {
            view.drive_settings.as_mut().unwrap().drive = Some(DriveId {
                serial: id.serial ^ 1,
                ..id
            });
        })
        .unwrap();
    click(&mut visual, "drive-cloud");
    click(&mut visual, "drive-save");
    assert!(visual.debug_bounds("drive-settings-error").is_some());
    assert!(visual.debug_bounds("drive-save").is_none());
    window
        .read_with(&visual, |view, cx| {
            assert!(view.preferences.read(cx).value.cloud_drives.is_empty());
        })
        .unwrap();
    click(&mut visual, "drive-cancel");
}

#[gpui::test]
fn drive_modal_cancels_a_pending_save_and_reopens_without_stale_edits(cx: &mut TestAppContext) {
    let (window, id) = fixture(cx);
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(gpui::size(px(900.), px(600.)));
    open(&mut visual, "sidebar-drive-0");
    visual.simulate_keystrokes("tab space tab right");
    window
        .update(&mut visual, |view, w, cx| {
            let d = view.drive_settings.as_ref().unwrap();
            assert_eq!(d.mode(), DriveMode::Extended);
            view.probe_settings_drive(true, w, cx);
            assert!(view.drive_settings.as_ref().unwrap().pending.is_some());
            view.close_settings(w, cx);
            view.open_settings(None, w, cx);
        })
        .unwrap();
    redraw(&mut visual);
    assert!(visual.debug_bounds("drive-settings").is_none());
    assert!(visual.debug_bounds("settings-panel").is_some());
    window
        .read_with(&visual, |view, cx| {
            assert_eq!(
                view.preferences.read(cx).value.drive_mode(id),
                DriveMode::Local
            );
        })
        .unwrap();
}

#[gpui::test]
fn drive_modal_keeps_footer_in_a_short_window(cx: &mut TestAppContext) {
    let (window, _) = fixture(cx);
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(gpui::size(px(900.), px(600.)));
    open(&mut visual, "home-card-0");
    visual.simulate_resize(gpui::size(px(380.), px(250.)));
    redraw(&mut visual);
    let panel = visual.debug_bounds("drive-settings").unwrap();
    assert!(
        panel.origin.x >= px(0.) && panel.right() <= px(380.),
        "{panel:?}"
    );
    assert!(
        panel.origin.y >= px(0.) && panel.bottom() <= px(250.),
        "{panel:?}"
    );
    let close = visual.debug_bounds("drive-settings-close").unwrap();
    let cancel = visual.debug_bounds("drive-cancel").unwrap();
    assert!(
        cancel.origin.y > close.bottom() && panel.bottom() >= cancel.bottom(),
        "{cancel:?}, {panel:?}"
    );
    click(&mut visual, "drive-cancel");
    assert!(visual.debug_bounds("drive-settings").is_none());
}
