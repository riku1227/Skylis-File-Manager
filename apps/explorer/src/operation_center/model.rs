use crate::file_operations::TransferKind;
use explorer_core::archive::{ArchiveFormat, ArchiveProgress};
use gpui::AnyWindowHandle;
use std::path::PathBuf;

const ISSUE_LIMIT: usize = 256;
pub(super) const ISSUE_BYTES_LIMIT: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JobId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PromptId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobKind {
    Copy,
    Move,
    CopyOrMove,
    #[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
    CopyAndMove,
    Trash,
    PermanentDelete,
    ArchiveCreate(ArchiveFormat),
    ArchiveExtract,
}

impl From<TransferKind> for JobKind {
    fn from(value: TransferKind) -> Self {
        match value {
            TransferKind::Copy => Self::Copy,
            TransferKind::Move => Self::Move,
            TransferKind::Automatic => Self::CopyOrMove,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobBackend {
    Builtin,
    OsDelegated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobStatus {
    Queued,
    Running,
    Paused,
    WaitingForUser(PromptId),
    Cancelling,
    Completed,
    CompletedWithIssues,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Running
                | Self::Paused
                | Self::WaitingForUser(_)
                | Self::Cancelling
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // The archive backend exposes only optional known totals.
pub(crate) enum TotalState {
    Counting { lower_bound: u64 },
    Known(u64),
    Unknown,
}

impl TotalState {
    fn normalized(self, previous: Self, done: u64) -> Self {
        match (self, previous) {
            (Self::Known(total), Self::Known(old)) => Self::Known(total.max(old).max(done)),
            (_, Self::Known(old)) => Self::Known(old.max(done)),
            (Self::Known(total), Self::Counting { lower_bound }) => {
                Self::Known(total.max(lower_bound).max(done))
            }
            (Self::Known(total), _) => Self::Known(total.max(done)),
            (Self::Counting { lower_bound }, Self::Counting { lower_bound: old }) => {
                Self::Counting {
                    lower_bound: lower_bound.max(old).max(done),
                }
            }
            (Self::Counting { lower_bound }, _) => Self::Counting {
                lower_bound: lower_bound.max(done),
            },
            (Self::Unknown, Self::Counting { lower_bound }) => Self::Counting {
                lower_bound: lower_bound.max(done),
            },
            (Self::Unknown, _) => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ProgressMeasure {
    Measured {
        bytes_done: u64,
        bytes_total: TotalState,
        items_done: u64,
        items_total: TotalState,
        bytes_per_sec: Option<u64>,
        eta_seconds: Option<u64>,
    },
    #[cfg_attr(not(windows), allow(dead_code))]
    Relative { work_done: u32, work_total: u32 },
    #[default]
    Indeterminate,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct JobProgress {
    pub measure: ProgressMeasure,
    pub current_item: Option<String>,
    pub hydrating_cloud_likely: bool,
    pub resolved_kind: Option<JobKind>,
}

impl From<ArchiveProgress> for JobProgress {
    fn from(value: ArchiveProgress) -> Self {
        Self {
            measure: ProgressMeasure::Measured {
                bytes_done: value.processed_bytes,
                bytes_total: value
                    .total_bytes
                    .map_or(TotalState::Unknown, TotalState::Known),
                items_done: value.entries_done as u64,
                items_total: TotalState::Unknown,
                bytes_per_sec: None,
                eta_seconds: None,
            },
            current_item: value
                .current_source
                .map(|path| path.to_string_lossy().into_owned())
                .or_else(|| Some(value.current_name).filter(|name| !name.is_empty())),
            hydrating_cloud_likely: false,
            resolved_kind: None,
        }
    }
}

impl JobProgress {
    /// Backends include skipped work in done. Normalize against the previous sample,
    /// including samples coalesced before the UI has seen them.
    pub(super) fn normalized(mut self, previous: &Self) -> Self {
        self.resolved_kind = self.resolved_kind.or(previous.resolved_kind);
        if self.measure == ProgressMeasure::Indeterminate {
            self.measure = previous.measure.clone();
        }
        if let ProgressMeasure::Measured {
            bytes_done,
            bytes_total,
            items_done,
            items_total,
            eta_seconds,
            ..
        } = &mut self.measure
        {
            let (old_bytes, old_bytes_total, old_items, old_items_total) = match previous.measure {
                ProgressMeasure::Measured {
                    bytes_done,
                    bytes_total,
                    items_done,
                    items_total,
                    ..
                } => (bytes_done, bytes_total, items_done, items_total),
                _ => (0, TotalState::Unknown, 0, TotalState::Unknown),
            };
            *bytes_done = (*bytes_done).max(old_bytes);
            *items_done = (*items_done).max(old_items);
            *bytes_total = bytes_total.normalized(old_bytes_total, *bytes_done);
            *items_total = items_total.normalized(old_items_total, *items_done);
            if self.hydrating_cloud_likely || !matches!(bytes_total, TotalState::Known(_)) {
                *eta_seconds = None;
            }
        }
        self
    }

    fn percent(&self) -> Option<u8> {
        fn fraction(done: u64, total: u64) -> Option<u8> {
            (total != 0).then(|| (u128::from(done) * 100 / u128::from(total)).min(99) as u8)
        }
        match self.measure {
            ProgressMeasure::Measured {
                bytes_done,
                bytes_total: TotalState::Known(total),
                ..
            } if total > 0 => fraction(bytes_done, total),
            ProgressMeasure::Measured {
                items_done,
                items_total: TotalState::Known(total),
                ..
            } => fraction(items_done, total),
            ProgressMeasure::Relative {
                work_done,
                work_total,
            } => fraction(work_done.into(), work_total.into()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct JobIssue {
    pub item: Option<String>,
    pub message: String,
}

pub(crate) struct JobSnapshot {
    pub id: JobId,
    pub kind: JobKind,
    pub backend: JobBackend,
    pub destination: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub origin: Option<AnyWindowHandle>,
    pub status: JobStatus,
    pub progress: JobProgress,
    pub percent: Option<u8>,
    pub cancellable: bool,
    pub pausable: bool,
    pub unread_error: bool,
    pub issue_count: usize,
    pub(super) issues: JobIssues,
}

impl JobSnapshot {
    pub(super) fn new(
        id: JobId,
        kind: JobKind,
        backend: JobBackend,
        destination: Option<PathBuf>,
        origin: AnyWindowHandle,
        cancellable: bool,
        pausable: bool,
    ) -> Self {
        Self {
            id,
            kind,
            backend,
            destination,
            output: None,
            origin: Some(origin),
            status: JobStatus::Queued,
            progress: JobProgress::default(),
            percent: None,
            cancellable,
            pausable,
            unread_error: false,
            issue_count: 0,
            issues: JobIssues::default(),
        }
    }

    pub(super) fn update(&mut self, progress: JobProgress) {
        self.progress = progress.normalized(&self.progress);
        if let Some(kind) = self.progress.resolved_kind {
            self.kind = kind;
        }
        self.percent = self.percent.max(self.progress.percent());
    }

    pub(super) fn finish(&mut self, status: JobStatus, error: Option<String>) {
        self.status = status;
        self.cancellable = false;
        self.pausable = false;
        if let Some(message) = error {
            self.add_issue(JobIssue {
                item: None,
                message,
            });
        }
        if matches!(
            status,
            JobStatus::Completed | JobStatus::CompletedWithIssues
        ) && self.percent.is_some()
        {
            self.percent = Some(100);
        }
        self.unread_error = self.issue_count != 0
            || matches!(status, JobStatus::Failed | JobStatus::CompletedWithIssues);
    }

    pub fn issues(&self) -> &[JobIssue] {
        &self.issues.items
    }

    pub(super) fn add_issue(&mut self, issue: JobIssue) {
        self.issues.add(issue);
        self.issue_count = self.issues.count;
    }
}

#[derive(Default)]
pub(super) struct JobIssues {
    items: Vec<JobIssue>,
    bytes: usize,
    pub(super) count: usize,
}

impl JobIssues {
    pub(super) fn add(&mut self, mut issue: JobIssue) {
        self.count = self.count.saturating_add(1);
        if self.items.len() >= ISSUE_LIMIT || self.bytes >= ISSUE_BYTES_LIMIT {
            return;
        }
        let remaining = ISSUE_BYTES_LIMIT - self.bytes;
        let item_bytes = issue.item.as_ref().map_or(0, String::len);
        let total_bytes = item_bytes.saturating_add(issue.message.len());
        if total_bytes > remaining {
            let message_budget = remaining.min(issue.message.len()).min(256);
            if let Some(item) = &mut issue.item {
                let item_budget = remaining.saturating_sub(message_budget);
                truncate_with_ellipsis(item, item_budget);
                if item.is_empty() {
                    issue.item = None;
                }
            }
            let used_by_item = issue.item.as_ref().map_or(0, String::len);
            let message_budget = remaining.saturating_sub(used_by_item);
            truncate_with_ellipsis(&mut issue.message, message_budget);
            if issue.message.is_empty() && issue.item.is_none() {
                return;
            }
        }
        let bytes = issue
            .message
            .len()
            .saturating_add(issue.item.as_ref().map_or(0, String::len));
        self.items.push(issue);
        self.bytes += bytes;
    }
}

fn truncate_with_ellipsis(text: &mut String, budget: usize) {
    if text.len() <= budget {
        return;
    }
    if budget == 0 {
        text.clear();
        return;
    }
    if budget <= "…".len() {
        text.truncate(text.floor_char_boundary(budget));
        return;
    }
    text.truncate(text.floor_char_boundary(budget - "…".len()));
    text.push('…');
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermanentDeleteReason {
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    Explicit,
    RecycleUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConflictKind {
    FileOverwrite,
    DirectoryMerge,
    TypeMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PromptKind {
    ConfirmPermanentDelete {
        representative: PathBuf,
        items: u64,
        reason: PermanentDeleteReason,
        known_bytes: Option<u64>,
    },
    FileConflict {
        source: PathBuf,
        destination: PathBuf,
        conflict: ConflictKind,
        allow_replace: bool,
        allow_apply_to_all: bool,
    },
    ItemError {
        item: PathBuf,
        message: String,
    },
    LinkBoundary {
        item: PathBuf,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PromptRequest {
    pub job: JobId,
    pub id: PromptId,
    pub kind: PromptKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptAction {
    Cancel,
    Confirm,
    Skip,
    Replace,
    KeepBoth,
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PromptResponse {
    pub job: JobId,
    pub prompt: PromptId,
    pub action: PromptAction,
    pub apply_to_all: bool,
}

impl PromptKind {
    pub fn actions(&self) -> &'static [PromptAction] {
        use PromptAction::*;
        match self {
            Self::ConfirmPermanentDelete { .. } => &[Cancel, Confirm],
            Self::FileConflict {
                allow_replace: true,
                ..
            } => &[Skip, KeepBoth, Replace, Cancel],
            Self::FileConflict { .. } => &[Skip, KeepBoth, Cancel],
            Self::ItemError { .. } => &[Skip, Retry, Cancel],
            Self::LinkBoundary { .. } => &[Skip, Cancel],
        }
    }

    pub fn allow_apply_to_all(&self) -> bool {
        matches!(
            self,
            Self::FileConflict {
                allow_apply_to_all: true,
                ..
            }
        )
    }

    pub(super) fn accepts(&self, action: PromptAction, apply_to_all: bool) -> bool {
        self.actions().contains(&action)
            && (!apply_to_all || (action != PromptAction::Cancel && self.allow_apply_to_all()))
    }
}
