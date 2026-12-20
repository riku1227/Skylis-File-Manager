//! Warm the drive provider's cache through the mounted path, keeping Photos on the original file.
//! One lazy worker per shared media cache, one replaceable pending batch, no disk copies.
use super::*;
use crate::settings_data::DriveId;
use async_channel::{Receiver, Sender};
use std::{
    io::{self, Read},
    time::Instant,
};

const CHUNK: usize = 128 * 1024;
const REMEMBER: usize = 128;

struct Request {
    job: Job,
    decode: bool,
}

// A gallery may already have queued the whole window. Promote those requests in
// place instead of fetching their sources again. Repainting requeues thumbnails,
// so merely reordering the queue once would lose the prediction.
pub(super) struct Priority {
    scope: MediaScope,
    generation: u64,
    order: HashMap<PathBuf, usize>,
}

impl Priority {
    pub(super) fn next(&self, jobs: &VecDeque<Job>) -> Option<usize> {
        if self.scope.generation.load(Ordering::Relaxed) != self.generation {
            return None;
        }
        jobs.iter()
            .enumerate()
            .filter(|(_, job)| job.key.drive == self.scope.drive)
            .filter_map(|(ix, job)| self.order.get(&job.key.path).map(|&rank| (rank, ix)))
            .min()
            .map(|(_, ix)| ix)
    }
}

pub(super) struct Prefetcher {
    results: Sender<Completed>,
    pending: Option<Sender<Vec<Request>>>,
}

impl Prefetcher {
    pub(super) fn new(results: Sender<Completed>) -> Self {
        Self {
            results,
            pending: None,
        }
    }

    fn submit(&mut self, requests: Vec<Request>, foreground: &Arc<WorkerQueue>) {
        if requests.is_empty() {
            return;
        }
        let pending = self.pending.get_or_insert_with(|| {
            let (tx, rx) = async_channel::bounded(1);
            let results = self.results.clone();
            let foreground = foreground.clone();
            // A failed spawn disconnects the channel and leaves explicit opens unaffected.
            let _ = std::thread::Builder::new()
                .name("cloud-prefetch".into())
                .spawn(move || run(rx, results, foreground));
            tx
        });
        let _ = pending.force_send(requests);
    }
}

impl MediaCache {
    pub(crate) fn prefetch_images<'a>(
        &mut self,
        images: impl Iterator<Item = (&'a Entry, bool)>,
        scope: &MediaScope,
    ) {
        let Some(drive) = scope.drive else { return };
        let generation = scope.generation.load(Ordering::Relaxed);
        let mut requests = Vec::new();
        let mut order = HashMap::new();
        for (entry, decode) in images {
            order.insert(entry.path.clone(), order.len());
            let key = Key {
                drive: Some(drive),
                path: entry.path.clone(),
                modified: entry.modified,
                len: entry.size,
                kind: Kind::Preview,
            };
            // The visible gallery and inspector already read originals to build thumbnails.
            if self
                .entries
                .get(&key)
                .is_some_and(|c| matches!(c.value, PreviewContent::Image(_)))
                || (!decode
                    && self
                        .by_path
                        .get(&key.path)
                        .is_some_and(|keys| keys.iter().any(|thumb| same_version(thumb, &key))))
            {
                continue;
            }
            requests.push(Request {
                job: Job {
                    key,
                    scope: scope.clone(),
                    generation,
                    stage: Stage::Fast,
                },
                decode,
            });
        }
        if !order.is_empty() {
            let mut queue = self.fast.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.priority = Some(Priority {
                scope: scope.clone(),
                generation,
                order,
            });
            requests.retain(|r| r.decode || !queue.reading(&r.job.key));
        }
        if let Some(reader) = &mut self.prefetch {
            reader.submit(requests, &self.fast);
        }
    }
}

fn same_version(a: &Key, b: &Key) -> bool {
    a.drive == b.drive && a.path == b.path && a.modified == b.modified && a.len == b.len
}

impl Queue {
    fn keys(&self) -> impl Iterator<Item = &Key> {
        self.active
            .iter()
            .map(|j| &j.key)
            .chain(self.jobs.iter().filter(|j| j.current()).map(|j| &j.key))
    }

    fn reading(&self, key: &Key) -> bool {
        self.keys().any(|other| same_version(other, key))
    }
}

// Only retain compressed bytes for nearby gallery items whose thumbnails were
// already decoded. Move the buffer (never copy it) to the speculative decoder.
#[derive(Default)]
pub(super) struct Sources(VecDeque<(Key, Vec<u8>, Instant)>);

