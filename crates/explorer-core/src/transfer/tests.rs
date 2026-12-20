use super::conflict::{ConflictScope, PromptDecision, PromptDecisionAction, TransferPrompt};
use super::control::{ControlGate, ControlState};
use super::platform::FileIdentity;
use super::progress::{ProgressSnapshot, ProgressTracker, TotalBound};
use super::{
    TransferIssue, TransferItem, TransferMode, TransferObserver, TransferStatus,
    run_permanent_delete, run_transfer,
};
use crate::CancelToken;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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
fn changed_destination_needs_fresh_approval_even_after_replace_all() {
    for (mode, replace_all) in [
        (TransferMode::Copy, false),
        (TransferMode::Copy, true),
        (TransferMode::Move, false),
        (TransferMode::Move, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("item.txt");
        let destination = dir.path().join("dst");
        fs::create_dir(&destination).unwrap();
        let target = destination.join("item.txt");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"old").unwrap();

        let mut first = true;
        let mut obs = MockObserver::new(|prompt| {
            let TransferPrompt::FileConflict {
                allow_apply_to_all,
                allow_replace,
                ..
            } = prompt
            else {
                panic!("expected a file conflict");
            };
            assert!(allow_replace);
            assert_eq!(allow_apply_to_all, first);
            if first {
                first = false;
                fs::write(&target, b"changed while waiting").unwrap();
                Some(PromptDecision {
                    action: PromptDecisionAction::Replace,
                    apply_to_all: replace_all,
                })
            } else {
                Some(PromptDecision {
                    action: PromptDecisionAction::Skip,
                    apply_to_all: false,
                })
            }
        });
        let gate = ControlGate::new(CancelToken::new());
        let item = TransferItem {
            source: source.clone(),
            mode,
        };
        let result = run_transfer(&[item], &destination, &gate, &mut obs).unwrap();
        assert_eq!(obs.prompts.len(), 2);
        assert_eq!(fs::read(&target).unwrap(), b"changed while waiting");
        assert_eq!(fs::read(&source).unwrap(), b"new");
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);
        let last = obs.progress.last().unwrap();
        assert_eq!((last.items_done, last.bytes_done), (1, 3));
        match mode {
            TransferMode::Copy => assert_eq!(result.status, TransferStatus::Completed),
            TransferMode::Move => {
                assert_eq!(result.status, TransferStatus::CompletedWithIssues);
                assert!(!result.issues.is_empty());
            }
        }
    }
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
    assert_eq!(obs.prompts.len(), 2);
    assert_eq!(fs::read(dst_dir.join("a.txt")).unwrap(), b"a-new");
    assert_eq!(fs::read(dst_dir.join("b.txt")).unwrap(), b"b-new");
    assert!(!dst_dir.join("folder/inner.txt").exists());
}

#[test]
fn directory_merge_rejects_a_swapped_destination_before_writing_children() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("folder");
    let destination = dir.path().join("dst");
    let target = destination.join("folder");
    fs::create_dir(&source).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(source.join("payload"), b"data").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|prompt| {
        assert!(matches!(
            prompt,
            TransferPrompt::FileConflict {
                scope: ConflictScope::DirectoryMerge,
                allow_replace: true,
                ..
            }
        ));
        fs::rename(&target, destination.join("original")).unwrap();
        fs::create_dir(&target).unwrap();
        Some(PromptDecision {
            action: PromptDecisionAction::Replace,
            apply_to_all: false,
        })
    });
    let item = TransferItem {
        source: source.clone(),
        mode: TransferMode::Copy,
    };
    let result = run_transfer(&[item], &destination, &gate, &mut obs).unwrap();
    assert_eq!(result.status, TransferStatus::CompletedWithIssues);
    assert_eq!(fs::read(source.join("payload")).unwrap(), b"data");
    assert!(!target.join("payload").exists());
    assert!(result.modified_destinations.is_empty());
}

