//! The active tab predicts from its own sorted, filtered rows. Photos receives
//! the original path and does not report subsequent navigation back to us.
use super::*;
use crate::{
    media::is_image_path,
    settings_data::{DriveId, DriveMode},
};
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    pub(super) expected: Option<DriveId>,
    probe: Option<Task<()>>,
    pub(super) mounted: Option<DriveId>,
    scope: MediaScope,
    last: Option<Intent>,
    external: Option<PathBuf>,
    debounce: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Intent {
    drive: DriveId,
    mode: DriveMode,
    selected: Option<usize>,
    preview: bool,
    external: bool,
}

impl State {
    pub(super) fn cloud_or_pending(&self) -> bool {
        // An inconclusive probe must not enable recursive work. Only a
        // positively identified replacement may resume ordinary defaults.
        self.expected.is_some() && (self.mounted.is_none() || self.mounted == self.expected)
    }

    pub(super) fn rebuild(&mut self) {
        self.scope.cancel();
        self.debounce = None;
        self.last = None;
    }

    pub(super) fn stop(&mut self) {
        self.rebuild();
        self.external = None;
    }

    pub(super) fn open_external(&mut self, path: &Path) {
        // The first batch can be opened before drive detection and final sorting.
        self.rebuild();
        self.external = Some(path.to_owned());
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.scope.cancel();
    }
}

impl FolderView {
    pub(super) fn set_media_drive(&mut self, drive: Option<DriveId>, wait: bool) {
        for scope in [
            &mut self.media_scope,
            &mut self.inspector_scope,
            &mut self.preview_scope,
        ] {
            scope.drive = drive;
            scope.wait_for_drive = wait;
        }
        self.prefetch.scope.drive = drive;
    }

    /// Check only configured letters. Dropping State on navigation cancels
    /// delivery of outstanding probes, even when a driver is slow to respond.
    pub(super) fn sync_cloud_drive(&mut self, cx: &mut Context<Self>) {
        if self.session_deferred || !self.descendants.visible {
            return;
        }
        let expected = cx
            .try_global::<crate::settings::SharedPreferences>()
            .and_then(|preferences| {
                let saved = &preferences.0.read(cx).value.cloud_drives;
                if saved.is_empty() {
                    return None;
                }
                let letter = crate::cloud_drive::drive_letter(self.path()?)?;
                saved
                    .iter()
                    .find(|(id, _)| id.letter == letter)
                    .map(|(id, _)| *id)
            });
        if expected == self.prefetch.expected {
            self.sync_prefetch(cx);
            return;
        }
        self.prefetch = State::default();
        self.prefetch.expected = expected;
        // Let the ordinary thumbnail and preview queues share verified cache
        // keys with prefetch. Keep an already visible gallery while editing.
        self.set_media_drive(self.media_scope.drive, expected.is_some() && self.loading);
        cx.notify();
        if expected.is_none() {
            return;
        }
        self.hold_automatic_search(cx);
        let path = self.path().unwrap().to_owned();
        let worker = cx
            .background_executor()
            .spawn(async move { crate::cloud_drive::probe(&path) });
        self.prefetch.probe = Some(cx.spawn(async move |view, cx| {
            let actual = worker.await;
            let _ = view.update(cx, |view, cx| {
                view.prefetch.probe = None;
                view.prefetch.mounted = actual;
                view.set_media_drive(actual, false);
                cx.notify();
            });
        }));
    }

    fn prefetch_intent(&self, cx: &App) -> Option<Intent> {
        let drive = self.prefetch.mounted?;
        if self.prefetch.expected != Some(drive)
            || self.loading
            || self.error.is_some()
            || self.path().is_none()
            || !self.descendants.visible
            || self.recursive_search()
            || self.multi_selection.len() > 1
            || self.operations.read(cx).has_active()
            || self.marquee_in_progress()
        {
            return None;
        }
        let mode = cx
            .try_global::<crate::settings::SharedPreferences>()?
            .0
            .read(cx)
            .value
            .drive_mode(drive);
        if mode.prefetch_limits().is_none()
            || self
                .selected
                .is_some_and(|_| !self.selected_entry().is_some_and(eligible))
        {
            return None;
        }
        Some(Intent {
            drive,
            mode,
            selected: self.selected,
            preview: self.preview_open,
            external: self.prefetch.external.is_some()
                && self.prefetch.external.as_ref() == self.selected_entry().map(|e| &e.path)
                && !self.preview_open,
        })
    }

