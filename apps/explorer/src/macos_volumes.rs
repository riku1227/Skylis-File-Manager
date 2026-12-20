//! Shared, single-flight mounted-volume coordinator, macOS `NSWorkspace` observer,
//! and mount-identity-verified safe eject adapter.
//!
//! - At most one background volume scan runs at a time across all tabs/windows;
//!   notification bursts coalesce into a single pending re-scan.
//! - Unmounted, replaced, and renamed volumes are reconciled by diffing previous
//!   vs current `(volume_id, path)` snapshots, so coalesced notifications (including
//!   rename-then-unmount or >64 unmounts) never strand tabs on nonexistent paths.
//! - Eject waits for affected tabs' watcher/listing/archive completion handles
//!   (aborting cleanly on timeout instead of racing) and re-verifies the kernel
//!   mount identity right before calling `NSWorkspace`.

use crate::directory_watch::CompletionWaiter;
use explorer_core::platform::{self, DriveSpace, MountedDrive, VolumeId};
use gpui::{App, Context, Entity, Global, Task, prelude::*};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_CONCURRENT_EJECTS: usize = 8;
const MAX_PENDING_RENAMES: usize = 32;
const MAX_TRANSITIONS: usize = 64;
const EJECT_HANDLE_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeSnapshot {
    pub drives: Vec<MountedDrive>,
    /// `Some(map)` replaces cached capacities (macOS non-blocking `getfsstat`).
    /// `None` preserves still-valid cached capacities while incremental per-drive
    /// capacity updates arrive (Windows `GetLogicalDrives` + `GetDiskFreeSpaceExW`).
    pub space: Option<HashMap<PathBuf, Option<DriveSpace>>>,
    pub renames: Vec<(PathBuf, PathBuf)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanUpdate {
    Snapshot(VolumeSnapshot),
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Space(PathBuf, Option<DriveSpace>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VolumeTransition {
    PreparingEject {
        path: PathBuf,
        volume_id: Option<VolumeId>,
    },
    Unmounted {
        path: PathBuf,
        volume_id: Option<VolumeId>,
        label: String,
    },
    Renamed {
        old_path: PathBuf,
        new_path: PathBuf,
    },
}

pub struct SharedVolumes(pub Entity<VolumeMonitor>);
impl Global for SharedVolumes {}

#[derive(Default)]
struct ScanState {
    running: bool,
    dirty: bool,
    pending_renames: VecDeque<(PathBuf, PathBuf)>,
    latest_snapshot: Option<VolumeSnapshot>,
    pending_space: HashMap<PathBuf, Option<DriveSpace>>,
}

type ScanFn = dyn Fn(&mut dyn FnMut(ScanUpdate)) + Send + Sync;

/// Single-flight background scan coordinator. Any number of concurrent triggers
/// coalesce into at most one running thread and one pending re-scan.
pub struct ScanCoordinator {
    state: Mutex<ScanState>,
    wake: async_channel::Sender<()>,
    scan: Arc<ScanFn>,
}

impl ScanCoordinator {
    pub fn new(wake: async_channel::Sender<()>, scan: Arc<ScanFn>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ScanState::default()),
            wake,
            scan,
        })
    }

    pub fn trigger(self: &Arc<Self>, rename: Option<(PathBuf, PathBuf)>) {
        let should_spawn = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((old_path, new_path)) = rename
                && old_path != new_path
            {
                if state.pending_renames.len() >= MAX_PENDING_RENAMES {
                    state.pending_renames.pop_front();
                }
                state.pending_renames.push_back((old_path, new_path));
            }
            state.dirty = true;
            if state.running {
                false
            } else {
                state.running = true;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let coordinator = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("volume-scan".into())
            .spawn(move || coordinator.run());
        if spawned.is_err() {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
        }
    }

    fn run(self: Arc<Self>) {
        struct RunningGuard<'a> {
            state: &'a Mutex<ScanState>,
            armed: bool,
        }
        impl Drop for RunningGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.running = false;
                }
            }
        }
        let mut running = RunningGuard {
            state: &self.state,
            armed: true,
        };
        loop {
            let renames: Vec<(PathBuf, PathBuf)> = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if !state.dirty {
                    state.running = false;
                    running.armed = false;
                    return;
                }
                state.dirty = false;
                state.pending_renames.drain(..).collect()
            };
            let mut renames = Some(renames);
            (self.scan)(&mut |update| {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                match update {
                    ScanUpdate::Snapshot(mut snapshot) => {
                        let mut merged_renames = state
                            .latest_snapshot
                            .take()
                            .map(|previous| previous.renames)
                            .unwrap_or_default();
                        if let Some(batch) = renames.take() {
                            for pair in batch {
                                if merged_renames.len() >= MAX_PENDING_RENAMES {
                                    merged_renames.remove(0);
                                }
                                merged_renames.push(pair);
                            }
                        }
                        for pair in snapshot.renames {
                            if merged_renames.len() >= MAX_PENDING_RENAMES {
                                merged_renames.remove(0);
                            }
                            merged_renames.push(pair);
                        }
                        snapshot.renames = merged_renames;
                        state.latest_snapshot = Some(snapshot);
                    }
                    ScanUpdate::Space(path, space) => {
                        if state.pending_space.len() < 128
                            || state.pending_space.contains_key(&path)
                        {
                            state.pending_space.insert(path, space);
                        }
                    }
                }
                drop(state);
                let _ = self.wake.try_send(());
            });
        }
    }

    pub fn drain_updates(&self) -> (Option<VolumeSnapshot>, HashMap<PathBuf, Option<DriveSpace>>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            state.latest_snapshot.take(),
            std::mem::take(&mut state.pending_space),
        )
    }
}