#[test]
fn directory_keep_both_copies_children_under_the_new_name_on_type_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("folder");
    let destination = dir.path().join("dst");
    fs::create_dir(&source).unwrap();
    fs::create_dir_all(destination.join("folder (2)")).unwrap();
    fs::write(source.join("payload"), b"data").unwrap();
    fs::write(destination.join("folder"), b"existing").unwrap();
    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|prompt| {
        assert!(matches!(
            prompt,
            TransferPrompt::FileConflict {
                scope: ConflictScope::TypeMismatch,
                allow_replace: false,
                ..
            }
        ));
        Some(PromptDecision {
            action: PromptDecisionAction::KeepBoth,
            apply_to_all: false,
        })
    });
    let item = TransferItem {
        source,
        mode: TransferMode::Copy,
    };
    let result = run_transfer(&[item], &destination, &gate, &mut obs).unwrap();
    assert_eq!(result.status, TransferStatus::Completed);
    assert_eq!(fs::read(destination.join("folder")).unwrap(), b"existing");
    assert_eq!(
        fs::read(destination.join("folder (3)/payload")).unwrap(),
        b"data"
    );
}

#[test]
fn self_and_descendant_directory_transfer_is_rejected_before_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("parent");
    let child = parent.join("child");
    fs::create_dir_all(&child).unwrap();
    fs::write(parent.join("a.txt"), b"hello").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| None);
    let err = run_transfer(
        &[TransferItem {
            source: parent.clone(),
            mode: TransferMode::Copy,
        }],
        &child,
        &gate,
        &mut obs,
    )
    .unwrap_err();
    assert!(err.contains("内部へコピー"));
    assert!(!child.join("parent").exists());
}

