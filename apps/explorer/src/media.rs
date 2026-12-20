//! Bounded media loading. All filesystem/codec/Shell work stays on worker threads.
mod decode;
pub(crate) mod image_cache;
#[cfg(target_os = "macos")]
pub(crate) mod macos_actions;
#[cfg(windows)]
mod prefetch;
#[cfg(target_os = "macos")]
pub(crate) mod quicklook;
#[cfg(windows)]
mod windows;

use explorer_core::{Entry, EntryKind};
use gpui::{Context, RenderImage, Task};
use image_cache::{CacheValue, ImageCache};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

pub const TEXT_LIMIT: usize = 128 * 1024;
#[cfg(windows)]
pub(crate) const PREFETCH_FILE_LIMIT: u64 = decode::SOURCE_LIMIT;
const CACHE_BYTES: usize = 64 * 1024 * 1024;
const CACHE_ENTRIES: usize = 384;
const QUEUE_CAPACITY: usize = 96;

/// Give each folder and preview its own scope; cancel on navigation/preview close.
#[derive(Clone)]
pub struct MediaScope {
    id: u64,
    generation: Arc<AtomicU64>,
    #[cfg(windows)]
    pub(crate) drive: Option<crate::settings_data::DriveId>,
    #[cfg(windows)]
    pub(crate) wait_for_drive: bool,
}

impl MediaScope {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            generation: Arc::new(AtomicU64::new(0)),
            #[cfg(windows)]
            drive: None,
            #[cfg(windows)]
            wait_for_drive: false,
        }
    }
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}

impl Default for MediaScope {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub enum PreviewContent {
    Loading,
    Image(Arc<RenderImage>),
    Text {
        text: Arc<str>,
        #[cfg_attr(target_os = "macos", allow(dead_code))]
        truncated: bool,
    },
    Metadata {
        reason: Arc<str>,
    },
}

pub fn is_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "ico"
            | "avif"
            | "heic"
            | "heif"
            | "jxl"
            | "svg"
            | "psd"
            | "dng"
            | "cr2"
            | "cr3"
            | "nef"
            | "arw"
            | "orf"
            | "rw2"
    )
}

pub fn should_use_gallery<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> bool {
    let mut files = 0usize;
    let mut images = 0usize;
    for entry in entries {
        if entry.kind == EntryKind::File {
            files += 1;
            images += usize::from(is_image_path(&entry.path));
        }
    }
    gallery_ratio(images, files)
}

