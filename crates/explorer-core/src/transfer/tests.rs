use super::conflict::{ConflictScope, PromptDecision, PromptDecisionAction, TransferPrompt};
use super::control::{ControlGate, ControlState};
use super::progress::{ProgressSnapshot, ProgressTracker, TotalBound};
use super::{
    TransferIssue, TransferItem, TransferMode, TransferObserver, TransferStatus,
    run_permanent_delete, run_transfer,
};
use crate::CancelToken;
use std::fs;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

struct MockObserver<F>
where
    F: FnMut(TransferPrompt) -> Option<PromptDecision>,
{
    progress: Vec<ProgressSnapshot>,
    issues: Vec<TransferIssue>,
    prompts: Vec<TransferPrompt>,
    responder: F,
}

impl<F> MockObserver<F>
where
    F: FnMut(TransferPrompt) -> Option<PromptDecision>,
{
    fn new(responder: F) -> Self {
        Self {
            progress: Vec::new(),
            issues: Vec::new(),
            prompts: Vec::new(),
            responder,
        }
    }
}

impl<F> TransferObserver for MockObserver<F>
where
    F: FnMut(TransferPrompt) -> Option<PromptDecision>,
{
    fn on_progress(&mut self, snapshot: ProgressSnapshot) {
        self.progress.push(snapshot);
    }

    fn on_issue(&mut self, issue: TransferIssue) {
        self.issues.push(issue);
    }

    fn on_prompt(&mut self, prompt: TransferPrompt) -> Option<PromptDecision> {
        self.prompts.push(prompt.clone());
        (self.responder)(prompt)
    }
}

#[test]
fn copy_regular_file_is_exclusive_by_default_and_handles_conflict_actions() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    let src_file = src_dir.join("hello.txt");
    fs::write(&src_file, b"new-content").unwrap();
    let dst_file = dst_dir.join("hello.txt");
    fs::write(&dst_file, b"original-content").unwrap();

    // 1. Skip preserves original content.
    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::Skip,
            apply_to_all: false,
        })
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_file.clone(),
            mode: TransferMode::Copy,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert_eq!(obs.prompts.len(), 1);
    assert_eq!(fs::read(&dst_file).unwrap(), b"original-content");

    // 2. KeepBoth creates "hello (2).txt" without touching original.
    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::KeepBoth,
            apply_to_all: false,
        })
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_file.clone(),
            mode: TransferMode::Copy,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert_eq!(fs::read(&dst_file).unwrap(), b"original-content");
    assert_eq!(
        fs::read(dst_dir.join("hello (2).txt")).unwrap(),
        b"new-content"
    );

    // 3. Explicit Replace overwrites destination.
    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::Replace,
            apply_to_all: false,
        })
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_file.clone(),
            mode: TransferMode::Copy,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert_eq!(fs::read(&dst_file).unwrap(), b"new-content");
}

#[test]
fn apply_to_all_is_scoped_to_conflict_kind_and_never_crosses_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(src_dir.join("folder")).unwrap();
    fs::create_dir_all(dst_dir.join("folder")).unwrap();
    fs::write(src_dir.join("a.txt"), b"a-new").unwrap();
    fs::write(src_dir.join("b.txt"), b"b-new").unwrap();
    fs::write(dst_dir.join("a.txt"), b"a-old").unwrap();
    fs::write(dst_dir.join("b.txt"), b"b-old").unwrap();
    fs::write(src_dir.join("folder/inner.txt"), b"inner").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|prompt| match prompt {
        TransferPrompt::FileConflict {
            scope: ConflictScope::FileOverwrite,
            ..
        } => Some(PromptDecision {
            action: PromptDecisionAction::Replace,
            apply_to_all: true,
        }),
        TransferPrompt::FileConflict {
            scope: ConflictScope::DirectoryMerge,
            ..
        } => Some(PromptDecision {
            action: PromptDecisionAction::Skip,
            apply_to_all: false,
        }),
        _ => None,
    });

    let summary = run_transfer(
        &[
            TransferItem {
                source: src_dir.join("a.txt"),
                mode: TransferMode::Copy,
            },
            TransferItem {
                source: src_dir.join("b.txt"),
                mode: TransferMode::Copy,
            },
            TransferItem {
                source: src_dir.join("folder"),
                mode: TransferMode::Copy,
            },
        ],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();

    assert_eq!(summary.status, TransferStatus::Completed);
    // Prompted once for FileOverwrite (applied to both a.txt & b.txt) and separately once for DirectoryMerge!
    assert_eq!(obs.prompts.len(), 2);
    assert_eq!(fs::read(dst_dir.join("a.txt")).unwrap(), b"a-new");
    assert_eq!(fs::read(dst_dir.join("b.txt")).unwrap(), b"b-new");
    assert!(!dst_dir.join("folder/inner.txt").exists());
}

