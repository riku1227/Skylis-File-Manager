use super::*;
use crate::settings::{Preferences, SharedPreferences};
use gpui::{Modifiers, VisualTestContext};

fn pin_window(cx: &mut gpui::TestAppContext, root: &Path) -> gpui::WindowHandle<FolderView> {
    let pins = ["a", "b", "c"].map(|p| root.join(p));
    for pin in &pins {
        std::fs::create_dir(pin).unwrap();
    }
    cx.update(|cx| {
        let settings = crate::settings_data::Settings {
            pinned_folders: pins.into(),
            ..Default::default()
        };
        let preferences = cx.new(|cx| Preferences::new((settings, Some("memory-only".into())), cx));
        cx.set_global(SharedPreferences(preferences));
    });
    super::super::tests::workflow_window(cx)
}

fn drag_pin(
    visual: &mut VisualTestContext,
    from: &'static str,
    to: &'static str,
    offset: f32,
    cancel: bool,
) {
    let start = visual.debug_bounds(from).unwrap().center();
    let mut end = visual.debug_bounds(to).unwrap().center();
    end.y += px(offset);
    visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    visual.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    let has_line = |w: &mut Window, cx: &mut App| {
        w.draw(cx).clear(cx);
        let scale = w.scale_factor();
        w.painted_quads().iter().any(|quad| {
            let edge = if offset > 0. {
                quad.border_widths.bottom
            } else {
                quad.border_widths.top
            };
            quad.bounds.contains(&end.scale(scale)) && edge == px(3.).scale(scale)
        })
    };
    visual.update(|w, cx| {
        assert!(cx.has_active_drag());
        assert_eq!(
            has_line(w, cx),
            to != "sidebar-home",
            "insertion line at {to}"
        );
    });
    if cancel {
        visual.simulate_keystrokes("escape");
        visual.update(|_, cx| assert!(!cx.has_active_drag()));
    }
    visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    visual.run_until_parked();
    visual.update(|w, cx| {
        assert!(!cx.has_active_drag());
        assert!(!has_line(w, cx));
    });
}

#[gpui::test]
fn pin_drag_reorders_both_ends_and_other_window_home(cx: &mut gpui::TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let window = pin_window(cx, root.path());
    let home = cx.add_window(|w, cx| {
        let icons = cx.new(ShellIcons::new);
        FolderView::new(Location::Home, ThemeMode::Light, icons, w, cx)
    });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    for (from, to, offset, order) in [
        ("sidebar-pin-0", "sidebar-pin-2", 10., ["b", "c", "a"]),
        ("sidebar-pin-2", "sidebar-pin-0", -10., ["a", "b", "c"]),
    ] {
        drag_pin(&mut visual, from, to, offset, false);
        for win in [window, home] {
            win.read_with(&visual, |v, cx| {
                assert_eq!(v.operations.read(cx).snapshots().count(), 0);
                assert_eq!(
                    v.pinned
                        .iter()
                        .map(|p| p.label.as_str())
                        .collect::<Vec<_>>(),
                    order
                );
                assert_eq!(
                    v.home_places()
                        .iter()
                        .take(3)
                        .map(|p| p.label.as_str())
                        .collect::<Vec<_>>(),
                    order
                );
            })
            .unwrap();
        }
        assert!(order.iter().all(|p| root.path().join(p).is_dir()));
    }
}

#[gpui::test]
fn pin_drag_outside_escape_and_same_gap_do_not_navigate_or_edit(cx: &mut gpui::TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let window = pin_window(cx, root.path());
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let original = window
        .read_with(&visual, |v, cx| {
            (
                v.path().unwrap().to_owned(),
                cx.global::<SharedPreferences>().0.read(cx).value.clone(),
            )
        })
        .unwrap();
    for (to, cancel) in [
        ("sidebar-home", false),
        ("sidebar-pin-2", true),
        ("sidebar-pin-1", false),
        ("sidebar-pin-0", false),
    ] {
        drag_pin(&mut visual, "sidebar-pin-0", to, -10., cancel);
        window
            .read_with(&visual, |v, cx| {
                assert_eq!(v.path(), Some(original.0.as_path()));
                assert_eq!(
                    cx.global::<SharedPreferences>().0.read(cx).value,
                    original.1
                );
            })
            .unwrap();
    }
    let point = visual.debug_bounds("sidebar-pin-1").unwrap().center();
    visual.simulate_click(point, Modifiers::none());
    window
        .read_with(&visual, |v, _| {
            assert_eq!(v.path(), Some(root.path().join("b").as_path()))
        })
        .unwrap();
}

#[gpui::test]
fn pin_receives_external_file_drop_without_reordering(cx: &mut gpui::TestAppContext) {
    use gpui::{FileDropEvent, InputEvent};
    let root = tempfile::tempdir().unwrap();
    let window = pin_window(cx, root.path());
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let position = visual.debug_bounds("sidebar-pin-1").unwrap().center();
    let source = root.path().join("source.txt");
    std::fs::write(&source, "test").unwrap();
    visual.update(|window, cx| {
        for event in [
            FileDropEvent::Entered {
                position,
                paths: gpui::ExternalPaths([source].into_iter().collect()),
            },
            FileDropEvent::Submit { position },
        ] {
            window.dispatch_event(event.to_platform_input(), cx);
        }
    });
    window
        .read_with(&visual, |v, cx| {
            let job = v.operations.read(cx).snapshots().next().expect("transfer");
            assert_eq!(job.destination, Some(root.path().join("b")));
            assert_eq!(v.pinned[1].label, "b");
        })
        .unwrap();
}

#[gpui::test]
fn pin_keyboard_reorder_keeps_focus_on_moved_pin(cx: &mut gpui::TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let window = pin_window(cx, root.path());
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    window
        .update(&mut visual, |v, w, cx| {
            w.focus(v.pin_remove_focus_handle(0), cx)
        })
        .unwrap();
    for (key, index) in [("ctrl-down", 1), ("ctrl-up", 0)] {
        visual.simulate_keystrokes(key);
        window
            .update(&mut visual, |v, w, _| {
                assert_eq!(v.pinned[index].label, "a");
                assert!(v.pin_remove_focus_handle(index).is_focused(w));
            })
            .unwrap();
    }
}
