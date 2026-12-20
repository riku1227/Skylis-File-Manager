use super::super::context_menu::Command;
use super::*;
use crate::operation_center::{JobBackend, JobStatus};
use crate::settings::{Preferences, SharedPreferences};
use gpui::{EntityInputHandler, KeyBinding, TestAppContext, WindowHandle};
use std::fs;

fn wait_for(
    cx: &mut TestAppContext,
    window: WindowHandle<FolderView>,
    ready: impl Fn(&FolderView) -> bool,
) {
    for _ in 0..300 {
        cx.run_until_parked();
        if window.read_with(cx, |view, _| ready(view)).unwrap() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "timed out, notice and dialog error: {:?}",
        window.read_with(cx, |v, _| (
            v.notice.clone(),
            v.group_dialog.as_ref().map(|d| d.error.clone())
        ))
    );
}

fn fixture(cx: &mut TestAppContext, root: &Path) -> WindowHandle<FolderView> {
    cx.update(|cx| {
        cx.set_reduce_motion(true);
        let mut settings = crate::settings_data::Settings::default();
        settings.naming.folders.custom = Some("整理_{NUMBER}".into());
        settings.naming.folders.customized = true;
        settings.use_legacy_os_io = true;
        let prefs = cx.new(|cx| Preferences::new((settings, Some("memory only".into())), cx));
        cx.set_global(SharedPreferences(prefs));
        cx.bind_keys([
            KeyBinding::new("escape", ClearSearch, Some("Explorer")),
            KeyBinding::new("enter", OpenSelected, Some("Explorer")),
            KeyBinding::new("down", SelectNext, Some("Explorer")),
        ]);
        context_menu::bind_keys(cx);
    });
    fs::create_dir(root.join("整理_001")).unwrap();
    fs::create_dir(root.join("写真")).unwrap();
    fs::write(root.join("写真/nested"), "nested").unwrap();
    fs::write(root.join("note.txt"), "note").unwrap();
    fs::write(root.join("keep.txt"), "keep").unwrap();
    let window = super::super::tests::workflow_window(cx);
    window
        .update(cx, |view, w, cx| {
            view.navigate(Location::Folder(root.to_owned()), w, cx);
        })
        .unwrap();
    wait_for(cx, window, |v| !v.loading);
    window
        .update(cx, |view, _, cx| {
            let index = view
                .visible
                .iter()
                .position(|&i| view.entries[i].name == "note.txt")
                .unwrap();
            view.select(index, cx);
            view.multi_selection.insert(root.join("写真"));
        })
        .unwrap();
    window
}

fn open_dialog(cx: &mut TestAppContext, window: WindowHandle<FolderView>) {
    let row = window
        .update(cx, |view, w, cx| {
            view.keyboard_context_menu(&ShowContextMenu, w, cx);
            view.menu_commands()
                .iter()
                .position(|&(label, command)| {
                    command == Command::GroupSelected
                        && label == "選択項目を新しいフォルダーにまとめる"
                })
                .unwrap()
        })
        .unwrap();
    cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
        .unwrap();
    if window.read_with(cx, |v, _| v.list_gallery()).unwrap() {
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        // Cut is Windows-only. Copy precedes the grouping command on both platforms.
        let command = visual
            .debug_bounds(match row {
                1 => "context-menu-command-1",
                2 => "context-menu-command-2",
                _ => panic!("unexpected grouping row {row}"),
            })
            .unwrap();
        visual.simulate_click(command.center(), gpui::Modifiers::none());
    } else {
        for _ in 0..row {
            cx.simulate_keystrokes(window.into(), "down");
        }
        cx.simulate_keystrokes(window.into(), "enter");
    }
    assert!(
        window
            .read_with(cx, |v, _| v.group_dialog.is_some())
            .unwrap()
    );
    wait_for(cx, window, |v| {
        v.group_dialog
            .as_ref()
            .is_some_and(|d| d.selection.is_some())
    });
    cx.update_window(window.into(), |_, w, cx| w.draw(cx).clear(cx))
        .unwrap();
}

