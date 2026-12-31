//! Source-neutral game provider interface.
//!
//! Every game is identified by `source` + `id`; providers supply their own
//! validation, listing, images and optional online text. The API and storage
//! types here never name a specific source.

use crate::config::Config;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSummary {
    pub source: String,
    pub id: String,
    pub name: String,
    pub fully_installed: bool,
    /// Explicit availability state: `"ready"`, `"pending"` or `"unavailable"`.
    pub state: String,
    /// Why the game is pending or unavailable; `None` when ready.
    pub reason: Option<String>,
    /// Local games only: configured folder, executable and Proton tool.
    pub dir: Option<PathBuf>,
    pub exe: Option<String>,
    pub proton: Option<String>,
    /// True for a detected but not-yet-confirmed local game.
    pub detected: bool,
    /// Detected Steam shortcut launch options, complete and exact.
    pub launch_options: Option<String>,
    /// Parsed plain arguments for a detected shortcut, when importable.
    pub args: Option<Vec<String>>,
    /// Configured local games only: per-game conhost workaround flag.
    pub no_conhost: Option<bool>,
    /// Local games only: true when the entry uses the PC default Proton
    /// (configured game with no stored proton, or detected shortcut with no
    /// own Proton that resolves to an installed tool).
    pub proton_default: Option<bool>,
    /// Local games only: true when the game folder lives inside a Steam
    /// prefix and each profile prepares its own prefix on first launch.
    pub prefix_installed: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameText {
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub developer: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Cover,
    Wide,
    Logo,
}

impl ImageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cover => "cover",
            Self::Wide => "wide",
            Self::Logo => "logo",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "cover" => Some(Self::Cover),
            "wide" => Some(Self::Wide),
            "logo" => Some(Self::Logo),
            _ => None,
        }
    }
}

pub trait GameProvider: Send + Sync {
    fn source(&self) -> &'static str;
    /// Validate and canonicalize a game id without touching the filesystem.
    fn normalize_id(&self, raw: &str) -> Result<String, String>;
    fn list(&self, config: &Config) -> Result<Vec<GameSummary>, String>;
    /// Cheap configured-library identity for cache matching.
    fn library_key(&self, config: &Config) -> Option<String>;
    /// Paths whose metadata stamps invalidate the cached listing.
    fn watch_paths(&self, config: &Config) -> Vec<PathBuf>;
    fn image(&self, config: &Config, id: &str, kind: ImageKind) -> Option<Vec<u8>>;
    /// Endpoint for optional online text; `None` when this provider has none.
    fn details_url(&self, id: &str, language: &str) -> Option<String>;
    /// Parse a fetched text response; `Ok(None)` means "no data yet".
    fn parse_details(&self, id: &str, body: &[u8]) -> Result<Option<GameText>, String>;
}

pub struct ProviderRegistry {
    providers: BTreeMap<String, Arc<dyn GameProvider>>,
}

impl ProviderRegistry {
    pub fn new(providers: Vec<Arc<dyn GameProvider>>) -> Arc<Self> {
        let mut map: BTreeMap<String, Arc<dyn GameProvider>> = BTreeMap::new();
        for provider in providers {
            map.insert(provider.source().to_string(), provider);
        }
        Arc::new(Self { providers: map })
    }

    pub fn provider(&self, source: &str) -> Option<Arc<dyn GameProvider>> {
        self.providers.get(source).cloned()
    }

    pub fn list_all(&self, config: &Config) -> Result<Vec<GameSummary>, String> {
        let mut games = Vec::new();
        let mut first_error = None;
        let mut succeeded = 0usize;
        for provider in self.providers.values() {
            match provider.list(config) {
                Ok(mut listed) => {
                    succeeded += 1;
                    games.append(&mut listed);
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        if succeeded == 0 {
            if let Some(err) = first_error {
                return Err(err);
            }
        }
        Ok(games)
    }

    pub fn config_key(&self, config: &Config) -> Vec<String> {
        self.providers
            .values()
            .filter_map(|provider| provider.library_key(config))
            .collect()
    }

    pub fn watch_paths(&self, config: &Config) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self
            .providers
            .values()
            .flat_map(|provider| provider.watch_paths(config))
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }
}

/// Built-in providers: Steam and hand-added local games.
pub fn default_registry() -> Arc<ProviderRegistry> {
    ProviderRegistry::new(vec![
        Arc::new(crate::steam_provider::SteamProvider::new()),
        Arc::new(crate::local_provider::LocalProvider::new()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProvider {
        source: &'static str,
        games: Result<Vec<GameSummary>, String>,
    }

    impl GameProvider for FakeProvider {
        fn source(&self) -> &'static str {
            self.source
        }
        fn normalize_id(&self, raw: &str) -> Result<String, String> {
            Ok(raw.to_string())
        }
        fn list(&self, _config: &Config) -> Result<Vec<GameSummary>, String> {
            self.games.clone()
        }
        fn library_key(&self, _config: &Config) -> Option<String> {
            None
        }
        fn watch_paths(&self, _config: &Config) -> Vec<PathBuf> {
            Vec::new()
        }
        fn image(&self, _config: &Config, _id: &str, _kind: ImageKind) -> Option<Vec<u8>> {
            None
        }
        fn details_url(&self, _id: &str, _language: &str) -> Option<String> {
            None
        }
        fn parse_details(&self, _id: &str, _body: &[u8]) -> Result<Option<GameText>, String> {
            Ok(None)
        }
    }

    fn game(source: &str, id: &str) -> GameSummary {
        GameSummary {
            source: source.to_string(),
            id: id.to_string(),
            name: format!("Game {source}:{id}"),
            fully_installed: true,
            state: "ready".to_string(),
            reason: None,
            dir: None,
            exe: None,
            proton: None,
            detected: false,
            launch_options: None,
            args: None,
            no_conhost: None,
            proton_default: None,
            prefix_installed: None,
        }
    }

    #[test]
    fn list_all_fails_with_a_single_provider_error() {
        let failing = Arc::new(FakeProvider {
            source: "one",
            games: Err("boom".to_string()),
        });
        let registry = ProviderRegistry::new(vec![failing]);
        assert_eq!(
            registry.list_all(&Config::default()).unwrap_err(),
            "boom".to_string()
        );
    }

    #[test]
    fn list_all_keeps_working_providers_when_another_fails() {
        let failing = Arc::new(FakeProvider {
            source: "bad",
            games: Err("boom".to_string()),
        });
        let working = Arc::new(FakeProvider {
            source: "good",
            games: Ok(vec![game("good", "1")]),
        });
        let registry = ProviderRegistry::new(vec![failing, working]);
        assert_eq!(
            registry
                .list_all(&Config::default())
                .expect("partial listing"),
            vec![game("good", "1")]
        );
    }

    #[test]
    fn list_all_errors_only_when_every_provider_fails() {
        let first = Arc::new(FakeProvider {
            source: "a",
            games: Err("first".to_string()),
        });
        let second = Arc::new(FakeProvider {
            source: "b",
            games: Err("second".to_string()),
        });
        let registry = ProviderRegistry::new(vec![first, second]);
        assert!(registry.list_all(&Config::default()).is_err());
    }
}