pub struct VolumeMonitor {
    pub drives: Vec<MountedDrive>,
    pub drive_space: HashMap<PathBuf, Option<DriveSpace>>,
    pub snapshot_version: u64,
    refresh_requests: u64,
    next_seq: u64,
    transitions: VecDeque<(u64, VolumeTransition)>,
    ejecting: HashMap<PathBuf, Option<VolumeId>>,
    eject_waiters: HashMap<PathBuf, Vec<CompletionWaiter>>,
    coordinator: Option<Arc<ScanCoordinator>>,
    _listener: Option<Task<()>>,
}

impl VolumeMonitor {
    pub fn latest_seq(&self) -> u64 {
        self.next_seq
    }

    #[cfg(test)]
    pub fn refresh_requests(&self) -> u64 {
        self.refresh_requests
    }

    /// Returns transitions newer than `seq`, plus `true` if older transitions
    /// between `seq` and the retained window were evicted (requiring a local diff).
    pub fn transitions_since(&self, seq: u64) -> (Vec<(u64, VolumeTransition)>, bool) {
        let truncated = self
            .transitions
            .front()
            .is_some_and(|(oldest, _)| *oldest > seq.saturating_add(1));
        let items = self
            .transitions
            .iter()
            .filter(|(id, _)| *id > seq)
            .cloned()
            .collect();
        (items, truncated)
    }

