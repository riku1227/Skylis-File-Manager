//! Shared LRU and GPUI image lifetime rules for media and Shell icons.
use gpui::RenderImage;
use std::{
    collections::{BTreeMap, HashMap},
    hash::Hash,
    sync::Arc,
};

pub(crate) trait CacheValue {
    fn image(&self) -> Option<&Arc<RenderImage>>;
    fn bytes(&self) -> usize;
}

/// Bound negative entries as well as pixel and text storage. An evicted image
/// stays alive until the last view using its GPUI ID has released its clone.
pub(crate) struct ImageCache<K, V> {
    entries: HashMap<K, (u64, V)>,
    recency: BTreeMap<u64, K>,
    pending: Vec<Arc<RenderImage>>,
    clock: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl<K: Clone + Eq + Hash, V: CacheValue> ImageCache<K, V> {
    pub(crate) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeMap::new(),
            pending: Vec::new(),
            clock: 0,
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    pub(crate) fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|(_, value)| value)
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        let (used, value) = self.entries.get_mut(key)?;
        // Reuse the owned key. Visible paths are touched every frame.
        let key = self.recency.remove(used).expect("missing LRU entry");
        self.clock += 1;
        *used = self.clock;
        self.recency.insert(*used, key);
        Some(value)
    }

    pub(crate) fn insert_with_eviction(
        &mut self,
        key: K,
        value: V,
        mut evicted: impl FnMut(&K),
    ) -> bool {
        let bytes = value.bytes();
        if bytes > self.max_bytes || self.max_entries == 0 {
            return false;
        }
        if let Some((used, old)) = self.entries.remove(&key) {
            self.recency.remove(&used);
            evicted(&key);
            self.release(old, &value);
        }
        while self.entries.len() >= self.max_entries || self.bytes > self.max_bytes - bytes {
            let (_, oldest) = self.recency.pop_first().expect("missing LRU entry");
            let (_, old) = self.entries.remove(&oldest).expect("missing cache entry");
            evicted(&oldest);
            self.release(old, &value);
        }
        self.clock += 1;
        self.bytes += bytes;
        self.recency.insert(self.clock, key.clone());
        self.entries.insert(key, (self.clock, value));
        true
    }

    fn release(&mut self, old: V, incoming: &V) {
        self.bytes -= old.bytes();
        if let Some(image) = old.image()
            && !incoming.image().is_some_and(|new| Arc::ptr_eq(image, new))
            && (Arc::strong_count(image) == 1
                || !self.pending.iter().any(|p| Arc::ptr_eq(p, image)))
        {
            self.pending.push(image.clone());
        }
    }

    pub(crate) fn drain_ready_drops(&mut self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.pending
            .extract_if(.., |image| Arc::strong_count(image) == 1)
    }

    #[cfg(test)]
    pub(crate) fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.keys()
    }

    #[cfg(test)]
    pub(crate) fn usage(&self) -> (usize, usize) {
        assert_eq!(self.recency.len(), self.entries.len());
        (self.entries.len(), self.bytes)
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> &[Arc<RenderImage>] {
        &self.pending
    }
}
