//! Background game text details: disk cache under the data directory and
//! bounded, single-flight, backed-off HTTP fetching on behalf of providers.

use crate::config::Config;
use crate::daemon::DaemonState;
use crate::providers::{GameText, ProviderRegistry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_RESPONSE_BYTES: u64 = 256 * 1024;
const MAX_STORED_BYTES: usize = 64 * 1024;
const DESCRIPTION_MAX: usize = 2000;
const DEVELOPER_MAX: usize = 256;
const GENRE_MAX: usize = 64;
const GENRES_MAX: usize = 16;
const BACKOFF_CAP: Duration = Duration::from_secs(6 * 3600);
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn debug_duration(name: &str, default_ms: u64, minimum_ms: u64) -> Duration {
    crate::test_overrides::var(name)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms >= minimum_ms)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(default_ms))
}

fn max_age() -> Duration {
    debug_duration("OCD_DETAILS_MAX_AGE_MS", 7 * 24 * 3600 * 1000, 10)
}

fn backoff_initial() -> Duration {
    debug_duration("OCD_DETAILS_BACKOFF_MS", 30_000, 10)
}

fn fetch_timeout() -> Duration {
    debug_duration("OCD_DETAILS_TIMEOUT_MS", 5_000, 50)
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect::<String>()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredRecord {
    source: String,
    id: String,
    language: String,
    fetched_at: String,
    #[serde(default)]
    fetched_unix: u64,
    #[serde(default)]
    fetched_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    developer: Option<String>,
}

impl StoredRecord {
    fn from_text(source: &str, id: &str, language: &str, text: GameText) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let unix = now.as_secs();
        Self {
            source: source.to_string(),
            id: id.to_string(),
            language: language.to_string(),
            fetched_at: format_rfc3339(now.as_secs()),
            fetched_unix: unix,
            fetched_ms: now.as_millis() as u64,
            description: text
                .description
                .map(|value| truncate_chars(&value, DESCRIPTION_MAX)),
            genres: text
                .genres
                .into_iter()
                .take(GENRES_MAX)
                .map(|value| truncate_chars(&value, GENRE_MAX))
                .filter(|value| !value.is_empty())
                .collect(),
            developer: text
                .developer
                .map(|value| truncate_chars(&value, DEVELOPER_MAX)),
        }
    }

    fn text(&self) -> GameText {
        GameText {
            description: self.description.clone(),
            genres: self.genres.clone(),
            developer: self.developer.clone(),
        }
    }

    fn same_details(&self, other: &Self) -> bool {
        self.source == other.source
            && self.id == other.id
            && self.language == other.language
            && self.description == other.description
            && self.genres == other.genres
            && self.developer == other.developer
    }
}