fn gallery_ratio(images: usize, files: usize) -> bool {
    files != 0 && (images as u128) * 5 >= (files as u128) * 4
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Kind {
    Thumbnail(u32),
    Preview,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Key {
    #[cfg(windows)]
    drive: Option<crate::settings_data::DriveId>,
    path: PathBuf,
    modified: Option<SystemTime>,
    len: Option<u64>,
    kind: Kind,
}

impl Key {
    fn new(entry: &Entry, kind: Kind, _scope: &MediaScope) -> Self {
        Self {
            #[cfg(windows)]
            drive: _scope.drive,
            path: entry.path.clone(),
            modified: entry.modified,
            len: entry.size,
            kind,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Stage {
    Fast,
    Shell,
}

#[derive(Clone)]
struct Job {
    key: Key,
    scope: MediaScope,
    generation: u64,
    stage: Stage,
}

impl Job {
    fn id(&self) -> (u64, u64, Stage, &Key) {
        (self.scope.id, self.generation, self.stage, &self.key)
    }
    fn current(&self) -> bool {
        self.scope.generation.load(Ordering::Relaxed) == self.generation
    }
}

struct Queue {
    jobs: VecDeque<Job>,
    // Only the workers and bounded result batch can hold active jobs. Compare
    // borrowed identities without allocating paths for each visible request.
    active: Vec<Job>,
    #[cfg(windows)]
    priority: Option<prefetch::Priority>,
    #[cfg(windows)]
    preloading: Option<prefetch::Flight>,
    #[cfg(windows)]
    sources: prefetch::Sources,
    closed: bool,
    capacity: usize,
}

impl Queue {
    fn new(capacity: usize) -> Self {
        Self {
            jobs: VecDeque::new(),
            active: Vec::new(),
            #[cfg(windows)]
            priority: None,
            #[cfg(windows)]
            preloading: None,
            #[cfg(windows)]
            sources: Default::default(),
            closed: false,
            capacity,
        }
    }
    fn push(&mut self, job: Job) -> bool {
        if self.closed || self.capacity == 0 || !job.current() {
            return false;
        }
        if self.active.iter().any(|active| active.id() == job.id()) {
            return true;
        }
        #[cfg(windows)]
        if let Some(flight) = &mut self.preloading
            && job.key == flight.key
        {
            flight.demand = Some(job);
            return true;
        }
        self.jobs
            .retain(|queued| queued.current() && queued.id() != job.id());
        if self.jobs.len() >= self.capacity {
            let oldest_thumbnail = self
                .jobs
                .iter()
                .position(|queued| matches!(queued.key.kind, Kind::Thumbnail(_)))
                .unwrap_or(0);
            self.jobs.remove(oldest_thumbnail);
        }
        self.jobs.push_back(job);
        true
    }
    fn pop(&mut self) -> Option<Job> {
        self.jobs.retain(Job::current);
        let index = self
            .jobs
            .iter()
            .rposition(|job| job.key.kind == Kind::Preview);
        #[cfg(windows)]
        let index = index.or_else(|| self.priority.as_ref()?.next(&self.jobs));
        let index = index.or_else(|| self.jobs.len().checked_sub(1))?;
        let job = self.jobs.remove(index)?;
        self.active.push(job.clone());
        Some(job)
    }
    fn complete(&mut self, job: &Job) {
        self.active.retain(|active| active.id() != job.id());
    }
}

struct WorkerQueue {
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl WorkerQueue {
    fn new() -> Self {
        Self {
            queue: Mutex::new(Queue::new(QUEUE_CAPACITY)),
            wake: Condvar::new(),
        }
    }
    /// False if this worker is unavailable, including a failed spawn.
    fn push(&self, job: Job) -> bool {
        let accepted = self
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(job);
        if accepted {
            self.wake.notify_one();
        }
        accepted
    }
    fn next(&self) -> Option<Job> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if queue.closed {
                return None;
            }
            if let Some(job) = queue.pop() {
                return Some(job);
            }
            queue = self.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn complete(&self, job: &Job) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .complete(job);
    }
    fn close(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.closed = true;
        queue.jobs.clear();
        self.wake.notify_all();
    }
}

struct Cached {
    value: PreviewContent,
    complete: bool,
}

impl CacheValue for Cached {
    fn image(&self) -> Option<&Arc<RenderImage>> {
        match &self.value {
            PreviewContent::Image(image) => Some(image),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        match &self.value {
            PreviewContent::Image(image) => image.as_bytes(0).map_or(0, <[u8]>::len),
            PreviewContent::Text { text, .. } => text.len(),
            PreviewContent::Metadata { reason } => reason.len(),
            PreviewContent::Loading => 0,
        }
    }
}

pub struct MediaCache {
    #[cfg(windows)]
    prefetch: Option<prefetch::Prefetcher>,
    store: ImageCache<Key, Cached>,
    by_path: HashMap<PathBuf, Vec<Key>>,
    fast: Arc<WorkerQueue>,
    shell: Arc<WorkerQueue>,
    _receiver: Task<()>,
}

struct Completed {
    job: Job,
    value: Option<PreviewContent>,
    final_stage: bool,
}

impl MediaCache {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let fast = Arc::new(WorkerQueue::new());
        let shell = Arc::new(WorkerQueue::new());
        // Small result capacity also bounds decoded images waiting for the UI.
        let (tx, rx) = async_channel::bounded::<Completed>(4);
        #[cfg(windows)]
        let prefetch = Some(prefetch::Prefetcher::new(tx.clone()));
        let fast_queue = fast.clone();
        let shell_queue = shell.clone();
        let fast_tx = tx.clone();
        if std::thread::Builder::new()
            .name("media-decode".into())
            .spawn(move || {
                while let Some(job) = fast_queue.next() {
                    if !job.current() {
                        fast_queue.complete(&job);
                        continue;
                    }
                    let (value, needs_shell) = load_fast(&job, &fast_queue);
                    if job.current() {
                        if fast_tx
                            .send_blocking(Completed {
                                job: job.clone(),
                                value: Some(value),
                                final_stage: !needs_shell,
                            })
                            .is_err()
                        {
                            break;
                        }
                        if needs_shell {
                            let mut next = job.clone();
                            next.stage = Stage::Shell;
                            shell_queue.push(next);
                        }
                    } else {
                        fast_queue.complete(&job);
                    }
                }
            })
            .is_err()
        {
            fast.close();
        }
        #[cfg(windows)]
        {
            let shell_queue = shell.clone();
            if std::thread::Builder::new()
                .name("media-shell".into())
                .spawn(move || {
                    use windows_sys::Win32::System::Com::{
                        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
                    };
                    let initialized = unsafe {
                        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32)
                    } >= 0;
                    while let Some(job) = shell_queue.next() {
                        if !job.current() {
                            shell_queue.complete(&job);
                            continue;
                        }
                        let edge = match job.key.kind {
                            Kind::Thumbnail(edge) => edge,
                            Kind::Preview => 1024,
                        };
                        let value = initialized
                            .then(|| windows::thumbnail(&job.key.path, edge))
                            .flatten()
                            .map(render_image_bgra);
                        if job.current() {
                            if tx
                                .send_blocking(Completed {
                                    job: job.clone(),
                                    value,
                                    final_stage: true,
                                })
                                .is_err()
                            {
                                break;
                            }
                        } else {
                            shell_queue.complete(&job);
                        }
                    }
                    if initialized {
                        unsafe {
                            CoUninitialize();
                        }
                    }
                })
                .is_err()
            {
                shell.close();
            }
        }
        #[cfg(not(windows))]
        drop(tx);
        let receiver = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                // A directly requested preview is latency-sensitive; thumbnail
                // bursts can still be batched to keep gallery repaints bounded.
                if first.job.key.kind != Kind::Preview {
                    cx.background_executor()
                        .timer(Duration::from_millis(8))
                        .await;
                }
                let mut batch = vec![first];
                while batch.len() < 8 {
                    match rx.try_recv() {
                        Ok(result) => batch.push(result),
                        Err(_) => break,
                    }
                }
                if this
                    .update(cx, |this, cx| {
                        let mut changed = false;
                        for completed in batch {
                            match completed.job.stage {
                                Stage::Fast => this.fast.complete(&completed.job),
                                Stage::Shell => this.shell.complete(&completed.job),
                            }
                            if completed.job.current() {
                                this.accept(completed, cx);
                                changed = true;
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            #[cfg(windows)]
            prefetch,
            store: ImageCache::new(CACHE_ENTRIES, CACHE_BYTES),
            by_path: HashMap::new(),
            fast,
            shell,
            _receiver: receiver,
        }
    }

    pub fn get_thumbnail(
        &mut self,
        entry: &Entry,
        edge: u32,
        scope: &MediaScope,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        self.flush_pending_drops(cx);
        if entry.kind != EntryKind::File || !is_image_path(&entry.path) {
            return None;
        }
        #[cfg(windows)]
        if scope.wait_for_drive {
            return None;
        }
        let mut key = Key::new(entry, Kind::Preview, scope);
        #[cfg(windows)]
        if let Some(image) = self.store.get(&key).and_then(Cached::image) {
            return Some(image.clone());
        }
        key.kind = Kind::Thumbnail(edge.clamp(64, 512));
        match self.get(key, scope) {
            PreviewContent::Image(image) => Some(image),
            PreviewContent::Loading => self.cached_thumbnail(entry, scope),
            _ => None,
        }
    }

    #[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code))]
    pub fn get_preview(
        &mut self,
        entry: &Entry,
        scope: &MediaScope,
        cx: &mut Context<Self>,
    ) -> PreviewContent {
        self.flush_pending_drops(cx);
        if entry.kind != EntryKind::File {
            return PreviewContent::Metadata {
                reason: "フォルダーやリンクは詳細情報を表示します".into(),
            };
        }
        let content = self.get(Key::new(entry, Kind::Preview, scope), scope);
        if matches!(content, PreviewContent::Loading) {
            // Reuse an already decoded gallery/inspector image immediately while
            // the full preview is queued. Only identical file versions qualify.
            if let Some(image) = self.cached_thumbnail(entry, scope) {
                return PreviewContent::Image(image);
            }
        }
        content
    }

    pub fn flush_pending_drops(&mut self, cx: &mut Context<Self>) {
        for image in self.store.drain_ready_drops() {
            cx.drop_image(image, None);
        }
    }

    fn cached_thumbnail(&mut self, entry: &Entry, _scope: &MediaScope) -> Option<Arc<RenderImage>> {
        let key = self
            .by_path
            .get(&entry.path)?
            .iter()
            .filter(|key| {
                #[cfg(windows)]
                if key.drive != _scope.drive {
                    return false;
                }
                key.modified == entry.modified
                    && key.len == entry.size
                    && matches!(key.kind, Kind::Thumbnail(_))
            })
            .max_by_key(|key| self.store.peek(key).map(Cached::bytes))?;
        self.store.get(key)?.image().cloned()
    }

    fn get(&mut self, key: Key, scope: &MediaScope) -> PreviewContent {
        let cached = self.store.get(&key);
        let job = |stage| Job {
            key,
            scope: scope.clone(),
            generation: scope.generation.load(Ordering::Relaxed),
            stage,
        };
        if let Some(cached) = cached {
            if !cached.complete && self.shell.push(job(Stage::Shell)) && cached.image().is_none() {
                return PreviewContent::Loading;
            }
            return cached.value.clone();
        }
        if self.fast.push(job(Stage::Fast)) {
            PreviewContent::Loading
        } else {
            PreviewContent::Metadata {
                reason: "プレビューのワーカーを開始できませんでした".into(),
            }
        }
    }

    fn accept(&mut self, completed: Completed, cx: &mut Context<Self>) {
        let key = completed.job.key;
        // A late fast result must never replace an already refined image.
        if completed.job.stage == Stage::Fast
            && self.store.peek(&key).is_some_and(|cached| cached.complete)
        {
            return;
        }
        let mut value = completed
            .value
            .or_else(|| self.store.peek(&key).map(|cached| cached.value.clone()))
            .unwrap_or_else(|| PreviewContent::Metadata {
                reason: "この形式のプレビューを生成できませんでした".into(),
            });
        if let PreviewContent::Image(new) = &value
            && let Some(old) = self.store.peek(&key)
            && old.image().is_some()
            && new.as_bytes(0).map_or(0, <[u8]>::len) < old.bytes()
        {
            value = old.value.clone();
        }
        let thumbnail =
            matches!(key.kind, Kind::Thumbnail(_)) && matches!(value, PreviewContent::Image(_));
        let cached = Cached {
            value,
            complete: completed.final_stage,
        };
        let by_path = &mut self.by_path;
        let indexed = thumbnail.then(|| key.clone());
        if self.store.insert_with_eviction(key, cached, |old| {
            if matches!(old.kind, Kind::Thumbnail(_))
                && let Some(keys) = by_path.get_mut(&old.path)
            {
                keys.retain(|key| key != old);
                if keys.is_empty() {
                    by_path.remove(&old.path);
                }
            }
        }) && let Some(key) = indexed
        {
            by_path.entry(key.path.clone()).or_default().push(key);
        }
        self.flush_pending_drops(cx);
    }
}

impl Drop for MediaCache {
    fn drop(&mut self) {
        self.fast.close();
        self.shell.close();
    }
}

fn render_image_bgra(image: image::RgbaImage) -> PreviewContent {
    // GPUI RenderImage consumes straight BGRA, despite image::RgbaImage's name.
    PreviewContent::Image(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

fn render_image(mut image: image::RgbaImage) -> PreviewContent {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    render_image_bgra(image)
}

fn load_fast(job: &Job, _queue: &WorkerQueue) -> (PreviewContent, bool) {
    let fallback = |reason: String| {
        (
            PreviewContent::Metadata {
                reason: reason.into(),
            },
            false,
        )
    };
    let metadata = match std::fs::symlink_metadata(&job.key.path) {
        Ok(metadata) => metadata,
        Err(e) => return fallback(e.to_string()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return fallback("通常のファイルのみプレビューできます".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Avoid hydrating cloud placeholders or traversing reparse points implicitly.
        if metadata.file_attributes() & 0x400 != 0 {
            return fallback("リンク・クラウド上のファイルは既定のアプリで開いてください".into());
        }
    }
    if !job.current() {
        return fallback("キャンセルしました".into());
    }
    if is_image_path(&job.key.path) {
        let edge = match job.key.kind {
            Kind::Thumbnail(edge) => {
                if cfg!(windows) {
                    edge.min(160)
                } else {
                    edge
                }
            }
            Kind::Preview => 1600,
        };
        let image = decode::read_bytes(&job.key.path).and_then(|bytes| {
            let result = decode::decode_bytes(&bytes, edge);
            #[cfg(windows)]
            if result.is_ok() && matches!(job.key.kind, Kind::Thumbnail(_)) {
                _queue.remember_source(&job.key, bytes);
            }
            result
        });
        match image {
            Ok(image) => (
                render_image(image),
                cfg!(windows) && matches!(job.key.kind, Kind::Thumbnail(_)),
            ),
            Err(reason) => (
                PreviewContent::Metadata {
                    reason: reason.into(),
                },
                cfg!(windows),
            ),
        }
    } else if job.key.kind == Kind::Preview && is_text_path(&job.key.path) {
        match std::fs::File::open(&job.key.path).and_then(decode::text) {
            Ok(Some((text, truncated))) => (
                PreviewContent::Text {
                    text: text.into(),
                    truncated,
                },
                false,
            ),
            Ok(None) => {
                fallback("この文字コード・バイナリ形式は内蔵プレビューに対応していません".into())
            }
            Err(error) => fallback(error.to_string()),
        }
    } else {
        fallback("この形式は既定のアプリで開いてください".into())
    }
}

fn is_text_path(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "markdown"
            | "rs"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "json"
            | "html"
            | "htm"
            | "css"
            | "csv"
            | "tsv"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "log"
            | "ini"
            | "c"
            | "cpp"
            | "h"
            | "py"
            | "sh"
            | "bat"
            | "ps1"
            | "srt"
    ) || matches!(
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "readme" | "license" | "dockerfile" | "makefile"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;
    fn job(name: &str, scope: &MediaScope, kind: Kind) -> Job {
        Job {
            key: Key {
                #[cfg(windows)]
                drive: scope.drive,
                path: name.into(),
                modified: None,
                len: None,
                kind,
            },
            scope: scope.clone(),
            generation: scope.generation.load(Ordering::Relaxed),
            stage: Stage::Fast,
        }
    }
    fn test_cache(cx: &mut Context<MediaCache>) -> MediaCache {
        MediaCache {
            #[cfg(windows)]
            prefetch: None,
            store: ImageCache::new(CACHE_ENTRIES, CACHE_BYTES),
            by_path: HashMap::new(),
            fast: Arc::new(WorkerQueue::new()),
            shell: Arc::new(WorkerQueue::new()),
            _receiver: cx.spawn(async |_, _| {}),
        }
    }
    #[test]
    fn gallery_threshold_requires_files_and_includes_exactly_eighty_percent() {
        assert!(!gallery_ratio(0, 0));
        assert!(!gallery_ratio(3, 4));
        assert!(gallery_ratio(4, 5));
        assert!(gallery_ratio(1, 1));
        assert!(!gallery_ratio(0, 10));
        assert!(is_image_path(Path::new("写真.JPEG")));
        assert!(!is_image_path(Path::new("picture.jpg.exe")));
    }
    #[test]
    fn new_demand_replaces_old_queue_and_preview_goes_first() {
        let scope = MediaScope::new();
        let mut queue = Queue::new(2);
        queue.push(job("a", &scope, Kind::Thumbnail(128)));
        queue.push(job("b", &scope, Kind::Preview));
        queue.push(job("c", &scope, Kind::Thumbnail(128)));
        assert_eq!(queue.jobs.len(), 2);
        assert_eq!(queue.pop().unwrap().key.path, PathBuf::from("b"));
        assert_eq!(queue.pop().unwrap().key.path, PathBuf::from("c"));
    }
    #[test]
    fn repainting_deduplicates_pending_and_active_jobs_within_each_scope() {
        let scope = MediaScope::new();
        let mut queue = Queue::new(4);
        let request = job("same.png", &scope, Kind::Preview);
        queue.push(request.clone());
        queue.push(request.clone());
        let active = queue.pop().unwrap();
        assert!(queue.push(request.clone()));
        assert!(queue.jobs.is_empty());
        queue.push(job("same.png", &MediaScope::new(), Kind::Preview));
        assert_eq!(queue.jobs.len(), 1);
        queue.complete(&active);
        queue.push(request);
        assert_eq!(queue.jobs.len(), 2);
    }

    #[gpui::test]
    fn unavailable_workers_report_failure_instead_of_loading_forever(
        cx: &mut gpui::TestAppContext,
    ) {
        let cache = cx.new(test_cache);
        cache.update(cx, |cache, cx| {
            let scope = MediaScope::new();
            let request = job("unsupported.png", &scope, Kind::Preview);
            let key = request.key.clone();
            cache.fast.close();
            assert!(matches!(
                cache.get(key.clone(), &scope),
                PreviewContent::Metadata { .. }
            ));
            cache.accept(
                Completed {
                    job: request,
                    value: Some(PreviewContent::Metadata {
                        reason: "decode failed".into(),
                    }),
                    final_stage: false,
                },
                cx,
            );
            assert!(matches!(
                cache.get(key.clone(), &scope),
                PreviewContent::Loading
            ));
            cache.shell.close();
            assert!(matches!(
                cache.get(key, &scope),
                PreviewContent::Metadata { reason } if &*reason == "decode failed"
            ));
        });
    }
    #[test]
    fn cancelled_scopes_discard_queue_and_allow_same_file_in_new_generation() {
        let scope = MediaScope::new();
        let mut queue = Queue::new(2);
        queue.push(job("a", &scope, Kind::Preview));
        let old = queue.pop().unwrap();
        scope.cancel();
        queue.push(job("a", &scope, Kind::Preview));
        let new = queue.pop().unwrap();
        assert!(!old.current());
        assert!(new.current());
        queue.complete(&old);
        queue.complete(&new);
        queue.push(job("b", &scope, Kind::Preview));
        scope.cancel();
        assert!(queue.pop().is_none());
    }

    #[gpui::test]
    fn cache_budget_is_bounded_and_late_fast_results_keep_refined_identity(
        cx: &mut gpui::TestAppContext,
    ) {
        // Pure cache test: do not start OS workers under GPUI's deterministic
        // scheduler, which rejects nondeterministic worker wakeups in full suites.
        let cache = cx.new(test_cache);
        let scope = MediaScope::new();
        cache.update(cx, |cache, cx| {
            let value = render_image(image::RgbaImage::new(512, 512));
            for i in 0..100 {
                cache.accept(
                    Completed {
                        job: job(&i.to_string(), &scope, Kind::Thumbnail(512)),
                        value: Some(value.clone()),
                        final_stage: true,
                    },
                    cx,
                );
            }
            let (count, bytes) = cache.store.usage();
            assert!(bytes <= CACHE_BYTES);
            assert!(count <= CACHE_ENTRIES);
            assert_eq!(cache.by_path.values().map(Vec::len).sum::<usize>(), count);
            let mut refined = job("latest", &scope, Kind::Thumbnail(512));
            refined.stage = Stage::Shell;
            cache.accept(
                Completed {
                    job: refined.clone(),
                    value: Some(value.clone()),
                    final_stage: true,
                },
                cx,
            );
            let PreviewContent::Image(expected) = value else {
                unreachable!()
            };
            let mut fast = refined.clone();
            fast.stage = Stage::Fast;
            cache.accept(
                Completed {
                    job: fast,
                    value: Some(render_image(image::RgbaImage::new(160, 160))),
                    final_stage: false,
                },
                cx,
            );
            let PreviewContent::Image(actual) = &cache.store.peek(&refined.key).unwrap().value
            else {
                panic!("image missing")
            };
            assert!(Arc::ptr_eq(&expected, actual));
            cache.accept(
                Completed {
                    job: refined.clone(),
                    value: None,
                    final_stage: true,
                },
                cx,
            );
            let PreviewContent::Image(actual) = &cache.store.peek(&refined.key).unwrap().value
            else {
                panic!("failed refinement discarded fallback")
            };
            assert!(Arc::ptr_eq(&expected, actual));
        });
    }

    #[test]
    fn bgra_upload_preserves_red_and_alpha() {
        let image = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 128]));
        let PreviewContent::Image(image) = render_image(image) else {
            unreachable!()
        };
        assert_eq!(image.as_bytes(0).unwrap(), &[0, 0, 255, 128]);
        let bgra = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 255, 128]));
        let PreviewContent::Image(bgra) = render_image_bgra(bgra) else {
            unreachable!()
        };
        assert_eq!(bgra.as_bytes(0).unwrap(), &[0, 0, 255, 128]);
    }

    #[gpui::test]
    fn preview_reuses_largest_thumbnail_only_for_the_current_file_version(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut entry = None;
        explorer_core::list_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &explorer_core::CancelToken::new(),
            |event| {
                if let explorer_core::ListingEvent::Batch(batch) = event {
                    entry = entry
                        .take()
                        .or_else(|| batch.into_iter().find(|e| e.kind == EntryKind::File));
                }
                true
            },
        );
        let mut entry = entry.expect("fixture file");
        entry.path = "preview-fixture.png".into();
        entry.modified = None;
        entry.size = Some(123);
        let scope = MediaScope::new();
        let cache = cx.new(test_cache);
        cache.update(cx, |cache, cx| {
            for edge in [64, 128] {
                let mut job = job("preview-fixture.png", &scope, Kind::Thumbnail(edge));
                job.key.len = entry.size;
                cache.accept(
                    Completed {
                        job,
                        value: Some(render_image(image::RgbaImage::new(edge, edge))),
                        final_stage: true,
                    },
                    cx,
                );
            }
            let PreviewContent::Image(image) = cache.get_preview(&entry, &scope, cx) else {
                panic!("cached thumbnail should appear without waiting for full decode");
            };
            assert_eq!(image.as_bytes(0).unwrap().len(), 128 * 128 * 4);
            assert_eq!(cache.fast.queue.lock().unwrap().jobs.len(), 1);
            let inspector = cache.get_thumbnail(&entry, 232, &scope, cx).unwrap();
            assert!(Arc::ptr_eq(&image, &inspector));
            let mut incomplete = job("preview-fixture.png", &scope, Kind::Thumbnail(232));
            incomplete.key.len = entry.size;
            cache.accept(
                Completed {
                    job: incomplete,
                    value: Some(PreviewContent::Metadata {
                        reason: "waiting for shell".into(),
                    }),
                    final_stage: false,
                },
                cx,
            );
            let during_shell = cache.get_thumbnail(&entry, 232, &scope, cx).unwrap();
            assert!(Arc::ptr_eq(&image, &during_shell));
            entry.size = Some(124);
            assert!(cache.get_thumbnail(&entry, 232, &scope, cx).is_none());
            assert!(matches!(
                cache.get_preview(&entry, &scope, cx),
                PreviewContent::Loading
            ));
            entry.size = Some(123);
            entry.modified = Some(SystemTime::UNIX_EPOCH);
            assert!(matches!(
                cache.get_preview(&entry, &scope, cx),
                PreviewContent::Loading
            ));
        });
    }

    #[gpui::test]
    fn evicted_images_held_by_views_defer_drop_until_last_reference_releases(
        cx: &mut gpui::TestAppContext,
    ) {
        let cache = cx.new(test_cache);
        let scope = MediaScope::new();
        cache.update(cx, |cache, cx| {
            let held_job = job("held.png", &scope, Kind::Thumbnail(512));
            cache.accept(
                Completed {
                    job: held_job.clone(),
                    value: Some(render_image(image::RgbaImage::new(512, 512))),
                    final_stage: true,
                },
                cx,
            );
            let view_ref = match &cache.store.peek(&held_job.key).unwrap().value {
                PreviewContent::Image(image) => image.clone(),
                _ => panic!("expected cached image"),
            };

            // Fill the 64 MiB budget with distinct 1 MiB images so "held.png" is evicted.
            for i in 0..64 {
                cache.accept(
                    Completed {
                        job: job(&format!("fill-{i}.png"), &scope, Kind::Thumbnail(512)),
                        value: Some(render_image(image::RgbaImage::new(512, 512))),
                        final_stage: true,
                    },
                    cx,
                );
            }
            assert!(cache.store.peek(&held_job.key).is_none());
            assert_eq!(cache.store.pending().len(), 1);
            assert!(Arc::ptr_eq(&cache.store.pending()[0], &view_ref));
            assert_eq!(Arc::strong_count(&view_ref), 2);

            // Flushing while the view still holds the image keeps it pending.
            cache.flush_pending_drops(cx);
            assert_eq!(cache.store.pending().len(), 1);

            // Replacing an unheld entry drops it immediately rather than queueing it.
            let unheld_job = job("unheld.png", &scope, Kind::Thumbnail(64));
            cache.accept(
                Completed {
                    job: unheld_job.clone(),
                    value: Some(render_image(image::RgbaImage::new(64, 64))),
                    final_stage: false,
                },
                cx,
            );
            let mut refined_unheld = unheld_job;
            refined_unheld.stage = Stage::Shell;
            cache.accept(
                Completed {
                    job: refined_unheld,
                    value: Some(render_image(image::RgbaImage::new(128, 128))),
                    final_stage: true,
                },
                cx,
            );
            assert_eq!(cache.store.pending().len(), 1);

            // Once the view releases its reference, flushing drains the pending drop.
            drop(view_ref);
            assert_eq!(Arc::strong_count(&cache.store.pending()[0]), 1);
            cache.flush_pending_drops(cx);
            assert!(cache.store.pending().is_empty());
        });
    }
}