#[gpui::test]
fn draft_cancel_and_edited_name_in_list_and_gallery(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let window = fixture(cx, root);
    open_dialog(cx, window);
    window
        .update(cx, |view, w, cx| {
            let input = view.group_dialog.as_ref().unwrap().input.clone();
            assert!(input.focus_handle(cx).is_focused(w));
            assert_eq!(input.read(cx).content.as_ref(), "整理_002");
            input.update(cx, |i, cx| {
                i.replace_and_mark_text_in_range(None, "編", None, w, cx)
            });
            view.submit_group(w, cx);
            view.cancel_group(w, cx);
            assert!(view.group_dialog.is_some());
            input.update(cx, |i, cx| i.unmark_text(w, cx));
            w.focus(&view.focus, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, w, cx| {
            let input = &view.group_dialog.as_ref().unwrap().input;
            w.focus(&input.focus_handle(cx), cx);
        })
        .unwrap();
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |view, _, cx| {
            assert!(view.group_dialog.is_none());
            assert_eq!(view.operations.read(cx).snapshots().count(), 0);
            assert_eq!(view.multi_selection.len(), 2);
            view.gallery_override = Some(true);
            view.gallery = true;
            view.apply_grouping();
        })
        .unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 4);
    open_dialog(cx, window);
    window
        .update(cx, |view, w, cx| {
            assert!(view.list_gallery());
            let input = view.group_dialog.as_ref().unwrap().input.clone();
            input.update(cx, |i, cx| i.set_text("../outside".into(), false, w, cx));
            view.submit_group(w, cx);
            assert!(view.group_dialog.as_ref().unwrap().error.is_some());
            assert_eq!(view.operations.read(cx).snapshots().count(), 0);
            input.update(cx, |i, cx| i.set_text("まとめ".into(), false, w, cx));
        })
        .unwrap();
    cx.simulate_keystrokes(window.into(), "enter");
    wait_for(cx, window, |v| {
        !v.loading && v.selected_name().as_deref() == Some("まとめ")
    });
    window
        .read_with(cx, |view, cx| {
            assert_eq!(view.multi_selection, [root.join("まとめ")].into());
            let job = view.operations.read(cx).snapshots().next().unwrap();
            assert_eq!(job.status, JobStatus::Completed);
            assert_eq!(job.backend, JobBackend::Builtin);
        })
        .unwrap();
    assert_eq!(fs::read(root.join("まとめ/note.txt")).unwrap(), b"note");
    assert_eq!(
        fs::read(root.join("まとめ/写真/nested")).unwrap(),
        b"nested"
    );
    assert!(!root.join("写真").exists() && !root.join("note.txt").exists());
    assert_eq!(fs::read(root.join("keep.txt")).unwrap(), b"keep");
    assert!(root.join("整理_001").is_dir());
    assert!(!root.join("整理_002").exists());
}

#[gpui::test]
fn racing_folder_cannot_merge_and_replaced_sources_are_reported(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let window = fixture(cx, root);
    open_dialog(cx, window);
    fs::create_dir(root.join("整理_002")).unwrap();
    fs::write(root.join("整理_002/note.txt"), "keep existing").unwrap();
    cx.simulate_keystrokes(window.into(), "enter");
    wait_for(cx, window, |v| {
        v.notice.as_deref().is_some_and(|n| n.contains("同じ名前"))
    });
    assert_eq!(
        fs::read(root.join("整理_002/note.txt")).unwrap(),
        b"keep existing"
    );
    assert_eq!(fs::read(root.join("note.txt")).unwrap(), b"note");
    assert!(!root.join("整理_002/写真").exists());
    assert!(!root.join("整理_003").exists());

    open_dialog(cx, window);
    fs::rename(root.join("note.txt"), root.join("original")).unwrap();
    fs::write(root.join("note.txt"), "replacement").unwrap();
    cx.simulate_keystrokes(window.into(), "enter");
    wait_for(cx, window, |v| {
        v.notice
            .as_deref()
            .is_some_and(|n| n.contains("アクティビティ"))
            && v.multi_selection.len() == 1
            && v.multi_selection.contains(&root.join("note.txt"))
    });
    window
        .read_with(cx, |view, cx| {
            let destination = root.join("整理_003");
            let job = view
                .operations
                .read(cx)
                .snapshots()
                .find(|job| job.destination.as_ref() == Some(&destination))
                .unwrap();
            assert_eq!(job.status, JobStatus::CompletedWithIssues);
            assert_eq!(job.issues().len(), 1);
            assert_eq!(
                job.issues()[0].item.as_deref(),
                root.join("note.txt").to_str()
            );
        })
        .unwrap();
    assert_eq!(fs::read(root.join("original")).unwrap(), b"note");
    assert_eq!(fs::read(root.join("note.txt")).unwrap(), b"replacement");
    assert!(!root.join("整理_003/note.txt").exists());
    assert_eq!(
        fs::read(root.join("整理_003/写真/nested")).unwrap(),
        b"nested"
    );
}

#[gpui::test]
fn only_normal_sibling_selections_offer_grouping(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let window = fixture(cx, root);
    window
        .update(cx, |view, w, cx| {
            view.keyboard_context_menu(&ShowContextMenu, w, cx);
            let offered = |v: &FolderView| {
                v.menu_commands()
                    .iter()
                    .any(|(_, cmd)| *cmd == Command::GroupSelected)
            };
            assert!(offered(view));
            view.multi_selection.remove(&root.join("写真"));
            assert!(!offered(view));
            view.multi_selection.insert(root.join("写真/nested"));
            assert!(!offered(view));
            view.multi_selection.remove(&root.join("写真/nested"));
            view.multi_selection.insert(root.join("写真"));
            view.query = "photo".into();
            assert!(!offered(view));
            view.query.clear();
            view.history = History::new(Location::Archive {
                archive: root.join("test.zip"),
                prefix: String::new(),
            });
            assert!(!offered(view));
            view.history = History::new(Location::Home);
            assert!(!offered(view));
        })
        .unwrap();
}