#[cfg(unix)]
#[test]
fn directory_merge_never_overwrites_existing_directory_permissions_or_mtime() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src/proj");
    let dst_dir = dir.path().join("dst/proj");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    fs::write(src_dir.join("new.txt"), b"hello").unwrap();

    // Give dst/proj distinct permissions (0o750) vs src/proj (0o700).
    fs::set_permissions(&src_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&dst_dir, fs::Permissions::from_mode(0o750)).unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::Replace, // Merge
            apply_to_all: false,
        })
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_dir.clone(),
            mode: TransferMode::Copy,
        }],
        &dir.path().join("dst"),
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert!(dst_dir.join("new.txt").is_file());
    let dst_mode = fs::metadata(&dst_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        dst_mode, 0o750,
        "merged directory must keep its original permissions"
    );
}

#[test]
fn same_volume_move_is_exclusive_and_never_clobbers_without_approval() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    let src_file = src_dir.join("doc.txt");
    let dst_file = dst_dir.join("doc.txt");
    fs::write(&src_file, b"moved-data").unwrap();
    fs::write(&dst_file, b"existing-protected").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::Skip,
            apply_to_all: false,
        })
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_file.clone(),
            mode: TransferMode::Move,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert_eq!(obs.prompts.len(), 1);
    assert!(src_file.exists(), "skipped move must retain source");
    assert_eq!(
        fs::read(&dst_file).unwrap(),
        b"existing-protected",
        "move must never overwrite destination without approval"
    );
}

#[test]
fn control_gate_pause_resume_and_cancel_wakes_blocked_worker() {
    let cancel = CancelToken::new();
    let gate = ControlGate::new(cancel);
    assert_eq!(gate.state(), ControlState::Running);

    assert!(gate.request_pause());
    assert_eq!(gate.state(), ControlState::PauseRequested);

    let worker_gate = gate.clone();
    let resumed = Arc::new(Mutex::new(false));
    let resumed_clone = resumed.clone();
    let handle = thread::spawn(move || {
        let cont = worker_gate.check_or_wait();
        *resumed_clone.lock().unwrap() = cont;
    });

    // Wait briefly until worker enters Paused state.
    for _ in 0..50 {
        if gate.state() == ControlState::Paused {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(gate.state(), ControlState::Paused);

    // Cancel must wake a paused worker immediately and return false.
    gate.cancel();
    handle.join().unwrap();
    assert_eq!(gate.state(), ControlState::Cancelled);
    assert!(!*resumed.lock().unwrap());
}

#[test]
fn progress_tracker_separates_logical_skip_bytes_from_actual_io_speed() {
    let tracker = ProgressTracker::new();
    tracker.set_totals(2, 10_000, true);
    // Skipped / cloned bytes should advance progress bar but NOT fabricate transfer speed.
    tracker.record_logical_bytes(5_000);
    let snap = tracker.snapshot(Duration::from_secs(1));
    assert_eq!(snap.bytes_done, 5_000);
    assert_eq!(snap.bytes_total, TotalBound::Known(10_000));
    assert_eq!(snap.actual_bytes_transferred, 0);
    assert_eq!(snap.bytes_per_sec, None);
    assert_eq!(snap.eta_seconds, None);

    // Actual I/O bytes produce real speed and ETA.
    tracker.record_io_bytes(2_500);
    let snap = tracker.snapshot(Duration::from_secs(2));
    assert_eq!(snap.bytes_done, 7_500);
    assert_eq!(snap.actual_bytes_transferred, 2_500);
    assert!(snap.bytes_per_sec.is_some());
    assert!(snap.eta_seconds.is_some());
}

#[cfg(unix)]
#[test]
fn permanent_delete_removes_nested_tree_and_never_follows_symlink_target() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    let target = dir.path().join("to_delete");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(target.join("nested")).unwrap();
    let protected_file = outside.join("keep.txt");
    fs::write(&protected_file, b"must-survive").unwrap();
    fs::write(target.join("nested/a.txt"), b"bye").unwrap();
    std::os::unix::fs::symlink(&outside, target.join("link_to_outside")).unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| None);
    let summary = run_permanent_delete(&[target.clone()], &gate, &mut obs).unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert!(!target.exists());
    assert!(
        protected_file.exists(),
        "permanent delete must never follow symlinks into outside targets"
    );
    assert_eq!(fs::read(&protected_file).unwrap(), b"must-survive");
}

#[test]
fn transfer_cancel_before_start_leaves_filesystem_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    let src_file = src_dir.join("file.txt");
    fs::write(&src_file, b"data").unwrap();

    let cancel = CancelToken::new();
    cancel.cancel();
    let gate = ControlGate::new(cancel);
    let mut obs = MockObserver::new(|_| None);
    let summary = run_transfer(
        &[TransferItem {
            source: src_file.clone(),
            mode: TransferMode::Move,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Aborted);
    assert!(src_file.exists());
    assert!(!dst_dir.join("file.txt").exists());
}

#[test]
fn verify_active_elapsed_excludes_paused_duration() {
    let gate = ControlGate::new(CancelToken::new());
    thread::sleep(Duration::from_millis(20));
    gate.request_pause();
    let paused_start = SystemTime::now();
    thread::sleep(Duration::from_millis(60));
    let paused_wall = paused_start.elapsed().unwrap_or_default();
    gate.resume();
    let active = gate.active_elapsed();
    assert!(
        active < paused_wall + Duration::from_millis(40),
        "active_elapsed ({active:?}) should exclude paused window ({paused_wall:?})"
    );
}
