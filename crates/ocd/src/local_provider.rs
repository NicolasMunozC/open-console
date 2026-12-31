//! Local provider: hand-added games configured in `ocd` (T9) plus detected
//! non-Steam Steam shortcuts (T6). Artwork is user-provided through the
//! existing user-image path; there is no online source text or source images.

use crate::config::Config;
use crate::providers::{GameProvider, GameSummary, GameText, ImageKind};
use std::path::PathBuf;

/// Lists configured local games (with their effective state) plus detected
/// Steam non-Steam shortcuts not already configured.
fn is_prefix_installed(config: &Config, dir: &std::path::Path) -> bool {
    config.steamapps_path().ok().is_some_and(|library| {
        crate::local_game::prefix_installed_game_info_for(&library, dir)
            .ok()
            .flatten()
            .is_some()
    })
}

pub fn local_game_summaries(config: &Config) -> Vec<GameSummary> {
    let mut games: Vec<GameSummary> = config
        .games
        .iter()
        .map(|game| {
            let status = crate::local_game::local_game_status(config, game);
            GameSummary {
                source: "local".to_string(),
                id: game.id.clone(),
                name: game.name.clone(),
                fully_installed: true,
                state: status.state.to_string(),
                reason: status.reason,
                dir: Some(game.dir.clone()),
                exe: Some(game.exe.clone()),
                proton: crate::local_game::effective_proton_for_config(config, game),
                detected: false,
                launch_options: None,
                args: Some(game.args.clone()),
                no_conhost: Some(game.no_conhost),
                proton_default: Some(game.proton.is_none()),
                prefix_installed: Some(is_prefix_installed(config, &game.dir)),
            }
        })
        .collect();
    for game in &config.invalid_games {
        games.push(GameSummary {
            source: "local".to_string(),
            id: game.id.clone(),
            name: game.name.clone(),
            fully_installed: false,
            state: "unavailable".to_string(),
            reason: Some(game.reason.clone()),
            dir: None,
            exe: None,
            proton: None,
            detected: false,
            launch_options: None,
            args: None,
            no_conhost: None,
            proton_default: None,
            prefix_installed: None,
        });
    }
    games.extend(crate::game_detect::detected_local_games(config));
    games
}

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
        Ok(local_game_summaries(config))
    }

    fn library_key(&self, config: &Config) -> Option<String> {
        Some(format!(
            "local:{}:{}",
            serde_json::to_string(&config.games).unwrap_or_default(),
            serde_json::to_string(&config.invalid_games).unwrap_or_default()
        ))
    }

    fn watch_paths(&self, config: &Config) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = config.games.iter().map(|game| game.dir.clone()).collect();
        for game in &config.invalid_games {
            if let Some(dir) = game
                .raw
                .get("dir")
                .and_then(toml::Value::as_str)
                .filter(|raw| !raw.is_empty())
            {
                paths.push(PathBuf::from(dir));
            }
        }
        paths.extend(crate::game_detect::steam_watch_paths(config));
        paths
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
