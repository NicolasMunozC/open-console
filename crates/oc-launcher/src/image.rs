//! Bounded image loader answering opaque image URLs with bytes and type.
//!
//! Fetches run under a small concurrency bound and a bounded LRU-ish cache;
//! cached answers are revalidated with `If-None-Match` (ETag). Failures with a
//! cached copy fall back to the cached bytes. A failing or slow image never
//! touches the flow state.

use crate::client::{ImageError, ImageFetch, SlotClient};
use crate::wire::parse_image_url;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

pub const DEFAULT_MAX_ENTRIES: usize = 48;
pub const DEFAULT_MAX_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_CONCURRENCY: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedImage {
    pub bytes: Arc<[u8]>,
    pub content_type: String,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, CacheEntry>,
    total_bytes: usize,
    tick: u64,
}

struct CacheEntry {
    bytes: Arc<[u8]>,
    content_type: String,
    etag: Option<String>,
    last_used: u64,
}

struct Inner {
    cache: Mutex<CacheState>,
    semaphore: Arc<Semaphore>,
    max_entries: usize,
    max_bytes: usize,
}

#[derive(Clone)]
pub struct ImageLoader {
    client: SlotClient,
    inner: Arc<Inner>,
}

impl ImageLoader {
    pub fn new(client: SlotClient) -> Self {
        Self::with_limits(client, DEFAULT_MAX_ENTRIES, DEFAULT_MAX_BYTES)
    }

    pub fn with_limits(client: SlotClient, max_entries: usize, max_bytes: usize) -> Self {
        Self {
            client,
            inner: Arc::new(Inner {
                cache: Mutex::new(CacheState::default()),
                semaphore: Arc::new(Semaphore::new(DEFAULT_CONCURRENCY)),
                max_entries,
                max_bytes,
            }),
        }
    }

    fn cache_get(&self, key: &str) -> Option<(Arc<[u8]>, String, Option<String>)> {
        let mut cache = self.inner.cache.lock().unwrap();
        cache.tick += 1;
        let tick = cache.tick;
        let entry = cache.entries.get_mut(key)?;
        entry.last_used = tick;
        Some((
            entry.bytes.clone(),
            entry.content_type.clone(),
            entry.etag.clone(),
        ))
    }

    fn cache_put(&self, key: String, bytes: Arc<[u8]>, content_type: String, etag: Option<String>) {
        let mut cache = self.inner.cache.lock().unwrap();
        if let Some(old) = cache.entries.remove(&key) {
            cache.total_bytes = cache.total_bytes.saturating_sub(old.bytes.len());
        }
        if self.inner.max_entries == 0 || bytes.len() > self.inner.max_bytes {
            return;
        }
        cache.tick += 1;
        let tick = cache.tick;
        cache.total_bytes += bytes.len();
        cache.entries.insert(
            key,
            CacheEntry {
                bytes,
                content_type,
                etag,
                last_used: tick,
            },
        );
        while cache.entries.len() > self.inner.max_entries
            || cache.total_bytes > self.inner.max_bytes
        {
            let Some(oldest_key) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = cache.entries.remove(&oldest_key) {
                cache.total_bytes = cache.total_bytes.saturating_sub(removed.bytes.len());
            }
        }
    }

    pub fn clear_cache(&self) {
        let mut cache = self.inner.cache.lock().unwrap();
        cache.entries.clear();
        cache.total_bytes = 0;
    }

    pub async fn load(&self, image_url: &str) -> Result<LoadedImage, ImageError> {
        let (source, id, kind) = parse_image_url(image_url).ok_or(ImageError::InvalidId)?;
        let key = image_url.to_string();
        let permit = self
            .inner
            .semaphore
            .acquire()
            .await
            .map_err(|_| ImageError::Transport)?;
        let cached = self.cache_get(&key);
        let result = self
            .client
            .fetch_image(
                &source,
                &id,
                kind,
                cached.as_ref().and_then(|c| c.2.as_deref()),
            )
            .await;
        match result {
            Ok(ImageFetch::NotModified) => {
                drop(permit);
                match cached {
                    Some((bytes, content_type, _)) => Ok(LoadedImage {
                        bytes,
                        content_type,
                    }),
                    None => Err(ImageError::Malformed),
                }
            }
            Ok(ImageFetch::Ok {
                bytes,
                content_type,
                etag,
            }) => {
                let bytes: Arc<[u8]> = Arc::from(bytes.into_boxed_slice());
                self.cache_put(key, bytes.clone(), content_type.clone(), etag);
                drop(permit);
                Ok(LoadedImage {
                    bytes,
                    content_type,
                })
            }
            Err(err) => {
                drop(permit);
                if let Some((bytes, content_type, _)) = cached {
                    Ok(LoadedImage {
                        bytes,
                        content_type,
                    })
                } else {
                    Err(err)
                }
            }
        }
    }

    pub async fn prefetch(&self, image_url: &str) {
        let _ = self.load(image_url).await;
    }
}