    pub fn request_refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_requests = self.refresh_requests.wrapping_add(1);
        #[cfg(all(windows, not(test)))]
        {
            // `GetLogicalDrives` never touches disk/network, so publish newly attached
            // drives immediately even if the shared worker is blocked in `GetDiskFreeSpaceExW`.
            let drives = platform::drives()
                .into_iter()
                .map(MountedDrive::fixed)
                .collect();
            self.apply_snapshot(
                VolumeSnapshot {
                    drives,
                    space: None,
                    renames: Vec::new(),
                },
                cx,
            );
        }
        #[cfg(not(all(windows, not(test))))]
        let _ = cx;
        if let Some(coordinator) = &self.coordinator {
            coordinator.trigger(None);
        }
    }

    pub fn is_ejecting(&self, path: &Path) -> bool {
        self.ejecting.contains_key(path)
    }

    pub fn begin_eject(
        &mut self,
        path: PathBuf,
        volume_id: Option<VolumeId>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !can_eject_path(&path)
            || self.ejecting.contains_key(&path)
            || self.ejecting.len() >= MAX_CONCURRENT_EJECTS
        {
            return false;
        }
        self.ejecting.insert(path.clone(), volume_id);
        self.eject_waiters.insert(path.clone(), Vec::new());
        self.push_transition(VolumeTransition::PreparingEject { path, volume_id });
        cx.notify();
        true
    }

    pub fn register_eject_waiters(&mut self, volume: &Path, waiters: Vec<CompletionWaiter>) {
        if let Some(slot) = self.eject_waiters.get_mut(volume) {
            slot.extend(waiters);
        }
    }

    pub fn take_eject_waiters(&mut self, volume: &Path) -> Vec<CompletionWaiter> {
        self.eject_waiters.remove(volume).unwrap_or_default()
    }

    pub fn finish_eject(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.ejecting.remove(path);
        self.eject_waiters.remove(path);
        self.request_refresh(cx);
        cx.notify();
    }

    #[cfg_attr(test, allow(dead_code))]
    pub fn apply_space_updates(
        &mut self,
        updates: HashMap<PathBuf, Option<DriveSpace>>,
        cx: &mut Context<Self>,
    ) {
        if updates.is_empty() {
            return;
        }
        for (path, space) in updates {
            self.drive_space.insert(path, space);
        }
        self.snapshot_version = self.snapshot_version.wrapping_add(1);
        cx.notify();
    }

    pub fn apply_snapshot(&mut self, snapshot: VolumeSnapshot, cx: &mut Context<Self>) {
        let transitions = reconcile_volumes(&self.drives, &snapshot.drives, &snapshot.renames);
        for transition in transitions {
            if let VolumeTransition::Unmounted { path, .. } = &transition {
                self.ejecting.remove(path);
                self.eject_waiters.remove(path);
            }
            self.push_transition(transition);
        }

        self.drives = snapshot.drives;
        match snapshot.space {
            Some(space) => self.drive_space = space,
            None => {
                self.drive_space
                    .retain(|path, _| self.drives.iter().any(|drive| &drive.place.path == path));
            }
        }
        self.snapshot_version = self.snapshot_version.wrapping_add(1);
        cx.notify();
    }

    fn push_transition(&mut self, transition: VolumeTransition) {
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.transitions.len() >= MAX_TRANSITIONS {
            self.transitions.pop_front();
        }
        self.transitions.push_back((self.next_seq, transition));
    }
}

/// Reconcile previous vs current mounted volumes into accurate `Renamed` and `Unmounted`
/// transitions.
///
/// When a volume has a stable kernel `VolumeId`:
/// - If that `VolumeId` is still present in `current` at a new path, emit `Renamed`
///   directly to the final path (handles chained renames).
/// - If that `VolumeId` is absent from `current` (even if a rename notification arrived
///   shortly before unmount, or a different medium mounted at the same path), emit
///   `Unmounted` for the previous path so tabs evacuate to Home instead of following a
///   nonexistent renamed path.
pub fn reconcile_volumes(
    previous: &[MountedDrive],
    current: &[MountedDrive],
    renames: &[(PathBuf, PathBuf)],
) -> Vec<VolumeTransition> {
    let mut unmounted = Vec::new();
    let mut renamed = Vec::new();
    for old in previous {
        match old.volume_id {
            Some(old_id) => {
                if let Some(next) = current.iter().find(|next| next.volume_id == Some(old_id)) {
                    if next.place.path != old.place.path {
                        renamed.push(VolumeTransition::Renamed {
                            old_path: old.place.path.clone(),
                            new_path: next.place.path.clone(),
                        });
                    }
                } else {
                    unmounted.push(VolumeTransition::Unmounted {
                        path: old.place.path.clone(),
                        volume_id: Some(old_id),
                        label: old.place.label.clone(),
                    });
                }
            }
            None => {
                if let Some((_, new_path)) = renames.iter().rev().find(|(old_path, new_path)| {
                    old_path == &old.place.path
                        && new_path != &old.place.path
                        && current.iter().any(|next| &next.place.path == new_path)
                }) {
                    renamed.push(VolumeTransition::Renamed {
                        old_path: old.place.path.clone(),
                        new_path: new_path.clone(),
                    });
                } else if !current.iter().any(|next| next.place.path == old.place.path) {
                    unmounted.push(VolumeTransition::Unmounted {
                        path: old.place.path.clone(),
                        volume_id: None,
                        label: old.place.label.clone(),
                    });
                }
            }
        }
    }
    // Emit `Unmounted` before `Renamed` so when an old volume at B unmounts and volume A
    // is renamed onto B in the same snapshot, tabs on A rebase to B without being evacuated
    // by the stale `Unmounted(B)` transition.
    unmounted.extend(renamed);
    unmounted
}

