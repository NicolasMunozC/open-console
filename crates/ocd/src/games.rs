//! Shared, cached installed-games listing.
//!
//! At most one library scan runs at a time; all requests await the same
//! in-flight result asynchronously (never in the blocking pool) and a
//! disconnected waiter simply drops its watch receiver. The result is cached
//! and invalidated by cheap metadata stamps of the providers' watched paths,
//! checked at most once per cache TTL.

use crate::config::Config;
use crate::orchestrator::Orchestrator;
use crate::providers::{GameSummary, ProviderRegistry};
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

#[derive(Debug, Clone)]
struct ScanOutput {
    body: Bytes,
    slot_body: Bytes,
    games: Arc<Vec<GameSummary>>,
}

#[derive(Debug, Clone)]
pub struct CachedListing {
    pub body: Bytes,
    pub slot_body: Bytes,
    pub games: Arc<Vec<GameSummary>>,
}

type ScanOutcome = Arc<Result<ScanOutput, String>>;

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
    stamps: BTreeMap<PathBuf, Option<FileStamp>>,
}

struct CacheEntry {
    config_key: Vec<String>,
    signature: LibrarySignature,
    output: ScanOutput,
    created_at: Instant,
}

struct Inner {
    cached: Option<CacheEntry>,
    last_validated: Option<Instant>,
    inflight: Option<watch::Receiver<Option<ScanOutcome>>>,
}

pub struct GamesCache {
    registry: Arc<ProviderRegistry>,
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

fn library_signature(registry: &ProviderRegistry, config: &Config) -> LibrarySignature {
    let mut stamps = BTreeMap::new();
    for path in registry.watch_paths(config) {
        let value = stamp(&path);
        stamps.insert(path, value);
    }
    LibrarySignature { stamps }
}

fn scan_games(registry: &ProviderRegistry, config: &Config) -> Result<ScanOutput, String> {
    #[cfg(debug_assertions)]
    if let Some(delay) = test_overrides::var("OCD_TEST_LIBRARY_SCAN_DELAY_MS")
        .and_then(|value| value.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(delay));
    }
    let games = registry.list_all(config)?;
    let games_json: Vec<Value> = games
        .iter()
        .map(|game| {
            let mut object = serde_json::Map::new();
            object.insert("source".into(), json!(game.source));
            object.insert("id".into(), json!(game.id));
            object.insert("name".into(), json!(game.name));
            object.insert("fully_installed".into(), json!(game.fully_installed));
            object.insert("state".into(), json!(game.state));
            object.insert("reason".into(), json!(game.reason));
            if let Some(dir) = &game.dir {
                object.insert("dir".into(), json!(dir.display().to_string()));
            }
            if let Some(exe) = &game.exe {
                object.insert("exe".into(), json!(exe));
            }
            if let Some(proton) = &game.proton {
                object.insert("proton".into(), json!(proton));
            }
            if game.detected {
                object.insert("detected".into(), json!(true));
            }
            if let Some(launch_options) = &game.launch_options {
                object.insert("launch_options".into(), json!(launch_options));
            }
            if let Some(args) = &game.args {
                object.insert("args".into(), json!(args));
            }
            if let Some(no_conhost) = game.no_conhost {
                object.insert("no_conhost".into(), json!(no_conhost));
            }
            if game.prefix_installed == Some(true) {
                object.insert("prefix_installed".into(), json!(true));
            }
            if let Some(proton_default) = game.proton_default {
                object.insert("proton_default".into(), json!(proton_default));
            }
            Value::Object(object)
        })
        .collect();
    // Serialize the response once per scan and share the immutable bytes;
    // every cached request returns the body without cloning Values or
    // re-running serde_json.
    let body = serde_json::to_vec(&json!({"games": games_json})).map_err(|err| err.to_string())?;
    let ready_json: Vec<Value> = games
        .iter()
        .filter(|game| game.state == "ready")
        .map(|game| {
            json!({
                "source": game.source,
                "id": game.id,
                "name": game.name,
                "fully_installed": game.fully_installed,
                "state": game.state,
            })
        })
        .collect();
    let slot_body =
        serde_json::to_vec(&json!({"games": ready_json})).map_err(|err| err.to_string())?;
    Ok(ScanOutput {
        body: Bytes::from(body),
        slot_body: Bytes::from(slot_body),
        games: Arc::new(games),
    })
}

