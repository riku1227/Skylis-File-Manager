use super::*;
use crate::size_service::{self, SizeRequest, SizeUpdate, SizeUpdateKind};
use explorer_core::FolderSizeProgress;

#[derive(Clone)]
pub(super) enum SizeStatus {
    Queued,
    Update(SizeUpdateKind),
}

impl SizeStatus {
    pub(super) fn clickable(&self) -> bool {
        matches!(
            self,
            Self::Update(SizeUpdateKind::ManualOnly | SizeUpdateKind::Failed(_))
        )
    }

    pub(super) fn label(&self) -> String {
        match self {
            Self::Update(SizeUpdateKind::ManualOnly) => "サイズ計算".into(),
            Self::Queued => "待機中…".into(),
            Self::Update(SizeUpdateKind::Progress(progress)) => size_label(*progress, false),
            Self::Update(SizeUpdateKind::Complete(progress)) => size_label(*progress, true),
            Self::Update(SizeUpdateKind::Failed(_)) => "再計算".into(),
        }
    }

    fn tooltip(&self) -> String {
        match self {
            Self::Update(SizeUpdateKind::ManualOnly) =>
                "クリックしてこのフォルダーのサイズを計算します。ネットワークやクラウドは自動計算しません".into(),
            Self::Queued => "バックグラウンドで順次計算します".into(),
            Self::Update(SizeUpdateKind::Progress(_)) =>
                "計算中の下限値です。フォルダー移動で中止します".into(),
            Self::Update(SizeUpdateKind::Complete(progress)) =>
                format!("{} ファイル・{} フォルダー。読み取り不可 {}、リンク／再解析点 {}、深さ制限 {}。論理サイズ（ディスク使用量ではありません）", progress.files, progress.directories, progress.skipped_errors, progress.skipped_links, progress.depth_limited),
            Self::Update(SizeUpdateKind::Failed(error)) => error.clone(),
        }
    }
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
    fn apply(&mut self, update: SizeUpdate) {
        let current = self
            .requests
            .get(&update.path)
            .is_some_and(|(generation, token)| {
                *generation == update.generation && !token.is_cancelled()
            });
        if !current {
            return;
        }
        if !matches!(update.kind, SizeUpdateKind::Progress(_)) {
            self.requests.remove(&update.path);
        }
        self.results
            .insert(update.path, SizeStatus::Update(update.kind));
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
                                view.sizes.apply(update);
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
        let request = SizeRequest {
            path: path.clone(),
            generation: self.sizes.generation,
            cancel: token.clone(),
            automatic,
            updates: self
                .sizes
                .sender
                .as_ref()
                .expect("receiver initialized")
                .clone(),
        };
        let status = match size_service::request(request) {
            Ok(()) => {
                self.sizes
                    .requests
                    .insert(path.clone(), (self.sizes.generation, token));
                SizeStatus::Queued
            }
            Err(error) => SizeStatus::Update(SizeUpdateKind::Failed(error)),
        };
        self.sizes.results.insert(path, status);
        cx.notify();
    }

    /// Read-only. Rendering or focusing the inspector never starts a scan.
    pub(super) fn folder_size_status(&self, path: &Path) -> &SizeStatus {
        self.sizes
            .results
            .get(path)
            .unwrap_or(&SizeStatus::Update(SizeUpdateKind::ManualOnly))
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
        let status = self.folder_size_status(path).clone();
        let clickable = status.clickable();
        div()
            .id(gpui::SharedString::from(format!(
                "folder-size:{}",
                path.display()
            )))
            .text_size(px(12.))
            .text_color(t.c(if clickable { "accent.fg" } else { "text.muted" }))
            .truncate()
            .child(status.label())
            .tooltip(move |_, cx| {
                cx.new(|_| Tip {
                    text: status.tooltip(),
                    theme: t,
                })
                .into()
            })
            .when(clickable, |d| {
                let path = path.to_path_buf();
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
        let late = || SizeUpdate {
            path: removed.clone(),
            generation: 2,
            kind: SizeUpdateKind::Complete(FolderSizeProgress::default()),
        };
        state.apply(late());
        assert!(!state.results.contains_key(&removed));
        state
            .requests
            .insert(removed.clone(), (3, CancelToken::new()));
        state.apply(late());
        assert!(
            !state.results.contains_key(&removed),
            "recreating a name cannot accept the removed request"
        );
        assert!(state.requests.contains_key(&removed));
    }

    #[test]
    fn only_running_scans_need_cancellation_tokens() {
        let mut state = SizeState::default();
        let path = PathBuf::from("fixture");
        let update = |kind| SizeUpdate {
            path: path.clone(),
            generation: 1,
            kind,
        };
        for terminal in [
            SizeUpdateKind::Complete(FolderSizeProgress::default()),
            SizeUpdateKind::ManualOnly,
            SizeUpdateKind::Failed("failed".into()),
        ] {
            state.requests.insert(path.clone(), (1, CancelToken::new()));
            state.apply(update(SizeUpdateKind::Progress(
                FolderSizeProgress::default(),
            )));
            assert!(state.requests.contains_key(&path));
            state.apply(update(terminal));
            assert!(state.requests.is_empty());
            assert!(state.results.contains_key(&path));
        }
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