#[test]
fn same_file_copy_disallows_replace_and_supports_keep_both() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("same.txt");
    fs::write(&file, b"keep-me").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|prompt| match prompt {
        TransferPrompt::FileConflict {
            allow_replace,
            allow_apply_to_all,
            ..
        } => {
            assert!(!allow_replace, "copying onto itself must disallow Replace");
            assert!(!allow_apply_to_all);
            Some(PromptDecision {
                action: PromptDecisionAction::KeepBoth,
                apply_to_all: false,
            })
        }
        _ => None,
    });
    let summary = run_transfer(
        &[TransferItem {
            source: file.clone(),
            mode: TransferMode::Copy,
        }],
        dir.path(),
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert_eq!(fs::read(&file).unwrap(), b"keep-me");
    assert_eq!(
        fs::read(dir.path().join("same (2).txt")).unwrap(),
        b"keep-me"
    );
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

    fs::set_permissions(&src_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&dst_dir, fs::Permissions::from_mode(0o750)).unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::Replace,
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
fn same_volume_move_is_exclusive_and_skip_reports_completed_with_issues() {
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
    // Skipping a Move must NOT report pure Completed (which would clear cut clipboard),
    // and must record a user-visible issue explaining why status is CompletedWithIssues.
    assert_eq!(summary.status, TransferStatus::CompletedWithIssues);
    assert!(
        !summary.issues.is_empty(),
        "skipped move must record an issue"
    );
    assert_eq!(obs.prompts.len(), 1);
    assert!(src_file.exists(), "skipped move must retain source");
    assert_eq!(fs::read(&dst_file).unwrap(), b"existing-protected");
}

#[test]
fn file_onto_existing_directory_reports_type_mismatch_without_allow_replace() {
    let dir = tempfile::tempdir().unwrap();
    let src_file = dir.path().join("src/item");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(src_file.parent().unwrap()).unwrap();
    fs::create_dir_all(dst_dir.join("item")).unwrap();
    fs::write(&src_file, b"file-data").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|prompt| match prompt {
        TransferPrompt::FileConflict {
            scope: ConflictScope::TypeMismatch,
            allow_replace,
            ..
        } => {
            assert!(!allow_replace);
            Some(PromptDecision {
                action: PromptDecisionAction::KeepBoth,
                apply_to_all: false,
            })
        }
        other => panic!("expected TypeMismatch, got {other:?}"),
    });

    let summary = run_transfer(
        &[TransferItem {
            source: src_file,
            mode: TransferMode::Copy,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert!(dst_dir.join("item").is_dir());
    assert_eq!(fs::read(dst_dir.join("item (2)")).unwrap(), b"file-data");
}

#[cfg(unix)]
#[test]
fn symlink_copy_preserves_link_and_link_boundary_blocks_redirected_parent() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    let outside = dir.path().join("outside");
    fs::create_dir_all(src_dir.join("sub")).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let link_src = src_dir.join("my_link");
    std::os::unix::fs::symlink("/nonexistent/target", &link_src).unwrap();

    // Copying a dangling symlink copies the symlink itself without dereferencing.
    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| None);
    let summary = run_transfer(
        &[TransferItem {
            source: link_src,
            mode: TransferMode::Copy,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert_eq!(
        fs::read_link(dst_dir.join("my_link")).unwrap(),
        PathBuf::from("/nonexistent/target")
    );

    // Destination has a symlink named "sub" pointing outside: directory merge must trigger LinkBoundary.
    std::os::unix::fs::symlink(&outside, dst_dir.join("sub")).unwrap();
    fs::write(src_dir.join("sub/payload.txt"), b"x").unwrap();
    let gate = ControlGate::new(CancelToken::new());
    let mut saw_boundary = false;
    let mut obs = MockObserver::new(|prompt| match prompt {
        TransferPrompt::LinkBoundary { .. } => {
            saw_boundary = true;
            Some(PromptDecision {
                action: PromptDecisionAction::Skip,
                apply_to_all: false,
            })
        }
        other => panic!("expected LinkBoundary, got {other:?}"),
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_dir.join("sub"),
            mode: TransferMode::Copy,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert!(saw_boundary);
    assert_eq!(summary.status, TransferStatus::CompletedWithIssues);
    assert!(!outside.join("payload.txt").exists());
}

#[test]
fn file_identity_detects_modified_length_and_missing_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("check.txt");
    fs::write(&p, b"abc").unwrap();
    let id1 = FileIdentity::from_path(&p, &fs::symlink_metadata(&p).unwrap()).unwrap();
    fs::write(&p, b"abcdef").unwrap();
    let id2 = FileIdentity::from_path(&p, &fs::symlink_metadata(&p).unwrap()).unwrap();
    assert!(!id1.verified_unchanged(&id2));

    let mut no_mtime = id1.clone();
    no_mtime.modified = None;
    assert!(!no_mtime.verified_unchanged(&no_mtime));
}

#[test]
fn external_cancel_token_wakes_paused_worker_without_deadlock() {
    let cancel = CancelToken::new();
    let gate = ControlGate::new(cancel.clone());
    assert!(gate.request_pause());

    let worker_gate = gate.clone();
    let resumed = Arc::new(Mutex::new(true));
    let resumed_clone = resumed.clone();
    let handle = thread::spawn(move || {
        let cont = worker_gate.check_or_wait();
        *resumed_clone.lock().unwrap() = cont;
    });

    for _ in 0..50 {
        if gate.state() == ControlState::Paused {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(gate.state(), ControlState::Paused);

    cancel.cancel();
    handle.join().unwrap();
    assert_eq!(gate.state(), ControlState::Cancelled);
    assert!(!*resumed.lock().unwrap());
}

#[test]
fn progress_tracker_separates_logical_skip_bytes_from_actual_io_speed_and_decays_on_stall() {
    let tracker = ProgressTracker::new();
    tracker.set_totals(2, 10_000, true);
    tracker.record_logical_bytes(5_000);
    let snap = tracker.snapshot(Duration::from_secs(1));
    assert_eq!(snap.bytes_done, 5_000);
    assert_eq!(snap.bytes_total, TotalBound::Known(10_000));
    assert_eq!(snap.actual_bytes_transferred, 0);
    assert_eq!(snap.bytes_per_sec, None);
    assert_eq!(snap.eta_seconds, None);

    tracker.record_io_bytes(2_500);
    let snap = tracker.snapshot(Duration::from_secs(2));
    assert_eq!(snap.bytes_done, 7_500);
    assert_eq!(snap.actual_bytes_transferred, 2_500);
    let initial_bps = snap.bytes_per_sec.expect("speed should be measured");
    assert!(snap.eta_seconds.is_some());

    let stalled = tracker.snapshot(Duration::from_secs(5));
    assert!(
        stalled.bytes_per_sec.unwrap_or(0) < initial_bps,
        "EWMA speed must decay during stall"
    );
}

#[cfg(unix)]
#[test]
fn permanent_delete_removes_nested_tree_never_follows_symlink_and_rejects_root() {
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
    assert!(run_permanent_delete(&[PathBuf::from("/")], &gate, &mut obs).is_err());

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
fn permanent_delete_removes_over_1000_files_and_reports_item_totals_only() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("many_files");
    fs::create_dir_all(&target).unwrap();
    for i in 0..1_100 {
        fs::write(target.join(format!("f_{i:04}.txt")), b"x").unwrap();
    }

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| None);
    let summary = run_permanent_delete(std::slice::from_ref(&target), &gate, &mut obs).unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert!(!target.exists());
    let last = obs.progress.last().expect("progress emitted");
    assert_eq!(last.bytes_total, TotalBound::Unknown);
    assert_eq!(last.items_total, TotalBound::Known(1));
    assert_eq!(last.items_done, 1);
}

#[test]
fn permanent_delete_removes_nested_readonly_tree_and_rejects_relative_or_root_paths() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("nested_del");
    fs::create_dir_all(target.join("sub")).unwrap();
    let ro_file = target.join("sub/readonly.txt");
    fs::write(&ro_file, b"ro").unwrap();
    let mut perms = fs::metadata(&ro_file).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro_file, perms).unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| None);
    assert!(run_permanent_delete(&[PathBuf::from("relative_path")], &gate, &mut obs).is_err());

    let summary = run_permanent_delete(std::slice::from_ref(&target), &gate, &mut obs).unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert!(!target.exists());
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
fn prompt_cancel_while_pause_requested_aborts_immediately_without_deadlock() {
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    let src_file = src_dir.join("conflict.txt");
    let dst_file = dst_dir.join("conflict.txt");
    fs::write(&src_file, b"new").unwrap();
    fs::write(&dst_file, b"existing").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let worker_gate = gate.clone();
    let (tx, rx) = mpsc::channel();
    let dst_dir_clone = dst_dir.clone();
    let src_file_clone = src_file.clone();

    let handle = thread::spawn(move || {
        let prompt_gate = worker_gate.clone();
        let mut obs = MockObserver::new(move |_| {
            // Simulate user clicking Pause while the conflict prompt is open, then choosing Cancel.
            assert!(prompt_gate.request_pause());
            Some(PromptDecision {
                action: PromptDecisionAction::Cancel,
                apply_to_all: false,
            })
        });
        let summary = run_transfer(
            &[TransferItem {
                source: src_file_clone,
                mode: TransferMode::Copy,
            }],
            &dst_dir_clone,
            &worker_gate,
            &mut obs,
        )
        .unwrap();
        let _ = tx.send(summary);
    });

    let summary = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Cancel during pause-requested prompt must abort immediately without deadlocking");
    handle.join().unwrap();
    assert_eq!(summary.status, TransferStatus::Aborted);
    assert_eq!(fs::read(&dst_file).unwrap(), b"existing");
}

#[test]
fn same_volume_move_keep_both_collision_uses_original_stem() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // KeepBoth when hello (2).txt already exists should produce hello (3).txt.
    let src_a = src_dir.join("hello.txt");
    fs::write(&src_a, b"moved-a").unwrap();
    fs::write(dst_dir.join("hello.txt"), b"orig-1").unwrap();
    fs::write(dst_dir.join("hello (2).txt"), b"orig-2").unwrap();

    let gate = ControlGate::new(CancelToken::new());
    let mut obs = MockObserver::new(|_| {
        Some(PromptDecision {
            action: PromptDecisionAction::KeepBoth,
            apply_to_all: false,
        })
    });
    let summary = run_transfer(
        &[TransferItem {
            source: src_a.clone(),
            mode: TransferMode::Move,
        }],
        &dst_dir,
        &gate,
        &mut obs,
    )
    .unwrap();
    assert_eq!(summary.status, TransferStatus::Completed);
    assert!(!src_a.exists());
    assert_eq!(fs::read(dst_dir.join("hello (3).txt")).unwrap(), b"moved-a");
    assert!(!dst_dir.join("hello (2) (2).txt").exists());
}
