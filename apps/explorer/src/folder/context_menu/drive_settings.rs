//! Per-volume preferences live in the same focus and dismissal scope as the
//! place menu. Only the explicit settings command asks Windows about a drive.
use super::*;
use crate::settings::SharedPreferences;
use crate::settings_data::{DriveId, DriveMode};

const MODES: [(DriveMode, &str); 4] = [
    (DriveMode::Local, "通常のドライブ"),
    (DriveMode::Cloud, "クラウド・先読みなし"),
    (DriveMode::Nearby, "クラウド・標準"),
    (DriveMode::Extended, "クラウド・多め"),
];

pub(super) fn limit_label(mode: DriveMode) -> &'static str {
    match mode {
        DriveMode::Local | DriveMode::Cloud => "",
        DriveMode::Nearby => "10枚 / 32 MiB",
        DriveMode::Extended => "50枚 / 256 MiB",
    }
}

#[derive(Clone)]
pub(super) struct Panel {
    letter: u8,
    drive: Option<DriveId>,
    message: &'static str,
    pub(super) pending: Option<Rc<Task<()>>>,
}

impl Panel {
    pub(super) fn commands(&self) -> Vec<(&'static str, Command)> {
        if self.drive.is_none() {
            return Vec::new();
        }
        MODES
            .map(|(mode, label)| (label, Command::SetDriveMode(mode)))
            .to_vec()
    }

    pub(super) fn header(&self, t: Theme) -> impl IntoElement {
        div()
            .id("drive-settings")
            .debug_selector(|| "drive-settings".into())
            .px(px(10.))
            .py(px(8.))
            .mb(px(4.))
            .border_b_1()
            .border_color(t.c("border.subtle"))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.c("text.primary"))
                    .child(format!("ドライブ設定　{}:", char::from(self.letter))),
            )
            .child(
                div()
                    .mt(px(5.))
                    .text_size(px(12.))
                    .text_color(t.c("text.secondary"))
                    .child(self.message),
            )
    }

    pub(super) fn checkmark(&self, command: Command, cx: &App) -> impl IntoElement {
        let checked = matches!((self.drive, command), (Some(id), Command::SetDriveMode(mode))
            if cx.global::<SharedPreferences>().0.read(cx).value.drive_mode(id) == mode);
        div().w(px(14.)).child(if checked { "✓" } else { "" })
    }
}

impl FolderView {
    pub(super) fn settings_drive_root(&self) -> Option<(u8, &Path)> {
        let path = self.context_menu.as_ref()?.place.as_ref()?.path()?;
        let letter = crate::cloud_drive::drive_letter(path)?;
        (path.parent().is_none() && self.drives.iter().any(|d| d.place.path == path))
            .then_some((letter, path))
    }

    /// Check again on apply. A user might have changed the mounted volume
    /// while the menu was open. Closing or replacing the menu drops the task.
    pub(super) fn check_settings_drive(&mut self, mode: Option<DriveMode>, cx: &mut Context<Self>) {
        let Some((letter, path)) = self.settings_drive_root() else {
            return;
        };
        let path = path.to_owned();
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        let expected = menu.drive_panel.as_ref().and_then(|panel| panel.drive);
        if mode.is_some() && expected.is_none() {
            return;
        }
        let probe = cx
            .background_executor()
            .spawn(async move { crate::cloud_drive::probe(&path) });
        let task = cx.spawn(async move |view, cx| {
            let actual = probe.await;
            let _ = Self::with_owner(&view, cx, |view, w, cx| {
                let Some(menu) = view.context_menu.as_mut() else { return };
                let Some(panel) = &mut menu.drive_panel else { return };
                panel.pending = None;
                if let Some(mode) = mode {
                    view.context_menu = None;
                    w.focus(&view.focus, cx);
                    if let Some(id) = actual.filter(|id| Some(*id) == expected) {
                        view.save_drive_mode(id, mode, cx);
                    } else {
                        view.notice = Some("ドライブを確認できなかったため設定を変更しませんでした".into());
                    }
                } else if let Some(id) = actual {
                    let current = cx.global::<SharedPreferences>().0.read(cx).value.drive_mode(id);
                    panel.drive = Some(id);
                    panel.message = "クラウドではサイズ計算と配下の検索を手動にします。画像の先読みには通信が発生します。";
                    menu.active = MODES.iter().position(|(mode, _)| *mode == current).unwrap_or_default();
                } else {
                    panel.message = "このドライブは識別できないため、クラウド設定を利用できません。";
                }
                cx.notify();
            });
        });
        menu.active = 0;
        menu.drive_panel = Some(Panel {
            letter,
            drive: None,
            message: "ドライブを確認しています…",
            pending: Some(Rc::new(task)),
        });
        cx.notify();
    }

