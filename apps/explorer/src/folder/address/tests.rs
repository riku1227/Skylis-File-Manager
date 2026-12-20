use super::*;
use crate::folder::tests::workflow_window;
use gpui::KeyBinding;

fn editor(cx: &mut gpui::TestAppContext, base: &Path) -> gpui::WindowHandle<FolderView> {
    cx.update(|cx| {
        crate::search::bind_keys(cx);
        let context = Some("Explorer");
        cx.bind_keys([
            KeyBinding::new("down", SelectNext, context),
            KeyBinding::new("up", SelectPrev, context),
            KeyBinding::new("escape", ClearSearch, context),
            KeyBinding::new("enter", OpenSelected, context),
        ]);
    });
    let window = workflow_window(cx);
    window
        .update(cx, |view, w, cx| {
            view.history = History::new(Location::Folder(base.to_owned()));
            view.edit_address(&EditAddress, w, cx);
        })
        .unwrap();
    window
}

fn draft(window: gpui::WindowHandle<FolderView>, cx: &mut gpui::TestAppContext, text: &str) {
    window
        .update(cx, |view, w, cx| {
            view.address
                .update(cx, |input, cx| input.set_text(text.into(), false, w, cx));
        })
        .unwrap();
    cx.run_until_parked();
}

fn settle(cx: &mut gpui::TestAppContext) {
    cx.background_executor.advance_clock(DEBOUNCE);
    cx.run_until_parked();
}

#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn address_completion_keeps_quotes_navigates_and_dismisses_without_losing_the_draft(
    cx: &mut gpui::TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("制作 素材");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("表紙.png"), []).unwrap();
    std::fs::write(temp.path().join("制作.txt"), []).unwrap();
    let window = editor(cx, &local_test_path(temp.path()));
    settle(cx);
    window
        .update(cx, |view, _, _| assert!(view.address_state.task.is_none()))
        .unwrap();
    draft(window, cx, "\"制作\"");
    settle(cx);
    cx.simulate_keystrokes(window.into(), "up");
    window
        .update(cx, |view, _, _| {
            assert_eq!(view.address_state.suggestions.len(), 2);
            assert_eq!(view.address_state.selected, Some(1));
            assert_eq!(view.selected, None);
        })
        .unwrap();
    {
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        let selected = visual
            .debug_bounds("address-suggestion-1")
            .unwrap()
            .center();
        let other = visual
            .debug_bounds("address-suggestion-0")
            .unwrap()
            .center();
        visual.update(|w, _| {
            let scale = w.scale_factor();
            let highlight = gpui::Background::from(Theme::light().c("selection.bg"));
            assert!(w.painted_quads().iter().any(|q| {
                q.background == highlight
                    && q.bounds.contains(&selected.scale(scale))
                    && !q.bounds.contains(&other.scale(scale))
            }));
        });
    }
    cx.simulate_keystrokes(window.into(), "down tab");
    let quoted = format!("\"制作 素材{}\"", std::path::MAIN_SEPARATOR);
    window
        .update(cx, |view, w, cx| {
            assert_eq!(view.address.read(cx).content.as_ref(), quoted);
            view.address.update(cx, |input, cx| {
                input.replace_text_in_range(None, "表", w, cx)
            });
        })
        .unwrap();
    cx.run_until_parked();
    settle(cx);
    window
        .update(cx, |view, _, _| {
            assert_eq!(view.address_state.suggestions[0].name, "表紙.png");
        })
        .unwrap();
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |view, w, cx| {
            assert!(view.address_state.suggestions.is_empty());
            assert!(view.editing_address && view.address.focus_handle(cx).is_focused(w));
            assert!(view.address.read(cx).content.ends_with("表\""));
        })
        .unwrap();
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |view, w, _| {
            assert!(!view.editing_address);
            assert!(view.focus.is_focused(w));
        })
        .unwrap();
}

#[cfg(any(windows, target_os = "macos"))]
#[gpui::test]
fn address_replaces_old_candidates_and_accepts_a_click_without_blurring(
    cx: &mut gpui::TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    for i in 0..12 {
        std::fs::write(temp.path().join(format!("Alpha {i}.txt")), []).unwrap();
    }
    std::fs::write(temp.path().join("Beta.txt"), []).unwrap();
    let window = editor(cx, &local_test_path(temp.path()));
    draft(window, cx, "alpha");
    settle(cx);
    let old = window
        .read_with(cx, |v, _| {
            assert_eq!(v.address_state.suggestions.len(), MAX_SUGGESTIONS);
            v.address_state.generation.clone()
        })
        .unwrap();
    draft(window, cx, "b");
    assert!(old.is_cancelled());
    window
        .update(cx, |v, _, _| {
            assert!(v.address_state.suggestions.is_empty())
        })
        .unwrap();
    settle(cx);
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let menu = visual.debug_bounds("address-suggestions").unwrap();
    let field = visual.debug_bounds("breadcrumbs").unwrap();
    assert!(menu.top() >= field.bottom());
    let item = visual.debug_bounds("address-suggestion-0").unwrap();
    visual.simulate_click(item.center(), gpui::Modifiers::none());
    window
        .update(&mut visual, |v, w, cx| {
            assert_eq!(v.address.read(cx).content.as_ref(), "Beta.txt");
            assert!(v.address.focus_handle(cx).is_focused(w));
        })
        .unwrap();
    assert!(visual.debug_bounds("address-suggestions").is_none());
}