impl Sources {
    fn insert(&mut self, key: &Key, bytes: Vec<u8>) {
        const LIMIT: usize = 16 * 1024 * 1024;
        if bytes.capacity() > LIMIT || Some(bytes.len() as u64) != key.len {
            return;
        }
        self.0.retain(|(k, _, _)| !same_version(k, key));
        while self.0.len() >= 10
            || self.0.iter().map(|(_, b, _)| b.capacity()).sum::<usize>() + bytes.capacity() > LIMIT
        {
            self.0.pop_front();
        }
        self.0.push_back((key.clone(), bytes, Instant::now()));
    }

    fn take(&mut self, key: &Key) -> Option<Vec<u8>> {
        let i = self.0.iter().position(|(k, _, _)| same_version(key, k))?;
        let (_, bytes, at) = self.0.remove(i)?;
        (at.elapsed() < Duration::from_secs(30)).then_some(bytes)
    }
}

pub(super) struct Flight {
    pub(super) key: Key,
    pub(super) demand: Option<Job>,
}

impl WorkerQueue {
    pub(super) fn remember_source(&self, key: &Key, bytes: Vec<u8>) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = &queue.priority
            && key.drive == p.scope.drive
            && p.scope.generation.load(Ordering::Relaxed) == p.generation
            && p.order.contains_key(&key.path)
        {
            queue.sources.insert(key, bytes);
        }
    }

    // If the user reaches the predicted image, their live request owns the
    // result. A failed prediction must retry the normal decoder/Shell path.
    fn finish_prediction(&self, job: Job, image: Option<PreviewContent>) -> Option<Completed> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let demand = queue.preloading.take()?.demand.filter(Job::current);
        let Some(image) = image else {
            if let Some(request) = demand {
                queue.push(request);
                self.wake.notify_one();
            }
            return None;
        };
        let owner = demand.unwrap_or(job);
        if !owner.current() {
            return None;
        }
        queue.active.insert(owner.id());
        Some(Completed {
            job: owner,
            value: Some(image),
            final_stage: true,
        })
    }
}