fn format_rfc3339(unix: u64) -> String {
    let seconds = unix as i64;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

pub struct DetailsLookup {
    record: Option<StoredRecord>,
    needs_fetch: bool,
}

impl DetailsLookup {
    pub fn text(&self) -> Option<GameText> {
        self.record.as_ref().map(StoredRecord::text)
    }

    pub fn needs_fetch(&self) -> bool {
        self.needs_fetch
    }
}

struct RetryState {
    failures: u32,
    next_at: Instant,
}

#[derive(Default)]
struct FetchState {
    queued: BTreeSet<(String, String, String)>,
    retries: BTreeMap<(String, String, String), RetryState>,
}

pub struct DetailsService {
    registry: Arc<ProviderRegistry>,
    data_dir: PathBuf,
    semaphore: Arc<tokio::sync::Semaphore>,
    state: Mutex<FetchState>,
}

impl DetailsService {
    pub fn new(registry: Arc<ProviderRegistry>, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            registry,
            data_dir,
            semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
            state: Mutex::new(FetchState::default()),
        })
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, FetchState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn read_record_untracked(&self, source: &str, id: &str) -> Option<StoredRecord> {
        let file_name = format!("{id}.json");
        let root = crate::images::open_root_dir(&self.data_dir)?;
        let components: [&OsStr; 3] = [
            OsStr::new("details"),
            OsStr::new(source),
            OsStr::new(&file_name),
        ];
        let bytes = crate::images::read_beneath(&root, &components)?;
        if bytes.len() > MAX_STORED_BYTES {
            return None;
        }
        let mut record: StoredRecord = serde_json::from_slice(&bytes).ok()?;
        if record.source != source || record.id != id {
            return None;
        }
        record.language = truncate_chars(&record.language, 24);
        record.fetched_at = truncate_chars(&record.fetched_at, 64);
        record.description = record
            .description
            .map(|value| crate::text::plain_text(&value, DESCRIPTION_MAX))
            .filter(|value| !value.is_empty());
        record.developer = record
            .developer
            .map(|value| crate::text::plain_text(&value, DEVELOPER_MAX))
            .filter(|value| !value.is_empty());
        record.genres = record
            .genres
            .into_iter()
            .take(GENRES_MAX)
            .filter_map(|value| {
                let cleaned = crate::text::plain_text(&value, GENRE_MAX);
                (!cleaned.is_empty()).then_some(cleaned)
            })
            .collect();
        Some(record)
    }

    pub fn lookup(&self, source: &str, id: &str, language: &str) -> DetailsLookup {
        match self.read_record_untracked(source, id) {
            Some(record) if record.language == language => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                let fetched_ms = if record.fetched_ms != 0 {
                    record.fetched_ms
                } else {
                    record.fetched_unix.saturating_mul(1000)
                };
                let fresh = fetched_ms != 0
                    && now.saturating_sub(fetched_ms) < max_age().as_millis() as u64;
                DetailsLookup {
                    needs_fetch: !fresh,
                    record: Some(record),
                }
            }
            _ => DetailsLookup {
                needs_fetch: true,
                record: None,
            },
        }
    }

    pub fn request_fetch(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        source: &str,
        id: &str,
        language: &str,
    ) {
        let Some(provider) = self.registry.provider(source) else {
            return;
        };
        let key = (source.to_string(), id.to_string(), language.to_string());
        {
            let mut state = self.lock_state();
            if state.queued.contains(&key) {
                return;
            }
            let now = Instant::now();
            if let Some(retry) = state.retries.get(&key) {
                if now < retry.next_at {
                    return;
                }
            }
            if state.retries.len() > 2048 {
                state.retries.retain(|_, retry| retry.next_at > now);
            }
            state.queued.insert(key.clone());
        }
        let service = self.clone();
        let daemon = daemon.clone();
        let source = source.to_string();
        let id = id.to_string();
        let language = language.to_string();
        tokio::spawn(async move {
            let Ok(permit) = service.semaphore.clone().acquire_owned().await else {
                service.finish_failure(&key);
                return;
            };
            let current = daemon.orchestrator.config_snapshot();
            if !details_online(&current) || details_language(&current) != language {
                service.lock_state().queued.remove(&key);
                drop(permit);
                return;
            }
            let provider_task = provider.clone();
            let id_task = id.clone();
            let language_task = language.clone();
            let result = tokio::task::spawn_blocking(move || {
                fetch_once(provider_task.as_ref(), &id_task, &language_task)
            })
            .await;
            let outcome = match result {
                Ok(value) => value,
                Err(_) => Err("details fetch task failed".to_string()),
            };
            match outcome {
                Ok(Some(text)) => {
                    let record = StoredRecord::from_text(&source, &id, &language, text);
                    let previous = service.read_record_untracked(&source, &id);
                    let changed = previous
                        .as_ref()
                        .is_none_or(|previous| !previous.same_details(&record));
                    match service.store_record(&record) {
                        Ok(()) => {
                            service.finish_success(&key);
                            drop(permit);
                            if changed {
                                daemon.publish_game_details(&source, &id);
                            }
                            return;
                        }
                        Err(_) => service.finish_failure(&key),
                    }
                }
                Ok(None) | Err(_) => service.finish_failure(&key),
            }
            drop(permit);
        });
    }

    fn finish_success(&self, key: &(String, String, String)) {
        let mut state = self.lock_state();
        state.queued.remove(key);
        state.retries.remove(key);
    }

    fn finish_failure(&self, key: &(String, String, String)) {
        let mut state = self.lock_state();
        state.queued.remove(key);
        let failures = state
            .retries
            .get(key)
            .map(|retry| retry.failures.saturating_add(1))
            .unwrap_or(1);
        let initial = backoff_initial();
        let shift = failures.saturating_sub(1).min(16);
        let multiplier = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        let delay = initial
            .checked_mul(multiplier.min(u32::MAX as u64) as u32)
            .unwrap_or(BACKOFF_CAP)
            .min(BACKOFF_CAP);
        state.retries.insert(
            key.clone(),
            RetryState {
                failures,
                next_at: Instant::now() + delay,
            },
        );
    }

    fn ensure_private_dir(path: &Path) -> Result<(), String> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("'{}' is a symlink", path.display()))
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("'{}' is not a directory", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                builder.mode(0o700);
                builder
                    .create(path)
                    .map_err(|err| format!("cannot create '{}': {err}", path.display()))?;
            }
            Err(err) => return Err(format!("cannot inspect '{}': {err}", path.display())),
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|err| format!("cannot set mode on '{}': {err}", path.display()))?;
        Ok(())
    }

    fn store_record(&self, record: &StoredRecord) -> Result<(), String> {
        Self::ensure_private_dir(&self.data_dir)?;
        let details_dir = self.data_dir.join("details");
        Self::ensure_private_dir(&details_dir)?;
        let source_dir = details_dir.join(&record.source);
        Self::ensure_private_dir(&source_dir)?;
        let bytes = serde_json::to_vec(record).map_err(|err| err.to_string())?;
        if bytes.len() > MAX_STORED_BYTES {
            return Err("details record too large".to_string());
        }
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = source_dir.join(format!(".tmp-{}-{counter}", std::process::id()));
        let final_path = source_dir.join(format!("{}.json", record.id));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|err| format!("cannot create temp details: {err}"))?;
        let write_result = file.write_all(&bytes).and_then(|_| file.sync_all());
        if let Err(err) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot write details: {err}"));
        }
        if let Err(err) = fs::rename(&temp, &final_path) {
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot store details: {err}"));
        }
        Ok(())
    }
}

fn details_config(config: &Config) -> &crate::config::DetailsConfig {
    config.details_config()
}

pub fn details_online(config: &Config) -> bool {
    details_config(config).online
}

pub fn details_language(config: &Config) -> String {
    details_config(config).effective_language()
}

fn fetch_once(
    provider: &dyn crate::providers::GameProvider,
    id: &str,
    language: &str,
) -> Result<Option<GameText>, String> {
    let url = provider
        .details_url(id, language)
        .ok_or_else(|| "provider has no online details endpoint".to_string())?;
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(fetch_timeout()))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();
    let mut response = agent
        .get(&url)
        .header(
            "User-Agent",
            concat!("OpenConsole/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|err| err.to_string())?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("details endpoint returned HTTP {status}"));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(|err| err.to_string())?;
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        return Err("details response too large".to_string());
    }
    provider.parse_details(id, &bytes)
}