// macOS normally exposes the temporary directory through the /var symlink,
// which the automatic scan policy correctly refuses to follow.
fn local_test_path(path: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        path.canonicalize().unwrap()
    } else {
        path.to_owned()
    }
}

#[gpui::test]
fn address_ime_and_tab_switch_cancel_pending_completions(cx: &mut gpui::TestAppContext) {
    let window = editor(cx, Path::new(env!("CARGO_MANIFEST_DIR")));
    draft(window, cx, "Cargo");
    window
        .update(cx, |view, w, cx| {
            view.address.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(Some(0..5), "資料", Some(2..2), w, cx);
            });
        })
        .unwrap();
    cx.simulate_keystrokes(window.into(), "up down tab enter escape");
    settle(cx);
    window
        .update(cx, |view, w, cx| {
            assert!(view.editing_address && view.address.read(cx).is_composing());
            assert!(view.address_state.task.is_none());
            assert!(view.address_error.is_none());
            view.address
                .update(cx, |input, cx| input.unmark_text(w, cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _, cx| {
            assert!(view.address_state.task.is_some());
            view.deactivate_for_switch(true, cx);
        })
        .unwrap();
    settle(cx);
    window
        .update(cx, |view, _, _| {
            assert!(!view.editing_address);
            assert!(view.address_state.suggestions.is_empty());
        })
        .unwrap();
}

#[gpui::test]
fn address_edit_invalidates_a_submitted_path_before_validation_returns(
    cx: &mut gpui::TestAppContext,
) {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    let window = editor(cx, base);
    draft(window, cx, "src/main.rs");
    window
        .update(cx, |v, w, cx| {
            v.submit_address(w, cx);
            assert!(v.address_pending);
            v.address.update(cx, |input, cx| {
                input.set_text("missing".into(), false, w, cx)
            });
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |v, w, cx| {
            assert_eq!(v.path(), Some(base));
            assert!(v.address.focus_handle(cx).is_focused(w));
            assert_eq!(v.address.read(cx).content.as_ref(), "missing");
            assert!(!v.address_pending && v.address_error.is_none());
        })
        .unwrap();
}

#[gpui::test]
async fn address_file_enter_reveals_in_parent_then_reuses_the_listing(
    cx: &mut gpui::TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let parent = local_test_path(temp.path()).join("制作 素材");
    std::fs::create_dir(&parent).unwrap();
    let file = parent.join("表紙.exe");
    std::fs::write(&file, []).unwrap();
    std::fs::write(parent.join("other.txt"), []).unwrap();
    let window = editor(cx, temp.path());
    draft(window, cx, &format!("\"{}\"", file.display()));
    cx.simulate_keystrokes(window.into(), "enter");
    let tab = window.entity(cx).unwrap();
    cx.condition(&tab, |v, _| !v.address_pending && !v.loading)
        .await;
    window
        .update(cx, |v, w, cx| {
            assert_eq!(v.path(), Some(parent.as_path()));
            assert_eq!(v.selected_entry().unwrap().path, file);
            assert!(v.multi_selection.contains(&file));
            assert!(!v.editing_address);
            assert!(v.focus.is_focused(w));
            assert!(v.history.can_go_back());
            v.query = "表紙".into();
            v.rebuild_visible(None);
            v.edit_address(&EditAddress, w, cx);
        })
        .unwrap();
    #[cfg(any(windows, target_os = "macos"))]
    {
        draft(window, cx, "othe");
        settle(cx);
        cx.simulate_keystrokes(window.into(), "down enter");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        draft(window, cx, "other.txt");
        cx.simulate_keystrokes(window.into(), "enter");
    }
    window
        .update(cx, |v, w, cx| {
            assert!(v.query.is_empty());
            assert_eq!(v.visible.len(), 2);
            assert_eq!(v.selected_entry().unwrap().name, "other.txt");
            v.go_back(&GoBack, w, cx);
            assert_eq!(v.path(), Some(temp.path()));
        })
        .unwrap();
}

#[gpui::test]
fn address_reveal_recenters_the_selected_file_after_later_batches(cx: &mut gpui::TestAppContext) {
    use crate::folder::tests::workflow_entries;
    let window = workflow_window(cx);
    window
        .update(cx, |v, _, cx| {
            let mut target = workflow_entries(&["main.rs"]);
            target[0].hidden = true;
            v.configure_launch(Some("main.rs".into()), None, None, cx);
            v.on_listing_event(ListingEvent::Batch(target), cx);
            assert_eq!(v.selected, Some(0));
            v.on_listing_event(
                ListingEvent::Batch(workflow_entries(&["assets.rs", "folder.rs"])),
                cx,
            );
            v.finish_launch(cx);
            assert_eq!(v.selected, Some(2));
            assert_eq!(
                v.scroll
                    .0
                    .borrow()
                    .deferred_scroll_to_item
                    .unwrap()
                    .item_index,
                2
            );
            assert!(!v.show_hidden);
        })
        .unwrap();
}

#[cfg(windows)]
#[test]
fn address_skips_unc_and_configured_cloud_drives_before_any_lookup() {
    assert!(!allow_completion(Path::new(r"\\host\share\folder"), &[]));
    assert!(!allow_completion(Path::new(r"c:\photos"), b"C"));
}