fn run(rx: Receiver<Vec<Request>>, results: Sender<Completed>, foreground: Arc<WorkerQueue>) {
    let mut recent = VecDeque::<(Key, Instant)>::new();
    let mut scratch = vec![0; CHUNK];
    while let Ok(batch) = rx.recv_blocking() {
        for Request { job, decode } in batch {
            let current = || job.current() && rx.is_empty() && !rx.is_closed();
            if !current() {
                break;
            }
            let key = &job.key;
            let Some(drive) = key.drive else { continue };
            let warm = recent
                .iter()
                .any(|(k, at)| k == key && at.elapsed() < Duration::from_secs(60));
            if !decode && warm {
                continue;
            }

            // Wait behind explicit previews. Do not hold the queue mutex during
            // I/O, sleeps, decoding, or delivery of the result to the UI.
            let mut saved = None;
            let mut started = false;
            while current() {
                let mut queue = foreground.queue.lock().unwrap_or_else(|e| e.into_inner());
                let reading = queue.reading(key);
                if reading && (!decode || queue.keys().any(|k| k == key)) {
                    break;
                }
                if !reading && !queue.keys().any(|k| k.kind == Kind::Preview) {
                    if decode {
                        saved = queue.sources.take(key);
                        queue.preloading = Some(Flight {
                            key: key.clone(),
                            demand: None,
                        });
                    }
                    started = true;
                    break;
                }
                drop(queue);
                std::thread::sleep(Duration::from_millis(20));
            }
            if !started {
                continue;
            }
            let needed = || {
                let queue = foreground.queue.lock().unwrap_or_else(|e| e.into_inner());
                if decode
                    && queue
                        .preloading
                        .as_ref()
                        .is_some_and(|f| f.demand.as_ref().is_some_and(Job::current))
                {
                    return true;
                }
                current()
                    && !queue
                        .keys()
                        .any(|k| k.kind == Kind::Preview || same_version(k, key))
            };
            let read = if let Some(bytes) = saved {
                // A drive can be swapped while the folder remains open.
                // Revalidate its directory without re-reading the image.
                if key.path.parent().and_then(crate::cloud_drive::probe) == Some(drive) {
                    Ok(Some(bytes))
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            } else {
                read_source(drive, key, decode, &mut scratch, needed)
            };
            if read.is_ok() {
                if recent.len() == REMEMBER {
                    recent.pop_front();
                }
                recent.push_back((key.clone(), Instant::now()));
            }
            if decode {
                let image = read
                    .ok()
                    .flatten()
                    .filter(|_| needed())
                    .and_then(|bytes| decode::decode_bytes(bytes, 1600).ok())
                    .map(render_image);
                if let Some(result) = foreground.finish_prediction(job, image)
                    && results.send_blocking(result).is_err()
                {
                    return;
                }
            }
        }
    }
}

fn read_source(
    drive: DriveId,
    key: &Key,
    decode: bool,
    scratch: &mut [u8],
    current: impl Fn() -> bool,
) -> io::Result<Option<Vec<u8>>> {
    if !current() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let file = crate::cloud_drive::open_regular(&key.path, drive)?;
    let size = key.len.ok_or(io::ErrorKind::InvalidData)?;
    if !valid_file(&file, key) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let bytes = read_image(&file, size, decode, scratch, current)?;
    if !valid_file(&file, key) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn valid_file(file: &std::fs::File, key: &Key) -> bool {
    file.metadata().is_ok_and(|m| {
        m.is_file()
            && Some(m.len()) == key.len
            && m.len() <= decode::SOURCE_LIMIT
            && m.modified().ok() == key.modified
    })
}

fn read_image(
    mut file: impl Read,
    size: u64,
    decode: bool,
    scratch: &mut [u8],
    mut current: impl FnMut() -> bool,
) -> io::Result<Option<Vec<u8>>> {
    if !(1..=decode::SOURCE_LIMIT).contains(&size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut remaining = size as usize;
    let mut bytes = decode.then(|| Vec::with_capacity(remaining));
    while remaining != 0 {
        if !current() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = file.read(&mut scratch[..remaining.min(CHUNK)])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(bytes) = &mut bytes {
            bytes.extend_from_slice(&scratch[..n]);
        }
        remaining -= n;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn cloud_warming_is_cancellable_bounded_and_does_not_keep_raw_data() {
        let data = vec![7; CHUNK + 19];
        let mut scratch = vec![0; CHUNK];
        let mut input = Cursor::new(&data);
        let mut calls = 0;
        let err = read_image(&mut input, data.len() as u64, false, &mut scratch, || {
            calls += 1;
            calls == 1
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(input.position(), CHUNK as u64);
        assert!(
            read_image(&data[..], data.len() as u64, false, &mut scratch, || true)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            read_image(&data[..], data.len() as u64, true, &mut scratch, || true)
                .unwrap()
                .unwrap(),
            data
        );
        assert_eq!(
            read_image(
                &data[..],
                data.len() as u64 + 1,
                false,
                &mut scratch,
                || true
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(
            read_image(
                &data[..],
                decode::SOURCE_LIMIT + 1,
                true,
                &mut scratch,
                || true
            )
            .is_err()
        );
    }

    fn make_job(name: &str, kind: Kind, scope: &MediaScope) -> Job {
        Job {
            key: Key {
                drive: scope.drive,
                path: name.into(),
                kind,
                modified: None,
                len: Some(100),
            },
            scope: scope.clone(),
            generation: 0,
            stage: Stage::Fast,
        }
    }

    #[test]
    fn cloud_replacement_cannot_inherit_sources_or_in_flight_previews() {
        let volume = DriveId {
            letter: b'P',
            serial: 1,
            fingerprint: 2,
        };
        let mut scope = MediaScope::new();
        scope.drive = Some(volume);
        let warm = make_job("same.png", Kind::Preview, &scope);
        let mut queue = Queue::new(2);
        queue.sources.insert(&warm.key, vec![1; 100]);
        queue.preloading = Some(Flight {
            key: warm.key.clone(),
            demand: None,
        });
        scope.drive = Some(DriveId {
            fingerprint: 3,
            ..volume
        });
        let new = make_job("same.png", Kind::Preview, &scope);
        assert!(queue.sources.take(&new.key).is_none());
        queue.push(new.clone());
        assert_eq!(queue.pop().unwrap().key, new.key);
        assert!(queue.preloading.unwrap().demand.is_none());
    }

    #[test]
    fn cloud_in_flight_preview_promotes_to_demand_and_retries_failures() {
        let worker = WorkerQueue::new();
        for success in [true, false] {
            let predicted = MediaScope::new();
            let demanded = MediaScope::new();
            let warm = make_job("next.png", Kind::Preview, &predicted);
            let show = make_job("next.png", Kind::Preview, &demanded);
            worker.queue.lock().unwrap().preloading = Some(Flight {
                key: warm.key.clone(),
                demand: None,
            });
            worker.push(show.clone());
            assert!(worker.queue.lock().unwrap().jobs.is_empty());
            predicted.cancel();
            let image = success.then(|| render_image(image::RgbaImage::new(1, 1)));
            let completed = worker.finish_prediction(warm, image);
            let mut q = worker.queue.lock().unwrap();
            assert!(q.preloading.is_none());
            if success {
                let job = completed.unwrap().job;
                assert_eq!(job.id(), show.id());
                assert!(q.jobs.is_empty() && q.active.contains(&show.id()));
                q.complete(&job);
            } else {
                assert!(completed.is_none());
                let retry = q.pop().unwrap();
                assert_eq!(retry.id(), show.id());
                q.complete(&retry);
            }
        }
    }

    #[test]
    fn cloud_sources_transfer_once_only_for_matching_versions_and_within_budget() {
        let mut sources = Sources::default();
        let mut k = make_job("a.jpg", Kind::Thumbnail(112), &MediaScope::new()).key;
        sources.insert(&k, vec![1; 100]);
        k.kind = Kind::Preview;
        k.modified = Some(SystemTime::UNIX_EPOCH);
        assert!(sources.take(&k).is_none());
        k.modified = None;
        assert_eq!(sources.take(&k).unwrap(), vec![1; 100]);
        assert!(sources.take(&k).is_none());
        for i in 0..12 {
            k.path = format!("{i}.jpg").into();
            sources.insert(&k, vec![1; 100]);
        }
        assert_eq!(sources.0.len(), 10);
        let oversized = Vec::<u8>::with_capacity(17 * 1024 * 1024);
        k.len = Some(0);
        sources.insert(&k, oversized);
        assert!(sources.take(&k).is_none());
    }

    #[test]
    fn cloud_queue_respects_explicit_demand_and_discards_stale_order() {
        let predict = MediaScope::new();
        let demand = MediaScope::new();
        let mut q = Queue::new(20);
        q.priority = Some(Priority {
            scope: predict.clone(),
            generation: 0,
            order: HashMap::from([("next.png".into(), 0), ("prev.png".into(), 1)]),
        });
        let thumb = Kind::Thumbnail(112);
        for name in ["next.png", "prev.png", "other.png"] {
            q.push(make_job(name, thumb, &demand));
        }
        let explicit = make_job("current.png", Kind::Preview, &demand);
        q.push(explicit);
        assert_eq!(q.pop().unwrap().key.kind, Kind::Preview);
        let mut version = make_job("next.png", Kind::Preview, &demand).key;
        assert!(q.reading(&version));
        assert_eq!(q.pop().unwrap().key.path, version.path);
        assert!(q.reading(&version));
        version.len = Some(101);
        assert!(!q.reading(&version));
        predict.cancel();
        assert_eq!(q.pop().unwrap().key.path, PathBuf::from("other.png"));
    }

    #[test]
    #[ignore = "requires a mounted cloud drive and SKYLIS_CLOUD_TEST_FILE pointing to a small image"]
    fn live_cloud_predecode_uses_enumerated_version_and_preview_key() {
        let path = PathBuf::from(std::env::var_os("SKYLIS_CLOUD_TEST_FILE").unwrap());
        let drive = crate::cloud_drive::probe(path.parent().unwrap()).unwrap();
        let entry = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .find(|e| e.path() == path)
            .unwrap();
        let metadata = entry.metadata().unwrap();
        assert!(metadata.len() <= 1024 * 1024 && is_image_path(&path));
        let key = Key {
            drive: Some(drive),
            path,
            kind: Kind::Preview,
            modified: metadata.modified().ok(),
            len: Some(metadata.len()),
        };
        let scope = MediaScope::new();
        let job = Job {
            key: key.clone(),
            scope,
            generation: 0,
            stage: Stage::Fast,
        };
        let (tx, rx) = async_channel::bounded(1);
        let (out, results) = async_channel::bounded(1);
        let worker = std::thread::spawn(move || run(rx, out, Arc::new(WorkerQueue::new())));
        tx.try_send(vec![Request { job, decode: true }]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while results.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(tx);
        worker.join().unwrap();
        let result = results
            .try_recv()
            .expect("the mounted image should produce a preview");
        assert!(result.job.key == key && result.final_stage);
        assert!(matches!(result.value, Some(PreviewContent::Image(_))));
    }
}