pub fn init(cx: &mut App) -> Entity<VolumeMonitor> {
    if let Some(shared) = cx.try_global::<SharedVolumes>() {
        return shared.0.clone();
    }
    let monitor = cx.new(|cx| {
        let initial_drives = if cfg!(windows) {
            platform::drives()
                .into_iter()
                .map(MountedDrive::fixed)
                .collect()
        } else {
            Vec::new()
        };

        #[cfg(not(test))]
        let (coordinator, listener) = {
            let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
            let coordinator = ScanCoordinator::new(wake_tx, Arc::new(scan_os_volumes));
            install_os_observer(&coordinator);
            let worker = Arc::clone(&coordinator);
            let task = cx.spawn(async move |entity, cx| {
                while wake_rx.recv().await.is_ok() {
                    let (snapshot, space_updates) = worker.drain_updates();
                    if snapshot.is_none() && space_updates.is_empty() {
                        continue;
                    }
                    let ok = entity.update(cx, |monitor: &mut VolumeMonitor, cx| {
                        if let Some(snapshot) = snapshot {
                            monitor.apply_snapshot(snapshot, cx);
                        }
                        if !space_updates.is_empty() {
                            monitor.apply_space_updates(space_updates, cx);
                        }
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            });
            coordinator.trigger(None);
            (Some(coordinator), Some(task))
        };

        #[cfg(test)]
        let (coordinator, listener) = {
            let _ = cx;
            (None, None)
        };

        VolumeMonitor {
            drives: initial_drives,
            drive_space: HashMap::new(),
            snapshot_version: 0,
            refresh_requests: 0,
            next_seq: 0,
            transitions: VecDeque::new(),
            ejecting: HashMap::new(),
            eject_waiters: HashMap::new(),
            coordinator,
            _listener: listener,
        }
    });
    cx.set_global(SharedVolumes(monitor.clone()));
    monitor
}

/// Validate that a path is an absolute, non-root filesystem path without NUL bytes.
pub fn can_eject_path(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && !path.as_os_str().as_encoded_bytes().contains(&0)
}

/// Wait for affected watchers/listings/archives to exit, re-verify mount identity, and eject.
/// Aborts cleanly without calling `perform_eject` if any worker fails to exit before `wait_timeout`
/// or if the mount identity changed/disappeared.
pub fn eject_verified<Lookup, Perform>(
    path: &Path,
    expected_id: Option<VolumeId>,
    waiters: Vec<CompletionWaiter>,
    wait_timeout: Duration,
    lookup_id: Lookup,
    perform_eject: Perform,
) -> Result<(), String>
where
    Lookup: FnOnce(&Path) -> Option<VolumeId>,
    Perform: FnOnce(&Path) -> Result<(), String>,
{
    if !can_eject_path(path) {
        return Err("このボリュームは取り出せません".into());
    }
    let deadline = Instant::now() + wait_timeout;
    for waiter in waiters {
        if !waiter.wait_until(deadline) {
            return Err(
                "使用中の読み込み・監視処理が終了しないため、取り出しを中止しました。少し待ってからもう一度お試しください"
                    .into(),
            );
        }
    }
    if let Some(expected) = expected_id {
        match lookup_id(path) {
            None => return Err("対象のボリュームはすでに取り外されています".into()),
            Some(current) if current != expected => {
                return Err(
                    "同じ場所に別のボリュームが接続されたため、取り出しを中止しました".into(),
                );
            }
            Some(_) => {}
        }
    }
    perform_eject(path)
}

/// Safely unmount and eject a mounted volume after waiting for handles and checking mount ID.
/// Must be called only from a background worker thread.
pub fn eject_with_verification(
    path: &Path,
    expected_id: Option<VolumeId>,
    waiters: Vec<CompletionWaiter>,
) -> Result<(), String> {
    eject_verified(
        path,
        expected_id,
        waiters,
        EJECT_HANDLE_WAIT_TIMEOUT,
        current_volume_id,
        eject_native,
    )
}

fn current_volume_id(path: &Path) -> Option<VolumeId> {
    #[cfg(target_os = "macos")]
    {
        platform::macos_volumes::volume_id_at(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

fn eject_native(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::{
            ffi::{CStr, CString, c_char},
            os::unix::ffi::OsStrExt,
        };
        unsafe extern "C" {
            fn skylis_macos_eject_volume(
                path: *const c_char,
                error: *mut c_char,
                capacity: usize,
            ) -> bool;
        }
        let path_bytes = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| "パスに使用できない文字があります".to_owned())?;
        let mut error = [0 as c_char; 1024];
        if unsafe {
            skylis_macos_eject_volume(path_bytes.as_ptr(), error.as_mut_ptr(), error.len())
        } {
            Ok(())
        } else {
            let details = unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .trim()
                .to_owned();
            Err(if details.is_empty() {
                "ボリュームを取り出せませんでした".into()
            } else {
                details
            })
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err("このOSでは取り出し操作に対応していません".into())
    }
}

#[cfg(target_os = "macos")]
fn query_local_volume_capabilities(path: &Path) -> (Option<bool>, Option<bool>, Option<bool>) {
    use std::{
        ffi::{CString, c_char},
        os::unix::ffi::OsStrExt,
    };
    unsafe extern "C" {
        fn skylis_macos_volume_capabilities(
            path: *const c_char,
            is_internal: *mut i8,
            is_removable: *mut i8,
            is_ejectable: *mut i8,
        ) -> bool;
    }
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return (None, None, None);
    };
    let mut is_internal: i8 = -1;
    let mut is_removable: i8 = -1;
    let mut is_ejectable: i8 = -1;
    let ok = unsafe {
        skylis_macos_volume_capabilities(
            cpath.as_ptr(),
            &mut is_internal,
            &mut is_removable,
            &mut is_ejectable,
        )
    };
    if !ok {
        return (None, None, None);
    }
    let decode = |v: i8| match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    (
        decode(is_internal),
        decode(is_removable),
        decode(is_ejectable),
    )
}

#[cfg(any(not(test), target_os = "macos"))]
pub fn scan_os_volumes(emit: &mut dyn FnMut(ScanUpdate)) {
    #[cfg(target_os = "macos")]
    {
        use platform::{Place, macos_volumes};
        // Preserve the last known-good snapshot if `getfsstat` fails.
        let Ok(volumes) = macos_volumes::mounted_volumes() else {
            return;
        };
        let mut drives = Vec::with_capacity(volumes.len());
        let mut space = HashMap::with_capacity(volumes.len() + 1);
        // Resolve Home capacity from the non-blocking `getfsstat(MNT_NOWAIT)` table
        // so an unresponsive network home never blocks the shared volume scanner.
        let home = platform::home_dir();
        let home_space = macos_volumes::cached_space_for_path(&volumes, &home);

        for volume in volumes {
            let (is_internal, is_removable, is_ejectable) = if volume.is_root || !volume.is_local {
                (None, None, None)
            } else {
                query_local_volume_capabilities(&volume.path)
            };
            let (icon, ejectable) = macos_volumes::classify_volume(
                volume.is_root,
                volume.is_local,
                is_internal,
                is_removable,
                is_ejectable,
            );
            space.insert(volume.path.clone(), volume.cached_space);
            drives.push(MountedDrive {
                place: Place {
                    label: volume.label,
                    path: volume.path,
                    icon,
                },
                volume_id: Some(volume.volume_id),
                ejectable,
            });
        }
        space.entry(home).or_insert(home_space);
        emit(ScanUpdate::Snapshot(VolumeSnapshot {
            drives,
            space: Some(space),
            renames: Vec::new(),
        }));
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Publish logical drives immediately (zero disk I/O on Windows), then stream
        // capacities incrementally so one unresponsive network drive never hides a new USB drive.
        let drives: Vec<_> = platform::drives()
            .into_iter()
            .map(MountedDrive::fixed)
            .collect();
        let paths: Vec<_> = drives.iter().map(|d| d.place.path.clone()).collect();
        emit(ScanUpdate::Snapshot(VolumeSnapshot {
            drives,
            space: None,
            renames: Vec::new(),
        }));
        for path in paths {
            let space = platform::drive_space(&path).ok();
            emit(ScanUpdate::Space(path, space));
        }
    }
}

#[cfg(all(target_os = "macos", not(test)))]
fn install_os_observer(coordinator: &Arc<ScanCoordinator>) {
    use std::{
        ffi::{CStr, OsStr, c_char},
        os::unix::ffi::OsStrExt,
        sync::OnceLock,
    };

    static COORDINATOR: OnceLock<Arc<ScanCoordinator>> = OnceLock::new();

    unsafe extern "C" {
        fn skylis_macos_start_volume_observer(
            callback: unsafe extern "C" fn(kind: i32, path: *const c_char, new_path: *const c_char),
        );
    }

    fn decode_path(raw: *const c_char) -> Option<PathBuf> {
        if raw.is_null() {
            return None;
        }
        let bytes = unsafe { CStr::from_ptr(raw) }.to_bytes();
        (!bytes.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(bytes)))
    }

    unsafe extern "C" fn on_volume_event(
        kind: i32,
        raw_path: *const c_char,
        raw_new_path: *const c_char,
    ) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(coordinator) = COORDINATOR.get() else {
                return;
            };
            let rename = if kind == 3 {
                match (decode_path(raw_path), decode_path(raw_new_path)) {
                    (Some(old_path), Some(new_path)) if old_path != new_path => {
                        Some((old_path, new_path))
                    }
                    _ => None,
                }
            } else {
                None
            };
            coordinator.trigger(rename);
        }));
    }

    if COORDINATOR.set(Arc::clone(coordinator)).is_ok() {
        unsafe {
            skylis_macos_start_volume_observer(on_volume_event);
        }
    }
}

