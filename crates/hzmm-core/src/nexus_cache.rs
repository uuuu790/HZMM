//! ipc/nexus-cache.ts — a small in-memory TTL cache for the Nexus read calls,
//! so switching sort tabs or typing a search does not repeat identical
//! requests. Keys carry [`CACHE_VERSION`]; bumping it drops every old entry.

use crate::fsx;
use indexmap::IndexMap;
use std::any::Any;
use std::sync::{Arc, Mutex};

pub const CACHE_VERSION: &str = "v2";

/// Lifetimes in ms (CACHE_TTL).
pub mod ttl {
    pub const LIST: i64 = 60 * 60 * 1000;
    pub const DETAIL: i64 = 60 * 60 * 1000;
    pub const FILES: i64 = 30 * 60 * 1000;
    pub const VALIDATE: i64 = 5 * 60 * 1000;
    /// Search results expire fast: players iterate on queries quickly.
    pub const SEARCH: i64 = 2 * 60 * 1000;
}

/// Bound so a long session of search typing can't grow it without end; the
/// oldest insertion goes first (close enough to LRU for a dedupe cache).
pub const MAX_ENTRIES: usize = 200;

struct Entry {
    data: Arc<dyn Any + Send + Sync>,
    expires: i64,
}

#[derive(Default)]
pub struct Cache {
    entries: Mutex<IndexMap<String, Entry>>,
}

fn cache_key(key: &str) -> String {
    format!("{CACHE_VERSION}:{key}")
}

impl Cache {
    /// What was stored under `key` as a `T`, unless it expired (then it is
    /// dropped) or was stored as another type.
    pub fn get<T: Clone + 'static>(&self, key: &str) -> Option<T> {
        let k = cache_key(key);
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let hit = map.get(&k)?;
        if fsx::now_ms() > hit.expires {
            map.shift_remove(&k);
            return None;
        }
        hit.data.downcast_ref::<T>().cloned()
    }

    pub fn set<T: Send + Sync + 'static>(&self, key: &str, data: T, ttl_ms: i64) {
        let k = cache_key(key);
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&k) && map.len() >= MAX_ENTRIES {
            map.shift_remove_index(0);
        }
        map.insert(k, Entry { data: Arc::new(data), expires: fsx::now_ms() + ttl_ms });
    }

    /// Drop the entries whose key starts with `prefix`; everything without one.
    pub fn clear(&self, prefix: Option<&str>) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match prefix.filter(|p| !p.is_empty()) {
            None => map.clear(),
            Some(p) => {
                let versioned = cache_key(p);
                map.retain(|k, _| !k.starts_with(&versioned));
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttl_types_prefixes_and_bound() {
        let c = Cache::default();
        c.set("list:trending", vec![1, 2], 60_000);
        assert_eq!(c.get::<Vec<i32>>("list:trending"), Some(vec![1, 2]));
        assert_eq!(c.get::<String>("list:trending"), None);
        c.set("detail:5", "x".to_string(), -1);
        assert_eq!(c.get::<String>("detail:5"), None);
        assert_eq!(c.len(), 1);

        c.set("detail:6", 6, 60_000);
        c.clear(Some("detail:"));
        assert_eq!(c.get::<i32>("detail:6"), None);
        assert!(c.get::<Vec<i32>>("list:trending").is_some());
        c.clear(None);
        assert!(c.is_empty());

        for i in 0..MAX_ENTRIES + 5 {
            c.set(&format!("search:{i}"), i, 60_000);
        }
        assert_eq!(c.len(), MAX_ENTRIES);
        assert_eq!(c.get::<usize>("search:0"), None);
        assert_eq!(c.get::<usize>(&format!("search:{}", MAX_ENTRIES + 4)), Some(MAX_ENTRIES + 4));
    }
}