    fn save_drive_mode(&mut self, id: DriveId, mode: DriveMode, cx: &mut Context<Self>) {
        let preferences = cx.global::<SharedPreferences>().0.clone();
        preferences.update(cx, |p, cx| {
            if p.value.drive_mode(id) == mode {
                return;
            }
            let mut next = p.value.clone();
            next.set_drive_mode(id, mode);
            if next.encode().len() > crate::settings_data::MAX_SETTINGS_BYTES {
                self.notice = Some("設定ファイルの容量を超えるため変更できません".into());
                return;
            }
            p.change(|s| *s = next, cx);
            if let Some(error) = &p.error {
                self.notice = Some(error.clone());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn cloud_drive_menu_applies_from_home_and_sidebar_and_handles_replacement(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_reduce_motion(true);
            bind_keys(cx);
            let value = crate::settings_data::Settings {
                automatic_sizes: true,
                ..Default::default()
            };
            let preferences = cx.new(|cx| {
                crate::settings::Preferences::new((value, Some("memory-only".into())), cx)
            });
            cx.set_global(SharedPreferences(preferences));
        });
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let root = folder.ancestors().last().unwrap().to_owned();
        let id = crate::cloud_drive::probe(&root).unwrap();
        let window = crate::folder::tests::workflow_window(cx);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(gpui::size(px(1000.), px(640.)));
        visual.run_until_parked();
        window
            .update(&mut visual, |view, _, cx| {
                view.history = History::new(Location::Home);
                view.drives = vec![platform::MountedDrive::fixed(Place {
                    label: "Test".into(),
                    path: root,
                    icon: platform::PlaceIcon::Drive,
                })];
                cx.notify();
            })
            .unwrap();
        let open = |visual: &mut gpui::VisualTestContext, selector: &'static str| {
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let target = visual.debug_bounds(selector).unwrap().center();
            visual.simulate_mouse_down(target, MouseButton::Right, gpui::Modifiers::none());
            visual.simulate_mouse_up(target, MouseButton::Right, gpui::Modifiers::none());
            visual.update(|w, cx| w.draw(cx).clear(cx));
            let settings = visual.debug_bounds("context-menu-command-2").unwrap();
            visual.simulate_click(settings.center(), gpui::Modifiers::none());
            visual.run_until_parked();
            visual.update(|w, cx| w.draw(cx).clear(cx));
            assert!(visual.debug_bounds("drive-settings").is_some());
            assert!(visual.debug_bounds("context-menu-command-3").is_some());
        };
        open(&mut visual, "home-card-0");
        let standard = visual.debug_bounds("context-menu-command-2").unwrap();
        visual.simulate_click(standard.center(), gpui::Modifiers::none());
        visual.run_until_parked();
        window
            .update(&mut visual, |view, _, cx| {
                assert!(view.context_menu.is_none());
                assert_eq!(
                    cx.global::<SharedPreferences>()
                        .0
                        .read(cx)
                        .value
                        .drive_mode(id),
                    DriveMode::Nearby
                );
                view.history = History::new(Location::Folder(folder));
                view.sync_cloud_drive(cx);
                assert!(!view.automatic_sizes_enabled(cx));
            })
            .unwrap();
        visual.run_until_parked();
        window
            .read_with(&visual, |view, cx| {
                assert_eq!(view.prefetch.mounted, Some(id));
                assert!(!view.automatic_sizes_enabled(cx));
            })
            .unwrap();
        open(&mut visual, "sidebar-drive-0");
        visual.simulate_keystrokes("end enter");
        visual.run_until_parked();
        window
            .read_with(&visual, |view, cx| {
                assert!(view.context_menu.is_none());
                assert_eq!(
                    cx.global::<SharedPreferences>()
                        .0
                        .read(cx)
                        .value
                        .drive_mode(id),
                    DriveMode::Extended
                );
            })
            .unwrap();

        open(&mut visual, "sidebar-drive-0");
        window
            .update(&mut visual, |view, _, _| {
                let panel = view
                    .context_menu
                    .as_mut()
                    .unwrap()
                    .drive_panel
                    .as_mut()
                    .unwrap();
                panel.drive = Some(DriveId {
                    serial: id.serial ^ 1,
                    ..id
                });
            })
            .unwrap();
        visual.simulate_keystrokes("home enter");
        visual.run_until_parked();
        window
            .read_with(&visual, |view, cx| {
                assert!(
                    view.notice
                        .as_ref()
                        .is_some_and(|s| s.contains("変更しませんでした"))
                );
                assert_eq!(
                    cx.global::<SharedPreferences>()
                        .0
                        .read(cx)
                        .value
                        .drive_mode(id),
                    DriveMode::Extended
                );
            })
            .unwrap();
        open(&mut visual, "sidebar-drive-0");
        visual.simulate_keystrokes("home enter");
        visual.run_until_parked();
        window
            .read_with(&visual, |view, cx| {
                assert_eq!(view.prefetch.mounted, None);
                assert!(view.automatic_sizes_enabled(cx));
                assert!(
                    cx.global::<SharedPreferences>()
                        .0
                        .read(cx)
                        .value
                        .cloud_drives
                        .is_empty()
                );
            })
            .unwrap();
    }
}
