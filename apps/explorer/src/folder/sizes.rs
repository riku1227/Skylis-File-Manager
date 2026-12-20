use super::*;
use crate::size_service::{self, SizeRequest, SizeUpdate, SizeUpdateKind};
use explorer_core::FolderSizeProgress;

#[derive(Clone)]
enum SizeStatus {
    Queued,
    Update(SizeUpdateKind),
}

#[derive(Default)]
pub(super) struct SizeState {
    suspended: bool,
    results: HashMap<PathBuf, SizeStatus>,
    requests: HashMap<PathBuf, (u64, CancelToken)>,
    generation: u64,
    automatic: Option<bool>,
    sender: Option<async_channel::Sender<SizeUpdate>>,
    task: Option<Task<()>>,
}

impl Drop for SizeState {
    fn drop(&mut self) {
        for (_, token) in self.requests.values() {
            token.cancel();
        }
    }
}

impl SizeState {
    fn accepts(&self, update: &SizeUpdate) -> bool {
        self.requests
            .get(&update.path)
            .is_some_and(|(generation, token)| {
                *generation == update.generation && !token.is_cancelled()
            })
    }

    fn retain_paths(&mut self, paths: &std::collections::HashSet<&Path>) {
        self.results
            .retain(|path, _| paths.contains(path.as_path()));
        self.requests.retain(|path, (_, token)| {
            let keep = paths.contains(path.as_path());
            if !keep {
                token.cancel();
            }
            keep
        });
    }
}

impl FolderView {
    pub(super) fn automatic_sizes_enabled(&self, cx: &App) -> bool {
        // A virtual drive can report DRIVE_FIXED. Avoid starting a recursive
        // scan while its identity is pending, or when it is marked as cloud.
        #[cfg(windows)]
        if self.prefetch.cloud_or_pending() {
            return false;
        }
        cx.try_global::<crate::settings::SharedPreferences>()
            .is_some_and(|preferences| preferences.0.read(cx).value.automatic_sizes)
    }

    pub(super) fn update_size_mode(&mut self, automatic: bool, cx: &mut Context<Self>) {
        if self
            .sizes
            .automatic
            .is_some_and(|previous| previous != automatic)
        {
            self.cancel_sizes(cx);
        }
        self.sizes.automatic = Some(automatic);
    }

    pub(super) fn cancel_sizes(&mut self, cx: &mut Context<Self>) {
        self.sizes.suspended = false;
        for (_, token) in self.sizes.requests.values() {
            token.cancel();
        }
        self.sizes.requests.clear();
        self.sizes.generation = self.sizes.generation.wrapping_add(1);
        self.sizes.results.clear();
        self.sizes.sender = None;
        self.sizes.task = None;
        cx.notify();
    }

    pub(super) fn retain_visible_directory_sizes(&mut self) {
        let paths = self
            .entries
            .iter()
            .filter(|e| e.is_dir_like())
            .map(|e| e.path.as_path())
            .collect();
        self.sizes.retain_paths(&paths);
    }

    pub(super) fn request_size(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.start_size(path, false, cx);
    }