impl GamesCache {
    pub fn new(registry: Arc<ProviderRegistry>) -> Arc<Self> {
        Arc::new(Self {
            registry,
            inner: tokio::sync::Mutex::new(Inner {
                cached: None,
                last_validated: None,
                inflight: None,
            }),
        })
    }

    /// Return the cached games list or join/start the single in-flight scan.
    pub async fn get_listing(
        self: &Arc<Self>,
        orchestrator: Arc<Orchestrator>,
    ) -> Result<CachedListing, String> {
        let config = orchestrator.config_snapshot();
        let config_key = self.registry.config_key(&config);
        let ttl = cache_ttl();
        let now = Instant::now();
        let waiter: watch::Receiver<Option<ScanOutcome>>;
        {
            let mut inner = self.inner.lock().await;
            if let Some(entry) = &inner.cached {
                if entry.config_key == config_key
                    && now.duration_since(entry.created_at) < cache_max_age()
                {
                    if inner
                        .last_validated
                        .is_none_or(|validated| now.duration_since(validated) < ttl)
                    {
                        return Ok(CachedListing {
                            body: entry.output.body.clone(),
                            slot_body: entry.output.slot_body.clone(),
                            games: entry.output.games.clone(),
                        });
                    }
                    let signature = library_signature(&self.registry, &config);
                    if signature == entry.signature {
                        let listing = CachedListing {
                            body: entry.output.body.clone(),
                            slot_body: entry.output.slot_body.clone(),
                            games: entry.output.games.clone(),
                        };
                        inner.last_validated = Some(now);
                        return Ok(listing);
                    }
                }
                inner.cached = None;
                inner.last_validated = None;
            }
            if let Some(existing) = &inner.inflight {
                waiter = existing.clone();
            } else {
                let signature = library_signature(&self.registry, &config);
                let (tx, rx) = watch::channel(None);
                inner.inflight = Some(rx.clone());
                waiter = rx;
                let cache = self.clone();
                let registry = self.registry.clone();
                let scan_config = config.clone();
                let cache_config = config.clone();
                tokio::spawn(async move {
                    let outcome =
                        tokio::task::spawn_blocking(move || scan_games(&registry, &scan_config))
                            .await
                            .unwrap_or_else(|_| Err("games scan task failed".to_string()));
                    let outcome = Arc::new(outcome);
                    {
                        let mut inner = cache.inner.lock().await;
                        if let Ok(output) = &*outcome {
                            inner.cached = Some(CacheEntry {
                                config_key: cache.registry.config_key(&cache_config),
                                signature,
                                output: output.clone(),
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
                    Ok(output) => Ok(CachedListing {
                        body: output.body.clone(),
                        slot_body: output.slot_body.clone(),
                        games: output.games.clone(),
                    }),
                    Err(message) => Err(message.clone()),
                };
            }
            if rx.changed().await.is_err() {
                return Err("games scan task failed".to_string());
            }
        }
    }

    pub async fn get(self: &Arc<Self>, orchestrator: Arc<Orchestrator>) -> Result<Bytes, String> {
        Ok(self.get_listing(orchestrator).await?.body)
    }

    /// Drop the cached listing and wait out any in-flight scan, then scan
    /// again on request (used by the explicit rescan command/route).
    pub async fn rescan(
        self: &Arc<Self>,
        orchestrator: Arc<Orchestrator>,
    ) -> Result<CachedListing, String> {
        loop {
            let inflight = {
                let mut inner = self.inner.lock().await;
                if let Some(receiver) = inner.inflight.clone() {
                    Some(receiver)
                } else {
                    inner.cached = None;
                    inner.last_validated = None;
                    None
                }
            };
            let Some(mut receiver) = inflight else {
                break;
            };
            loop {
                if receiver.borrow().is_some() {
                    break;
                }
                if receiver.changed().await.is_err() {
                    break;
                }
            }
        }
        self.get_listing(orchestrator).await
    }
}
