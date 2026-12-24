mod common;

use common::TestEnv;
use ocd::{default_steamapps_dir_for_home, load_config, serialize_config, Config, LibraryConfig};
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn library_steamapps_is_optional_and_explicit_path_wins() {
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).unwrap();
    fs::write(
        env.config_path(),
        "[library]\nsteamapps = \"/srv/games/steamapps\"\n",
    )
    .unwrap();
    let config = load_config(&env.config_path()).expect("valid library config");
    assert_eq!(
        config.library,
        LibraryConfig {
            steamapps: Some(PathBuf::from("/srv/games/steamapps"))
        }
    );
    assert_eq!(
        config.steamapps_path().expect("configured path"),
        PathBuf::from("/srv/games/steamapps")
    );
    let text = serialize_config(&config).expect("serialize");
    assert!(text.contains("[library]"), "{text}");
    assert!(
        text.contains("steamapps = \"/srv/games/steamapps\""),
        "{text}"
    );
}

#[test]
fn default_library_is_the_home_steam_library() {
    assert_eq!(
        default_steamapps_dir_for_home(Path::new("/home/alice")),
        PathBuf::from("/home/alice/.local/share/Steam/steamapps")
    );
    let config = Config::default();
    assert_eq!(
        config.steamapps_path_for_home(Path::new("/home/alice")),
        PathBuf::from("/home/alice/.local/share/Steam/steamapps")
    );
    let text = serialize_config(&config).expect("serialize empty config");
    assert!(!text.contains("[library]"), "empty library omitted: {text}");
}

#[test]
fn config_rejects_invalid_library_and_unknown_library_keys() {
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).unwrap();
    let before = "[library]\nsteamapps = \"relative/steamapps\"\n";
    fs::write(env.config_path(), before).unwrap();
    let err = load_config(&env.config_path()).expect_err("relative rejected");
    assert_eq!(
        err.to_string(),
        format!(
            "invalid config {}: library steamapps must be absolute: 'relative/steamapps'",
            env.config_path().display()
        )
    );
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), before);

    let before = "[library]\nsteamapps = \"\"\n";
    fs::write(env.config_path(), before).unwrap();
    let err = load_config(&env.config_path()).expect_err("empty rejected");
    assert!(
        err.to_string()
            .contains("library steamapps must not be empty"),
        "{err}"
    );

    let before = "[library]\nmystery = 1\n";
    fs::write(env.config_path(), before).unwrap();
    let err = load_config(&env.config_path()).expect_err("unknown rejected");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn discovery_is_enabled_by_default_and_can_be_disabled() {
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).unwrap();
    let default = Config::default();
    assert!(default.discovery.enabled);
    let text = serialize_config(&default).expect("serialize default");
    assert!(!text.contains("[discovery]"), "default omitted: {text}");

    fs::write(env.config_path(), "[discovery]\nenabled = false\n").unwrap();
    let config = load_config(&env.config_path()).expect("valid discovery config");
    assert!(!config.discovery.enabled);
    let text = serialize_config(&config).expect("serialize opt-out");
    assert!(text.contains("[discovery]"), "{text}");
    assert!(text.contains("enabled = false"), "{text}");

    let before = "[discovery]\nmystery = true\n";
    fs::write(env.config_path(), before).unwrap();
    let err = load_config(&env.config_path()).expect_err("unknown rejected");
    assert!(err.to_string().contains("unknown field"), "{err}");
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), before);
}

#[test]
fn prepare_can_be_disabled_globally_or_per_profile() {
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).unwrap();
    let home_a = env.profile_home("a");
    let home_b = env.profile_home("b");
    fs::write(
        env.config_path(),
        format!(
            "[prepare]\nenabled = false\n\n[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[[profiles]]\nid = \"b\"\nname = \"B\"\nhome = \"{}\"\nprepare = false\n",
            home_a.display(),
            home_b.display()
        ),
    )
    .unwrap();
    let config = load_config(&env.config_path()).expect("prepare config accepted");
    assert!(!config.prepare.enabled);
    assert_eq!(
        config
            .profiles
            .iter()
            .find(|p| p.id == "b")
            .unwrap()
            .prepare,
        Some(false)
    );
    assert_eq!(
        config
            .profiles
            .iter()
            .find(|p| p.id == "a")
            .unwrap()
            .prepare,
        None
    );
    fs::write(env.config_path(), "").unwrap();
    let default = load_config(&env.config_path()).expect("default config");
    assert!(default.prepare.enabled);
}
