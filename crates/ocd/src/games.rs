//! Shared, cached installed-games listing.
//!
//! At most one library scan runs at a time; all requests await the same
//! in-flight result asynchronously (never in the blocking pool) and a
//! disconnected waiter simply drops its watch receiver. The result is cached
//! and invalidated by cheap metadata stamps of the library directories and
//! `libraryfolders.vdf`, checked at most once per cache TTL.

use crate::orchestrator::Orchestrator;
use crate::test_overrides;
use axum::body::Bytes;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

type ScanOutcome = Arc<Result<Bytes, String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LibrarySignature {
    configured: PathBuf,
    stamps: BTreeMap<PathBuf, Option<FileStamp>>,
}

struct CacheEntry {
    path: PathBuf,
    signature: LibrarySignature,
    body: Bytes,
    created_at: Instant,
}

struct Inner {
    cached: Option<CacheEntry>,
    last_validated: Option<Instant>,
    inflight: Option<watch::Receiver<Option<ScanOutcome>>>,
}

pub struct GamesCache {
    inner: tokio::sync::Mutex<Inner>,
}

fn cache_max_age() -> Duration {
    test_overrides::var("OCD_GAMES_CACHE_MAX_AGE_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 10)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(30))
}

fn cache_ttl() -> Duration {
    test_overrides::var("OCD_GAMES_CACHE_TTL_MS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= 10)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(2))
}

fn stamp(path: &Path) -> Option<FileStamp> {
    let metadata = fs::metadata(path).ok()?;
    Some(FileStamp {
        dev: metadata.dev(),
        ino: metadata.ino(),
        len: metadata.len(),
        mtime: metadata.mtime(),
        mtime_nsec: metadata.mtime_nsec(),
        mode: metadata.mode(),
    })
}

fn library_directories(configured: &Path) -> Vec<PathBuf> {
    let nested = configured.join("steamapps");
    let (top, is_root) = if nested.is_dir() {
        (nested, true)
    } else {
        (configured.to_path_buf(), false)
    };
    let mut libs = vec![top.clone()];
    if is_root {
        let vdf = top.join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf) {
            if let Ok(doc) = oc_steam::parse_vdf(&text) {
                if let Some(folders) = doc.get_block("libraryfolders") {
                    for (_, value) in folders.entries() {
                        let oc_steam::Value::Block(block) = value else {
                            continue;
                        };
                        let Some(path) = block.get_str("path") else {
                            continue;
                        };
                        let root = PathBuf::from(path);
                        if root.is_absolute() {
                            libs.push(root.join("steamapps"));
                        }
                    }
                }
            }
        }
    }
    libs.sort();
    libs.dedup();
    libs
}

fn library_signature(configured: &Path) -> LibrarySignature {
    let mut stamps = BTreeMap::new();
    stamps.insert(configured.to_path_buf(), stamp(configured));
    for library in library_directories(configured) {
        stamps.insert(library.clone(), stamp(&library));
        let vdf = library.join("libraryfolders.vdf");
        stamps.insert(vdf.clone(), stamp(&vdf));
    }
    LibrarySignature {
        configured: configured.to_path_buf(),
        stamps,
    }
}

fn scan_games(path: &Path) -> Result<Bytes, String> {
    #[cfg(debug_assertions)]
    if let Some(delay) = test_overrides::var("OCD_TEST_LIBRARY_SCAN_DELAY_MS")
        .and_then(|value| value.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(delay));
    }
    let listing = oc_steam::scan(path).map_err(|err| err.to_string())?;
    let games: Vec<Value> = listing
        .games
        .into_iter()
        .map(|game| {
            json!({
                "source": "steam",
                "id": game.appid.to_string(),
                "name": game.name,
                "fully_installed": game.fully_installed,
            })
        })
        .collect();
    // Serialize the response once per scan and share the immutable bytes;
    // every cached request returns the body without cloning Values or
    // re-running serde_json.
    let body = serde_json::to_vec(&json!({"games": games})).map_err(|err| err.to_string())?;
    Ok(Bytes::from(body))
}

impl GamesCache {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: tokio::sync::Mutex::new(Inner {
                cached: None,
                last_validated: None,
                inflight: None,
            }),
        })
    }

    /// Return the cached games list or join/start the single in-flight scan.
    pub async fn get(self: &Arc<Self>, orchestrator: Arc<Orchestrator>) -> Result<Bytes, String> {
        let path = orchestrator
            .config_snapshot()
            .steamapps_path()
            .map_err(|err| err.to_string())?;
        let ttl = cache_ttl();
        let now = Instant::now();
        let waiter: watch::Receiver<Option<ScanOutcome>>;
        {
            let mut inner = self.inner.lock().await;
            if let Some(entry) = &inner.cached {
                if entry.path == path && now.duration_since(entry.created_at) < cache_max_age() {
                    if inner
                        .last_validated
                        .is_none_or(|validated| now.duration_since(validated) < ttl)
                    {
                        return Ok(entry.body.clone());
                    }
                    if library_signature(&path) == entry.signature {
                        let body = entry.body.clone();
                        inner.last_validated = Some(now);
                        return Ok(body);
                    }
                }
                inner.cached = None;
                inner.last_validated = None;
            }
            if let Some(existing) = &inner.inflight {
                waiter = existing.clone();
            } else {
                let signature = library_signature(&path);
                let (tx, rx) = watch::channel(None);
                inner.inflight = Some(rx.clone());
                waiter = rx;
                let cache = self.clone();
                let scan_path = path.clone();
                let cache_path = path.clone();
                tokio::spawn(async move {
                    let outcome = tokio::task::spawn_blocking(move || scan_games(&scan_path))
                        .await
                        .unwrap_or_else(|_| Err("games scan task failed".to_string()));
                    let outcome = Arc::new(outcome);
                    {
                        let mut inner = cache.inner.lock().await;
                        if let Ok(games) = &*outcome {
                            inner.cached = Some(CacheEntry {
                                path: cache_path,
                                signature,
                                body: games.clone(),
                                created_at: Instant::now(),
                            });
                            inner.last_validated = Some(Instant::now());
                        }
                        inner.inflight = None;
                    }
                    let _ = tx.send(Some(outcome));
                });
            }
        }
        let mut rx = waiter;
        loop {
            if let Some(outcome) = rx.borrow().clone() {
                return match &*outcome {
                    Ok(body) => Ok(body.clone()),
                    Err(message) => Err(message.clone()),
                };
            }
            if rx.changed().await.is_err() {
                return Err("games scan task failed".to_string());
            }
        }
    }
}