#[cfg(all(not(target_os = "macos"), not(test)))]
fn install_os_observer(_: &Arc<ScanCoordinator>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory_watch::completion_pair;
    use explorer_core::platform::Place;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn test_volume_path(name: &str) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(format!(r"E:\{name}"))
        }
        #[cfg(not(windows))]
        {
            PathBuf::from(format!("/Volumes/{name}"))
        }
    }

    fn test_root_path() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/")
        }
    }

    fn mounted(name: &str, id: u64, ejectable: bool) -> MountedDrive {
        MountedDrive {
            place: Place {
                label: name.into(),
                path: test_volume_path(name),
                icon: if ejectable {
                    platform::PlaceIcon::ExternalDrive
                } else {
                    platform::PlaceIcon::Drive
                },
            },
            volume_id: Some(VolumeId(id)),
            ejectable,
        }
    }

    #[test]
    fn eject_path_validation_rejects_roots_relative_and_nul_paths() {
        assert!(!can_eject_path(&test_root_path()));
        assert!(!can_eject_path(Path::new("Volumes/Untitled")));
        let mut with_nul = test_volume_path("Bad").into_os_string();
        with_nul.push("\0Name");
        assert!(!can_eject_path(Path::new(&with_nul)));
        assert!(can_eject_path(&test_volume_path("Untitled")));
    }

    #[test]
    fn eject_verified_waits_for_watcher_aborts_on_timeout_and_rejects_swapped_medium() {
        let volume = test_volume_path("Untitled");
        let (guard, waiter) = completion_pair();
        let watcher_released = Arc::new(AtomicBool::new(false));
        let released_flag = Arc::clone(&watcher_released);
        let release_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            released_flag.store(true, Ordering::SeqCst);
            drop(guard);
        });

        let ejected = Arc::new(AtomicBool::new(false));
        let ejected_flag = Arc::clone(&ejected);
        let result = eject_verified(
            &volume,
            Some(VolumeId(42)),
            vec![waiter],
            Duration::from_secs(2),
            |_| Some(VolumeId(42)),
            |_| {
                assert!(
                    watcher_released.load(Ordering::SeqCst),
                    "eject must wait until the watcher finishes releasing its handle"
                );
                ejected_flag.store(true, Ordering::SeqCst);
                Ok(())
            },
        );
        release_thread.join().unwrap();
        assert!(result.is_ok());
        assert!(ejected.load(Ordering::SeqCst));

        // Unreleased worker timing out must abort eject instead of racing.
        let (_stuck_guard, stuck_waiter) = completion_pair();
        let called = Arc::new(AtomicBool::new(false));
        let called_flag = Arc::clone(&called);
        let timed_out = eject_verified(
            &volume,
            Some(VolumeId(42)),
            vec![stuck_waiter],
            Duration::from_millis(25),
            |_| Some(VolumeId(42)),
            |_| {
                called_flag.store(true, Ordering::SeqCst);
                Ok(())
            },
        );
        assert!(timed_out.is_err());
        assert!(!called.load(Ordering::SeqCst));

        // Same path, different mount ID -> refuse to eject the newly mounted medium.
        let swapped = eject_verified(
            &volume,
            Some(VolumeId(42)),
            Vec::new(),
            Duration::from_secs(1),
            |_| Some(VolumeId(99)),
            |_| {
                called.store(true, Ordering::SeqCst);
                Ok(())
            },
        );
        assert!(swapped.is_err());
        assert!(!called.load(Ordering::SeqCst));

        // Already unmounted -> refuse cleanly without calling NSWorkspace.
        let missing = eject_verified(
            &volume,
            Some(VolumeId(42)),
            Vec::new(),
            Duration::from_secs(1),
            |_| None,
            |_| {
                called.store(true, Ordering::SeqCst);
                Ok(())
            },
        );
        assert!(missing.is_err());
        assert!(!called.load(Ordering::SeqCst));
    }

    #[test]
    fn rename_onto_unmounted_mountpoint_orders_unmount_before_rename() {
        let disk_a = mounted("DiskA", 10, true);
        let disk_b = mounted("DiskB", 20, true);
        let mut a_renamed_to_b = disk_a.clone();
        a_renamed_to_b.place.path = disk_b.place.path.clone();
        a_renamed_to_b.place.label = "DiskB".into();

        // DiskA comes before DiskB in `previous`, yet DiskB unmounted and DiskA was renamed to DiskB.
        let transitions = reconcile_volumes(
            &[disk_a.clone(), disk_b.clone()],
            &[a_renamed_to_b],
            &[(disk_a.place.path.clone(), disk_b.place.path.clone())],
        );
        assert_eq!(
            transitions,
            vec![
                VolumeTransition::Unmounted {
                    path: disk_b.place.path.clone(),
                    volume_id: Some(VolumeId(20)),
                    label: "DiskB".into(),
                },
                VolumeTransition::Renamed {
                    old_path: disk_a.place.path,
                    new_path: disk_b.place.path,
                },
            ]
        );
    }

    #[test]
    fn rename_followed_by_unmount_emits_unmount_instead_of_stale_rename() {
        let old = mounted("DiskA", 10, true);
        let renamed_path = test_volume_path("DiskB");
        // Final mount table has neither DiskA nor DiskB (unmounted right after rename).
        let transitions = reconcile_volumes(
            std::slice::from_ref(&old),
            &[],
            &[(old.place.path.clone(), renamed_path)],
        );
        assert_eq!(
            transitions,
            vec![VolumeTransition::Unmounted {
                path: old.place.path,
                volume_id: Some(VolumeId(10)),
                label: "DiskA".into(),
            }]
        );
    }

    #[test]
    fn burst_of_20_notifications_coalesces_and_recovers_last_unmount_via_diff() {
        let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
        let (gate_guard, gate_waiter) = completion_pair();
        let scans = Arc::new(AtomicUsize::new(0));
        let scans_clone = Arc::clone(&scans);
        let current_drives = Arc::new(Mutex::new(vec![
            mounted("DiskA", 1, true),
            mounted("DiskB", 2, true),
        ]));
        let drives_clone = Arc::clone(&current_drives);

        let coordinator = ScanCoordinator::new(
            wake_tx,
            Arc::new(move |emit| {
                let n = scans_clone.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Hold first scan while a burst of 20 notifications arrives.
                    let _ = gate_waiter.wait_until(Instant::now() + Duration::from_secs(2));
                }
                let drives = drives_clone.lock().unwrap().clone();
                emit(ScanUpdate::Snapshot(VolumeSnapshot {
                    drives,
                    space: Some(HashMap::new()),
                    renames: Vec::new(),
                }));
            }),
        );

        let previous = current_drives.lock().unwrap().clone();
        coordinator.trigger(None);
        for _ in 0..19 {
            coordinator.trigger(None);
        }
        // The last event unmounts DiskB (and swaps DiskA to a new mount ID 99).
        *current_drives.lock().unwrap() = vec![mounted("DiskA", 99, true)];
        coordinator.trigger(None);
        drop(gate_guard);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut latest = None;
        while Instant::now() < deadline {
            if wake_rx.try_recv().is_ok()
                && let (Some(snapshot), _) = coordinator.drain_updates()
            {
                let done = snapshot.drives.len() == 1
                    && snapshot.drives[0].volume_id == Some(VolumeId(99));
                latest = Some(snapshot);
                if done {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let latest = latest.expect("coalesced snapshot should arrive");
        assert!(
            scans.load(Ordering::SeqCst) <= 3,
            "21 triggers must coalesce rather than spawning 21 scans"
        );
        let transitions = reconcile_volumes(&previous, &latest.drives, &latest.renames);
        let removed_ids: Vec<_> = transitions
            .iter()
            .filter_map(|t| match t {
                VolumeTransition::Unmounted { volume_id, .. } => *volume_id,
                _ => None,
            })
            .collect();
        assert_eq!(removed_ids, vec![VolumeId(1), VolumeId(2)]);
    }

    #[test]
    fn incremental_space_updates_publish_drive_list_before_slow_capacity_query() {
        let (wake_tx, wake_rx) = async_channel::bounded::<()>(1);
        let (space_guard, space_waiter) = completion_pair();
        let disk = mounted("NewUSB", 7, true);
        let disk_path = disk.place.path.clone();

        let coordinator = ScanCoordinator::new(
            wake_tx,
            Arc::new(move |emit| {
                emit(ScanUpdate::Snapshot(VolumeSnapshot {
                    drives: vec![disk.clone()],
                    space: None,
                    renames: Vec::new(),
                }));
                let _ = space_waiter.wait_until(Instant::now() + Duration::from_secs(2));
                emit(ScanUpdate::Space(
                    disk_path.clone(),
                    Some(DriveSpace {
                        total: 1000,
                        available: 750,
                    }),
                ));
            }),
        );

        coordinator.trigger(None);
        // Drive list arrives immediately even while capacity query is blocked.
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut received_list = false;
        while Instant::now() < deadline {
            if wake_rx.try_recv().is_ok() {
                let (snapshot, spaces) = coordinator.drain_updates();
                if let Some(snapshot) = snapshot {
                    assert_eq!(snapshot.drives.len(), 1);
                    assert!(spaces.is_empty());
                    received_list = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            received_list,
            "drive list must arrive before slow capacity query finishes"
        );

        drop(space_guard);
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut received_space = false;
        while Instant::now() < deadline {
            if wake_rx.try_recv().is_ok() {
                let (_, spaces) = coordinator.drain_updates();
                if spaces.len() == 1 {
                    received_space = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(received_space);
    }

    #[gpui::test]
    fn volume_monitor_flags_truncated_ring_when_more_than_64_volumes_unmount(
        cx: &mut gpui::TestAppContext,
    ) {
        let monitor = cx.update(init);
        let drives: Vec<_> = (0..70u64)
            .map(|id| mounted(&format!("Disk{id}"), id + 1, true))
            .collect();
        monitor.update(cx, |m, cx| {
            m.apply_snapshot(
                VolumeSnapshot {
                    drives,
                    space: Some(HashMap::new()),
                    renames: Vec::new(),
                },
                cx,
            );
            let seq = m.latest_seq();
            m.apply_snapshot(
                VolumeSnapshot {
                    drives: Vec::new(),
                    space: Some(HashMap::new()),
                    renames: Vec::new(),
                },
                cx,
            );
            let (events, truncated) = m.transitions_since(seq);
            assert!(
                truncated,
                "70 unmounts exceed the 64-entry transition buffer"
            );
            assert_eq!(events.len(), MAX_TRANSITIONS);
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_macos_snapshot_reports_root_non_ejectable_and_real_capacity() {
        let mut snapshot = None;
        scan_os_volumes(&mut |update| {
            if let ScanUpdate::Snapshot(s) = update {
                snapshot = Some(s);
            }
        });
        let snapshot = snapshot.expect("live macOS scan must emit snapshot");
        assert!(!snapshot.drives.is_empty());
        assert_eq!(snapshot.drives[0].place.path, PathBuf::from("/"));
        assert!(!snapshot.drives[0].ejectable);
        assert!(snapshot.drives[0].volume_id.is_some());
        let space = snapshot.space.expect("macOS provides cached space map");
        assert!(
            space
                .get(Path::new("/"))
                .and_then(|s| *s)
                .is_some_and(|s| s.total > 0)
        );
    }
}
