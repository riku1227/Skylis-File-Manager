use super::*;
use explorer_core::name_search::Filters;
use std::collections::VecDeque;

// Retain one worker-bounded result set per tab. Older visits keep only their
// small inputs, never a chain of 8 MiB snapshots or any live search tickets.
const MAX_VISITS: usize = 8;

#[derive(Default)]
pub(super) struct SearchHistory {
    visits: VecDeque<Visit>,
    pub(super) pending: Option<Results>,
    pub(super) restored: bool,
}

struct Visit {
    id: u64,
    query: String,
    filters: Filters,
    show_hidden: bool,
    results: Option<Results>,
}

#[derive(Default)]
pub(super) struct Results {
    hits: Vec<Arc<Hit>>,
    selected: Option<usize>,
    progress: Progress,
    anchor: Option<SearchAnchor>,
}

impl FolderView {
    pub(super) fn save_search_visit(&mut self) {
        if !self.recursive_search()
            || self.descendants.composing
            || self.query.len() > 16 * 1024
            || self.search_filters.criteria.is_too_long()
        {
            return;
        }
        let results = self
            .descendants
            .history
            .pending
            .take()
            .unwrap_or_else(|| Results {
                anchor: self.capture_search_anchor(),
                selected: self.descendants.selected,
                progress: self.descendants.progress,
                hits: std::mem::take(&mut self.descendants.hits),
            });
        let visits = &mut self.descendants.history.visits;
        if !results.hits.is_empty() {
            for previous in visits.iter_mut() {
                previous.results = None;
            }
        }
        if visits.len() == MAX_VISITS {
            visits.pop_front();
        }
        visits.push_back(Visit {
            id: self.history.visit_id(),
            query: self.query.clone(),
            filters: self.search_filters.criteria.clone(),
            show_hidden: self.show_hidden,
            results: (!results.hits.is_empty()).then_some(results),
        });
    }

    pub(in crate::folder) fn save_restored_search(&mut self) {
        if self.descendants.history.restored {
            self.save_search_visit();
        }
    }

    pub(in crate::folder) fn restore_search_visit(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let visits = &mut self.descendants.history.visits;
        let Some(index) = visits.iter().position(|v| v.id == self.history.visit_id()) else {
            return;
        };
        let Some(visit) = visits.remove(index) else {
            return;
        };
        self.query = visit.query;
        self.descendants.composing = false;
        self.search.update(cx, |input, cx| {
            input.set_text(self.query.clone(), false, window, cx);
        });
        self.restore_search_filters(visit.filters, window, cx);
        let dates_changed = self.rebase_search_modified_period();
        self.rebuild_visible(None);
        self.descendants.history.restored = true;
        if self.loading {
            // Consume this marker instead of scheduling a traversal when the
            // direct listing completes, including when the snapshot expired.
            self.descendants.history.pending = Some(
                visit
                    .results
                    .filter(|_| !dates_changed && self.show_hidden == visit.show_hidden)
                    .unwrap_or_default(),
            );
            self.descendants.status = "直下を読み込み中…".into();
        }
        cx.notify();
    }

    pub(in crate::folder) fn finish_search_restore(
        &mut self,
        cancelled: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(results) = self.descendants.history.pending.take() else {
            return false;
        };
        self.descendants.stopped = true;
        self.descendants.needs_start = true;
        self.descendants.status = "条件を復元しました · 配下の検索は開始ボタンから".into();
        if cancelled || results.hits.is_empty() {
            return true;
        }
        self.descendants.hits = results.hits;
        self.descendants.progress = results.progress;
        self.descendants.status = "前回の検索結果 · 取得済みの項目のみ".into();
        // An index is meaningful only together with the exact moved vector.
        // Don't replace a user's direct selection made while loading.
        if self.selected.is_none()
            && self.multi_selection.is_empty()
            && self.context_menu.is_none()
            && let Some(index) = results.selected
        {
            self.select_descendant(index, cx);
            if self.restore_search_anchor(results.anchor) {
                // A queued "nearest" would jump back to a selection the user
                // had already scrolled away from before opening its parent.
                self.scroll.0.borrow_mut().deferred_scroll_to_item = None;
            }
        }
        true
    }

    pub(crate) fn select_after_listing(&mut self, path: PathBuf) {
        if self.loading && self.path().is_some_and(|root| Some(root) == path.parent()) {
            self.pending_select_path = Some(path);
        }
    }

