//! Local provider: hand-added games configured in `ocd` (T9). Artwork is
//! user-provided through the existing user-image path; there is no online
//! source text or source images.

use crate::config::Config;
use crate::providers::{GameProvider, GameSummary, GameText, ImageKind};
use std::path::PathBuf;

pub struct LocalProvider;

impl LocalProvider {
    pub fn new() -> Self {
        Self
    }
}

impl GameProvider for LocalProvider {
    fn source(&self) -> &'static str {
        "local"
    }

    fn normalize_id(&self, raw: &str) -> Result<String, String> {
        crate::local_game::validate_game_id(raw)
            .map_err(|_| format!("invalid game id '{}'", crate::text::bounded_echo(raw, 32)))?;
        Ok(raw.to_string())
    }

    fn list(&self, config: &Config) -> Result<Vec<GameSummary>, String> {
        Ok(config
            .games
            .iter()
            .map(|game| GameSummary {
                source: "local".to_string(),
                id: game.id.clone(),
                name: game.name.clone(),
                fully_installed: true,
            })
            .collect())
    }

    fn library_key(&self, config: &Config) -> Option<String> {
        Some(format!(
            "local:{}",
            serde_json::to_string(&config.games).unwrap_or_default()
        ))
    }

    fn watch_paths(&self, config: &Config) -> Vec<PathBuf> {
        config.games.iter().map(|game| game.dir.clone()).collect()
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