    fn start_size(&mut self, path: PathBuf, automatic: bool, cx: &mut Context<Self>) {
        if self.path().is_none() {
            return;
        }
        if matches!(
            self.sizes.results.get(&path),
            Some(SizeStatus::Queued | SizeStatus::Update(SizeUpdateKind::Progress(_)))
        ) {
            return;
        }
        if self.sizes.sender.is_none() {
            let (tx, rx) = async_channel::bounded::<SizeUpdate>(32);
            self.sizes.sender = Some(tx);
            self.sizes.task = Some(cx.spawn(async move |view, cx| {
                while let Ok(first) = rx.recv().await {
                    let mut batch = vec![first];
                    while batch.len() < 32 {
                        match rx.try_recv() {
                            Ok(update) => batch.push(update),
                            Err(_) => break,
                        }
                    }
                    if view
                        .update(cx, |view, cx| {
                            for update in batch {
                                if view.sizes.accepts(&update) {
                                    view.sizes
                                        .results
                                        .insert(update.path, SizeStatus::Update(update.kind));
                                }
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        self.sizes.generation = self.sizes.generation.wrapping_add(1);
        let token = CancelToken::new();
        self.sizes
            .requests
            .insert(path.clone(), (self.sizes.generation, token.clone()));
        let request = SizeRequest {
            path: path.clone(),
            generation: self.sizes.generation,
            cancel: token,
            automatic,
            updates: self
                .sizes
                .sender
                .as_ref()
                .expect("receiver initialized")
                .clone(),
        };
        let status = match size_service::request(request) {
            Ok(()) => SizeStatus::Queued,
            Err(error) => SizeStatus::Update(SizeUpdateKind::Failed(error)),
        };
        self.sizes.results.insert(path, status);
        cx.notify();
    }

    /// Inspector size display. `None` means no result exists yet (the panel
    /// offers an explicit calculation); the bool marks a clickable label.
    /// This never starts a scan by itself.
    pub(super) fn inspector_folder_size(&self, path: &Path) -> Option<(String, bool)> {
        match self.sizes.results.get(path) {
            None | Some(SizeStatus::Update(SizeUpdateKind::ManualOnly)) => None,
            Some(SizeStatus::Queued) => Some(("待機中…".into(), false)),
            Some(SizeStatus::Update(SizeUpdateKind::Progress(progress))) => {
                Some((size_label(*progress, false), false))
            }
            Some(SizeStatus::Update(SizeUpdateKind::Complete(progress))) => {
                Some((size_label(*progress, true), false))
            }
            Some(SizeStatus::Update(SizeUpdateKind::Failed(_))) => Some(("再計算".into(), true)),
        }
    }

    /// Call for directory rows only; it submits automatic work for visible rows.
    pub(super) fn size_cell(
        &mut self,
        path: &Path,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let automatic = self.automatic_sizes_enabled(cx);
        self.update_size_mode(automatic, cx);
        if automatic && !self.sizes.suspended && !self.sizes.results.contains_key(path) {
            self.start_size(path.to_path_buf(), true, cx);
        }
        let (label, tooltip, clickable) = match self.sizes.results.get(path) {
            None | Some(SizeStatus::Update(SizeUpdateKind::ManualOnly)) => (
                "サイズ計算".to_owned(), "クリックしてこのフォルダーのサイズを計算します。ネットワークやクラウドは自動計算しません".to_owned(), true),
            Some(SizeStatus::Queued) => ("待機中…".into(), "バックグラウンドで順次計算します".into(), false),
            Some(SizeStatus::Update(SizeUpdateKind::Progress(progress))) => (
                size_label(*progress, false), "計算中の下限値です。フォルダー移動で中止します".into(), false),
            Some(SizeStatus::Update(SizeUpdateKind::Complete(progress))) => (
                size_label(*progress, true), format!("{} ファイル・{} フォルダー。読み取り不可 {}、リンク／再解析点 {}、深さ制限 {}。論理サイズ（ディスク使用量ではありません）", progress.files, progress.directories, progress.skipped_errors, progress.skipped_links, progress.depth_limited), false),
            Some(SizeStatus::Update(SizeUpdateKind::Failed(error))) => ("再計算".into(), error.clone(), true),
        };
        let path = path.to_path_buf();
        div()
            .id(gpui::SharedString::from(format!(
                "folder-size:{}",
                path.display()
            )))
            .text_size(px(12.))
            .text_color(t.c(if clickable { "accent.fg" } else { "text.muted" }))
            .truncate()
            .child(label)
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: tooltip.clone(),
                    theme: t,
                })
                .into()
            })
            .when(clickable, |d| {
                d.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.request_size(path.clone(), cx);
                    }))
            })
            .into_any_element()
    }
}

fn size_label(progress: FolderSizeProgress, complete: bool) -> String {
    let size = format::size(progress.bytes);
    if !complete || progress.is_partial() || progress.skipped_links != 0 {
        format!("≥ {size}")
    } else {
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_preserves_completed_and_pending_sizes_and_rejects_removed_request_results() {
        let kept = PathBuf::from("C:/fixture/kept");
        let running = PathBuf::from("C:/fixture/running");
        let removed = PathBuf::from("C:/fixture/removed");
        let running_token = CancelToken::new();
        let removed_token = CancelToken::new();
        let mut state = SizeState::default();
        state.results.insert(
            kept.clone(),
            SizeStatus::Update(SizeUpdateKind::Complete(FolderSizeProgress {
                bytes: 4096,
                ..Default::default()
            })),
        );
        state.results.insert(running.clone(), SizeStatus::Queued);
        state.results.insert(removed.clone(), SizeStatus::Queued);
        state
            .requests
            .insert(running.clone(), (1, running_token.clone()));
        state
            .requests
            .insert(removed.clone(), (2, removed_token.clone()));
        let paths = [kept.as_path(), running.as_path()].into_iter().collect();
        for _ in 0..20 {
            state.retain_paths(&paths);
        }
        assert!(
            matches!(state.results.get(&kept), Some(SizeStatus::Update(SizeUpdateKind::Complete(p))) if p.bytes == 4096)
        );
        assert!(!running_token.is_cancelled());
        assert!(removed_token.is_cancelled());
        assert!(!state.results.contains_key(&removed));
        let late = SizeUpdate {
            path: removed.clone(),
            generation: 2,
            kind: SizeUpdateKind::Complete(FolderSizeProgress::default()),
        };
        assert!(!state.accepts(&late));
        state.requests.insert(removed, (3, CancelToken::new()));
        assert!(
            !state.accepts(&late),
            "recreating a name cannot accept the removed request"
        );
    }

    #[test]
    fn incomplete_or_excluded_totals_are_labelled_as_lower_bounds() {
        let complete = FolderSizeProgress {
            bytes: 1024,
            ..Default::default()
        };
        assert!(!size_label(complete, true).starts_with('≥'));
        assert!(size_label(complete, false).starts_with('≥'));
        assert!(
            size_label(
                FolderSizeProgress {
                    skipped_links: 1,
                    ..complete
                },
                true
            )
            .starts_with('≥')
        );
        assert!(
            size_label(
                FolderSizeProgress {
                    skipped_errors: 1,
                    ..complete
                },
                true
            )
            .starts_with('≥')
        );
    }
}