    pub(super) fn sync_prefetch(&mut self, cx: &mut Context<Self>) {
        let intent = self.prefetch_intent(cx);
        if self.prefetch.last == intent {
            return;
        }
        let previous = self.prefetch.last.and_then(|i| i.selected);
        self.prefetch.rebuild();
        if !intent.is_some_and(|intent| intent.external) {
            self.prefetch.external = None;
        }
        let Some(intent) = intent else { return };
        self.prefetch.last = Some(intent);
        let backwards =
            !intent.external && matches!((previous, intent.selected), (Some(p), Some(s)) if s < p);
        // Don't start downloads for transient keyboard selections or folders passed through.
        let delay = if intent.preview {
            90
        } else if intent.external {
            350
        } else {
            240
        };
        self.prefetch.debounce = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.prefetch_intent(cx) != Some(intent) {
                    return;
                }
                let targets = plan(&view.entries, &view.visible, intent, backwards);
                view.media.update(cx, |media, _| {
                    media.prefetch_images(targets.into_iter(), &view.prefetch.scope);
                });
            });
        }));
    }
}

fn eligible(e: &Entry) -> bool {
    e.kind == EntryKind::File && !e.hidden && is_image_path(&e.path)
}

// No new filesystem lookups. Bound the metadata we inspect even for very sparse folders.
fn plan<'a>(
    entries: &'a [Entry],
    visible: &[usize],
    intent: Intent,
    backwards: bool,
) -> Vec<(&'a Entry, bool)> {
    let Some((count, mut remaining)) = intent.mode.prefetch_limits() else {
        return Vec::new();
    };
    let at = |ix: &usize| &entries[*ix];
    let anchor = match intent.selected {
        Some(ix) if visible.get(ix).is_some_and(|i| eligible(at(i))) => ix,
        Some(_) => return Vec::new(),
        None => {
            // Unselected mixed document folders should not download incidental images.
            let first = visible.partition_point(|i| at(i).is_dir_like());
            if !crate::media::should_use_gallery(visible[first..].iter().take(200).map(at)) {
                return Vec::new();
            }
            first
        }
    };
    let mut out = Vec::with_capacity(count);
    let mut add = |e: &'a Entry, neighbor: bool| {
        if let Some(size @ 1..=crate::media::PREFETCH_FILE_LIMIT) = e.size
            && size <= remaining
            && eligible(e)
        {
            remaining -= size;
            out.push((e, intent.preview && neighbor && out.len() < 2));
        }
        out.len() == count || remaining == 0
    };

    if intent.selected.is_none() {
        for e in visible[anchor..].iter().take(512).map(at) {
            if add(e, false) {
                break;
            }
        }
        return out;
    }
    // Photos and the preview window are already fetching the current file.
    if !intent.external && !intent.preview && add(at(&visible[anchor]), false) {
        return out;
    }
    let side = |back: bool| {
        (1..=512)
            .map_while(move |distance| {
                let ix = if back {
                    anchor.checked_sub(distance)?
                } else {
                    anchor + distance
                };
                visible.get(ix).map(at)
            })
            .filter(|e| eligible(e))
    };
    let (mut ahead, mut behind) = (side(backwards), side(!backwards));
    // Give the direction of travel three slots for every one behind the cursor.
    for i in 0.. {
        let next = if i % 4 == 3 {
            behind.next().or_else(|| ahead.next())
        } else {
            ahead.next().or_else(|| behind.next())
        };
        let Some(e) = next else { break };
        if add(e, true) {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(i: usize) -> Entry {
        let name = format!("photo-{i}.jpg");
        Entry::virtual_entry(
            name.clone(),
            PathBuf::from(name),
            EntryKind::File,
            Some(1024),
            None,
        )
    }
    const DRIVE: DriveId = DriveId {
        letter: b'P',
        serial: 1,
        fingerprint: 2,
    };

    fn start() -> Intent {
        Intent {
            drive: DRIVE,
            mode: DriveMode::Nearby,
            selected: None,
            preview: false,
            external: false,
        }
    }

    #[test]
    fn cloud_does_not_charge_the_photos_image_to_the_next_batch() {
        let mut files: Vec<_> = (0..2).map(image).collect();
        files[0].size = Some(20 * 1024 * 1024);
        files[1].size = Some(15 * 1024 * 1024);
        let intent = Intent {
            selected: Some(0),
            external: true,
            ..start()
        };
        let pending = plan(&files, &[0, 1], intent, false);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0.path, files[1].path);
    }

    #[gpui::test]
    fn cloud_probe_waits_for_deferred_tab_activation(cx: &mut gpui::TestAppContext) {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let drive = crate::cloud_drive::probe(&folder).unwrap();
        cx.update(|cx| {
            let mut value = crate::settings_data::Settings::default();
            value.set_drive_mode(drive, DriveMode::Cloud);
            let settings = cx.new(|cx| {
                crate::settings::Preferences::new((value, Some("memory-only".into())), cx)
            });
            cx.set_global(crate::settings::SharedPreferences(settings));
        });
        let window = crate::folder::tests::workflow_window(cx);
        window
            .update(cx, |view, _, cx| {
                view.session_deferred = true;
                view.sync_cloud_drive(cx);
                assert!(view.prefetch.probe.is_none());
                view.session_deferred = false;
                view.sync_cloud_drive(cx);
                assert!(view.prefetch.probe.is_some());
                assert!(view.prefetch.cloud_or_pending());
                view.prefetch.mounted = Some(DriveId {
                    serial: drive.serial ^ 1,
                    ..drive
                });
                assert!(!view.prefetch.cloud_or_pending());
                assert!(view.prefetch_intent(cx).is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn cloud_preferences_apply_to_the_current_folder_when_settings_close(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::settings::{Preferences, SharedPreferences};
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let id = crate::cloud_drive::probe(&folder).unwrap();
        let prefs = cx.update(|cx| {
            let settings = crate::settings_data::Settings {
                automatic_sizes: true,
                ..Default::default()
            };
            let prefs = cx.new(|cx| Preferences::new((settings, Some("memory-only".into())), cx));
            cx.set_global(SharedPreferences(prefs.clone()));
            prefs
        });
        let window = crate::folder::tests::workflow_window(cx);
        for mode in [DriveMode::Nearby, DriveMode::Local] {
            window
                .update(cx, |view, _, cx| view.deactivate_for_switch(true, cx))
                .unwrap();
            prefs.update(cx, |prefs, cx| {
                prefs.change(|s| s.set_drive_mode(id, mode), cx)
            });
            window
                .update(cx, |view, _, cx| view.activate_session(cx))
                .unwrap();
            cx.run_until_parked();
            window
                .read_with(cx, |view, cx| {
                    assert_eq!(
                        view.prefetch.mounted,
                        (mode == DriveMode::Nearby).then_some(id)
                    );
                    assert_eq!(view.automatic_sizes_enabled(cx), mode == DriveMode::Local);
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn cloud_view_preserves_early_open_through_sort_and_stops_on_tab_switch(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut value = crate::settings_data::Settings::default();
            value.set_drive_mode(DRIVE, DriveMode::Nearby);
            let settings = cx.new(|cx| {
                crate::settings::Preferences::new((value, Some("memory-only".into())), cx)
            });
            cx.set_global(crate::settings::SharedPreferences(settings));
        });
        let window = crate::folder::tests::workflow_window(cx);
        window
            .update(cx, |view, _, cx| {
                let current = image(1);
                view.prefetch.open_external(&current.path);
                view.entries = vec![image(0), current.clone(), image(2)];
                view.rebuild_visible(Some(&current.path));
                assert!(view.prefetch_intent(cx).is_none());
                view.prefetch.mounted = Some(DRIVE);
                view.prefetch.expected = Some(DRIVE);
                let intent = view.prefetch_intent(cx).unwrap();
                assert!(intent.external && intent.selected == Some(1));
                view.sync_prefetch(cx);
                assert!(view.prefetch.debounce.is_some());
                view.deactivate_for_switch(true, cx);
                assert!(view.prefetch.debounce.is_none());
                assert!(view.prefetch_intent(cx).is_none());
                view.activate_session(cx);
                view.prefetch.mounted = None;
                assert!(view.prefetch_intent(cx).is_none());
            })
            .unwrap();
    }

    #[test]
    fn cloud_start_obeys_both_limits_and_visible_order() {
        let mut files: Vec<_> = (0..80).map(image).collect();
        let rows: Vec<_> = (0..80).rev().collect();
        let extended = Intent {
            mode: DriveMode::Extended,
            ..start()
        };
        let batch = plan(&files, &rows, start(), false);
        assert_eq!(batch.len(), 10);
        assert_eq!(batch[0].0.path, files[79].path);
        assert!(batch.iter().all(|(_, decode)| !decode));
        assert_eq!(plan(&files, &rows, extended, false).len(), 50);
        for f in &mut files {
            f.size = Some(8 * 1024 * 1024);
        }
        assert_eq!(plan(&files, &rows, start(), false).len(), 4);
        assert_eq!(plan(&files, &rows, extended, false).len(), 32);
        assert!(
            plan(
                &files,
                &rows,
                Intent {
                    mode: DriveMode::Cloud,
                    ..start()
                },
                false
            )
            .is_empty()
        );
    }

    #[test]
    fn cloud_travel_predicts_neighbors_and_skips_already_open_images() {
        let files: Vec<_> = (0..20).map(image).collect();
        let rows: Vec<_> = (0..20).collect();
        let selected = Intent {
            selected: Some(10),
            ..start()
        };
        assert_eq!(
            plan(&files, &rows, selected, false)[0].0.path,
            files[10].path
        );
        let external = Intent {
            external: true,
            ..selected
        };
        let warm = plan(&files, &rows, external, false);
        assert_eq!(warm[0].0.path, files[11].path);
        assert!(
            warm.iter()
                .all(|(f, decode)| !decode && f.path != files[10].path)
        );
        let preview = Intent {
            preview: true,
            ..selected
        };
        let back = plan(&files, &rows, preview, true);
        assert_eq!(back[0].0.path, files[9].path);
        assert_eq!(back[1].0.path, files[8].path);
        assert_eq!(back[3].0.path, files[11].path);
        assert_eq!(back.iter().filter(|(_, decode)| *decode).count(), 2);
        let last = Intent {
            selected: Some(19),
            ..preview
        };
        assert_eq!(plan(&files, &rows, last, false)[0].0.path, files[18].path);
    }

    #[test]
    fn cloud_skips_mixed_folders_non_files_and_unsafe_sizes() {
        let mut files: Vec<_> = (0..9).map(image).collect();
        files[0].kind = EntryKind::Dir;
        files[1].kind = EntryKind::Symlink;
        files[2].size = None;
        files[3].size = Some(0);
        files[4].size = Some(crate::media::PREFETCH_FILE_LIMIT + 1);
        files[5].hidden = true;
        files[6].path = "a.jpg.exe".into();
        files[7].path = "a.txt".into();
        let rows: Vec<_> = (0..9).collect();
        assert!(plan(&files, &rows, start(), false).is_empty());
        let selected = Intent {
            selected: Some(8),
            ..start()
        };
        assert_eq!(plan(&files, &rows, selected, false).len(), 1);
        assert!(
            plan(
                &files,
                &rows,
                Intent {
                    selected: Some(6),
                    ..start()
                },
                false
            )
            .is_empty()
        );
    }
}