    pub(in crate::folder) fn finish_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.pending_select_path.take() else {
            return;
        };
        if self.search_active() || self.selected.is_some() || !self.multi_selection.is_empty() {
            return;
        }
        if let Some(ix) = self
            .visible
            .iter()
            .position(|&i| self.entries[i].path == path)
        {
            self.select(ix, cx);
            self.scroll_to_entry(ix, ScrollStrategy::Center);
        } else {
            self.notice = Some("検索した項目が見つからないため、親フォルダーを開きました".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use explorer_core::name_search::{Kind, ModifiedFilter, ModifiedPeriod};

    impl FolderView {
        pub(crate) fn test_reveal_search_parent(
            &mut self,
            root: &Path,
            path: &Path,
            w: &mut Window,
            cx: &mut Context<Self>,
        ) {
            self.history = History::new(Location::Folder(root.to_owned()));
            self.query = "report".into();
            self.descendants.hits = vec![result(root, "first"), result(root, "second")];
            self.select_descendant(1, cx);
            assert_eq!(self.test_selected_hit(), Some(path));
            self.hold_name_search_for_test(cx);
            self.run_search_command(context_menu::Command::RevealParentInTab, w, cx);
        }

        pub(crate) fn test_selected_hit(&self) -> Option<&Path> {
            self.actionable_descendant().map(|hit| hit.path.as_path())
        }
    }

    fn result(root: &Path, sub: &str) -> Arc<Hit> {
        Arc::new(Hit {
            path: root.join(sub).join("report.txt"),
            parent: sub.into(),
            name: "report.txt".into(),
            kind: EntryKind::File,
        })
    }

    fn complete(view: &mut FolderView, cx: &mut Context<FolderView>) {
        view.on_listing_event(
            ListingEvent::Done(ListingStats {
                total: view.entries.len(),
                first_batch: None,
                elapsed: Duration::ZERO,
                cancelled: false,
            }),
            cx,
        );
    }

    #[gpui::test]
    fn descendant_reveal_and_back_restore_filters_hit_and_scroll_without_rescanning(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.skip_drawing();
        let window = crate::folder::tests::workflow_window(cx);
        let (target, filters, offset) = window
            .update(cx, |v, w, cx| {
                let root = v.path().unwrap().to_owned();
                v.query = "report".into();
                let now = std::time::SystemTime::now();
                v.search_filters.criteria = Filters::from_input(Kind::File, "*.TXT")
                    .with_modified(Some(ModifiedFilter::new(ModifiedPeriod::Today, now..now)));
                v.rebase_search_modified_period();
                let filters = v.search_filters.criteria.clone();
                v.rebuild_visible(None);
                v.descendants.locality = Some(Locality::NeedsStart);
                v.descendants.hits = (0..50).map(|i| result(&root, &format!("sub{i}"))).collect();
                let target = result(&root, "folder");
                v.descendants.hits[29] = target.clone();
                v.select_descendant(29, cx);
                let offset = gpui::point(px(0.), px(-453.));
                v.scroll.0.borrow().base_handle.set_offset(offset);
                let key = v.search_key(cx);
                let (ticket, tx) = service::test_ticket(key);
                v.descendants.ticket = Some(ticket);
                v.descendants.active = true;
                v.reveal_descendant(w, cx);
                // Feed deterministic batches instead of relying on thread timing.
                v._listing = None;
                assert!(tx.is_closed());
                assert!(!v.search_active());
                assert_eq!(v.path(), target.path.parent());
                v.on_listing_event(
                    ListingEvent::Batch(vec![Entry::virtual_entry(
                        target.name.clone(),
                        target.path.clone(),
                        target.kind,
                        None,
                        Some(now),
                    )]),
                    cx,
                );
                complete(v, cx);
                assert_eq!(v.selected_paths(), [target.path.clone()]);
                v.go_back(&GoBack, w, cx);
                v._listing = None;
                assert_eq!(v.path(), Some(root.as_path()));
                assert_eq!(v.query, "report");
                assert_eq!(v.search.read(cx).content.as_ref(), "report");
                assert!(v.descendant().is_none());
                (target, filters, offset)
            })
            .unwrap();
        window
            .update(cx, |v, w, cx| {
                complete(v, cx);
                assert_eq!(v.search_filters.criteria, filters);
                assert_eq!(v.descendants.selected, Some(29));
                assert!(Arc::ptr_eq(v.descendant().unwrap(), &target));
                assert_eq!(v.scroll.0.borrow().base_handle.offset(), offset);
                assert!(v.scroll.0.borrow().deferred_scroll_to_item.is_none());
                assert!(v.selected_paths().is_empty());
                assert!(v.descendants.ticket.is_none() && v.descendants.debounce.is_none());
                v.go_forward(&GoForward, w, cx);
                assert!(!v.search_active());
                assert_eq!(v.path(), target.path.parent());
                v.go_back(&GoBack, w, cx);
                v._listing = None;
                complete(v, cx);
                assert!(Arc::ptr_eq(v.descendant().unwrap(), &target));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .read_with(cx, |v, _| {
                assert!(v.descendants.ticket.is_none() && v.descendants.debounce.is_none());
                assert_eq!(v.search_filters.criteria, filters);
            })
            .unwrap();
    }

    #[gpui::test]
    fn descendant_history_bounds_snapshots_and_rejects_changed_visibility_or_query(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.skip_drawing();
        let window = crate::folder::tests::workflow_window(cx);
        window
            .update(cx, |v, w, cx| {
                let root = v.path().unwrap().to_owned();
                for i in 0..=MAX_VISITS {
                    v.history
                        .push(Location::Folder(root.join(i.to_string())), None);
                    v.query = format!("report{i}");
                    v.descendants.hits.push(result(v.path().unwrap(), "folder"));
                    v.select_descendant(0, cx);
                    v.save_search_visit();
                }
                let visits = &v.descendants.history.visits;
                assert_eq!(visits.len(), MAX_VISITS);
                assert_eq!(
                    visits
                        .iter()
                        .filter(|visit| visit.results.is_some())
                        .count(),
                    1
                );
                v.clear_query(w, cx);
                v.show_hidden = !v.show_hidden;
                v.loading = true;
                v.restore_search_visit(w, cx);
                complete(v, cx);
                assert_eq!(v.query, format!("report{MAX_VISITS}"));
                assert!(v.descendants.hits.is_empty());
                assert!(v.descendants.debounce.is_none());

                v.descendants.hits.push(result(v.path().unwrap(), "folder"));
                v.select_descendant(0, cx);
                v.save_search_visit();
                v.clear_query(w, cx);
                v.loading = true;
                v.restore_search_visit(w, cx);
                v.apply_search_filters(Filters::from_input(Kind::File, "pdf"), cx);
                complete(v, cx);
                assert!(v.descendant().is_none() && v.descendants.hits.is_empty());
                assert!(v.descendants.debounce.is_some());
            })
            .unwrap();
    }

    #[gpui::test]
    fn descendant_filter_only_back_rebases_a_new_day_without_replaying_old_hits(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.skip_drawing();
        let window = crate::folder::tests::workflow_window(cx);
        window
            .update(cx, |v, w, cx| {
                let old = std::time::SystemTime::now() - Duration::from_secs(5 * 86_400);
                v.search_filters.criteria = Filters::from_input(Kind::File, "*.TXT").with_modified(
                    Some(ModifiedFilter::new(
                        ModifiedPeriod::Today,
                        old..old + Duration::from_secs(86_400),
                    )),
                );
                v.descendants.hits.push(result(v.path().unwrap(), "folder"));
                v.select_descendant(0, cx);
                v.reveal_descendant(w, cx);
                v.go_back(&GoBack, w, cx);
                v._listing = None;
                complete(v, cx);
            })
            .unwrap();
        window
            .read_with(cx, |v, _| {
                assert!(v.query.is_empty());
                assert_eq!(v.search_filters.criteria.extension(), "txt");
                assert_eq!(
                    v.search_filters.criteria.modified().unwrap().period(),
                    ModifiedPeriod::Today
                );
                assert!(v.descendants.hits.is_empty());
                assert!(v.descendants.debounce.is_none() && v.descendants.ticket.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn descendant_reveal_cannot_select_a_namesake_or_override_a_new_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = crate::folder::tests::workflow_window(cx);
        window
            .update(cx, |v, _, cx| {
                let root = v.path().unwrap().to_owned();
                let target = root.join("report.txt");
                let other = root.join("other.txt");
                v.loading = true;
                v.select_after_listing(target.clone());
                v.on_listing_event(
                    ListingEvent::Batch(vec![Entry::virtual_entry(
                        "report.txt".into(),
                        other.clone(),
                        EntryKind::File,
                        None,
                        None,
                    )]),
                    cx,
                );
                complete(v, cx);
                assert!(v.selected_paths().is_empty());
                assert!(v.notice.as_deref().unwrap().contains("見つからない"));
                v.loading = true;
                v.select_after_listing(target.clone());
                v.select(0, cx);
                v.on_listing_event(
                    ListingEvent::Batch(vec![Entry::virtual_entry(
                        "report.txt".into(),
                        target,
                        EntryKind::File,
                        None,
                        None,
                    )]),
                    cx,
                );
                complete(v, cx);
                assert_eq!(v.selected_paths(), [other]);
            })
            .unwrap();
    }
}
