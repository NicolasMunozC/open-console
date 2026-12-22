mod common;

use common::{stderr, stdout, TestEnv};
use std::fs;
use std::path::Path;

fn arg(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn write_config(env: &TestEnv, text: &str) {
    fs::create_dir_all(env.config_dir()).expect("config dir");
    fs::write(env.config_path(), text).expect("write config");
}

#[test]
fn profile_add_rejects_overlap_with_library_data_and_user_home() {
    let env = TestEnv::new();
    let lib = env.temp.path().join("library/steamapps");
    fs::create_dir_all(&lib).unwrap();
    let lib_parent = env.temp.path().join("library");
    let lib_child = lib.join("inner");
    fs::create_dir_all(&lib_child).unwrap();
    let data = env.home.join(".local/share/open-console");
    let data_parent = env.home.join(".local/share");
    let data_child = data.join("profiles/x");
    fs::create_dir_all(&data_child).unwrap();
    let config_dir = env.config_dir();
    let config_child = config_dir.join("inside");
    fs::create_dir_all(&config_child).unwrap();
    let link_parent = env.temp.path().join("link-library");
    std::os::unix::fs::symlink(&lib_parent, &link_parent).unwrap();

    let base = format!("[library]\nsteamapps = \"{}\"\n", lib.display());
    write_config(&env, &base);
    let before = fs::read(env.config_path()).unwrap();

    let cases: Vec<(&str, &Path, &str)> = vec![
        ("equal-library", &lib, "library"),
        ("home-ancestor-library", &lib_parent, "library"),
        ("home-inside-library", &lib_child, "library"),
        ("symlink-ancestor-library", &link_parent, "library"),
        ("equal-data", &data, "data"),
        ("home-ancestor-data", &data_parent, "data"),
        ("home-inside-data", &data_child, "data"),
        ("equal-config", &config_dir, "config"),
        ("home-inside-config", &config_child, "config"),
        ("home-contains-config", &env.xdg_config_home, "config"),
        ("equal-user-home", &env.home, "HOME"),
        ("above-user-home", env.temp.path(), "HOME"),
    ];
    for (id, home, expected) in cases {
        let out = env.ocd(&["profile", "add", id, "--name", "Test", "--home", arg(home)]);
        assert_eq!(out.status.code(), Some(1), "case {id}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "case {id}");
        let err = stderr(&out);
        assert!(err.contains(expected), "case {id}: {err}");
        assert_eq!(fs::read(env.config_path()).unwrap(), before, "case {id}");
    }
}

#[test]
fn config_load_rejects_overlap_with_library_data_and_user_home() {
    let env = TestEnv::new();
    let lib = env.temp.path().join("library/steamapps");
    fs::create_dir_all(&lib).unwrap();
    let lib_parent = env.temp.path().join("library");
    let lib_child = lib.join("inner");
    fs::create_dir_all(&lib_child).unwrap();
    let data = env.home.join(".local/share/open-console");
    let data_parent = env.home.join(".local/share");
    let data_child = data.join("profiles/x");
    fs::create_dir_all(&data_child).unwrap();
    let config_dir = env.config_dir();
    let config_child = config_dir.join("inside");
    fs::create_dir_all(&config_child).unwrap();
    let link_parent = env.temp.path().join("link-library");
    std::os::unix::fs::symlink(&lib_parent, &link_parent).unwrap();

    let lib_toml = format!("[library]\nsteamapps = \"{}\"\n", lib.display());
    let profile_config = |home: &Path| {
        format!(
            "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n{}",
            home.display(),
            lib_toml
        )
    };
    let cases: Vec<(&str, String, &str)> = vec![
        ("equal-library", profile_config(&lib), "library"),
        ("home-ancestor-library", profile_config(&lib_parent), "library"),
        ("home-inside-library", profile_config(&lib_child), "library"),
        (
            "symlink-ancestor-library",
            profile_config(&link_parent),
            "library",
        ),
        ("equal-data", profile_config(&data), "data"),
        ("home-ancestor-data", profile_config(&data_parent), "data"),
        ("home-inside-data", profile_config(&data_child), "data"),
        ("equal-config", profile_config(&config_dir), "config"),
        ("home-inside-config", profile_config(&config_child), "config"),
        ("home-contains-config", profile_config(&env.xdg_config_home), "config"),
        (
            "library-contains-config",
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[library]\nsteamapps = \"{}\"\n",
                env.profile_home("ok3").display(),
                env.xdg_config_home.display()
            ),
            "config",
        ),
        (
            "library-inside-config",
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[library]\nsteamapps = \"{}\"\n",
                env.profile_home("ok4").display(),
                config_child.display()
            ),
            "config",
        ),
        ("equal-user-home", profile_config(&env.home), "HOME"),
        ("above-user-home", profile_config(env.temp.path()), "HOME"),
        (
            "library-ancestor-data",
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[library]\nsteamapps = \"{}\"\n",
                env.profile_home("ok").display(),
                data_parent.display()
            ),
            "data",
        ),
        (
            "library-inside-data",
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[library]\nsteamapps = \"{}\"\n",
                env.profile_home("ok2").display(),
                data_child.display()
            ),
            "data",
        ),
        (
            "default-library-ancestor",
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n",
                env.home.join(".local/share/Steam").display()
            ),
            "library",
        ),
    ];
    for (name, config, expected) in cases {
        write_config(&env, &config);
        let out = env.ocd(&["profile", "list"]);
        assert_eq!(out.status.code(), Some(1), "case {name}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "case {name}");
        let err = stderr(&out);
        assert!(
            err.starts_with(&format!(
                "ocd: invalid config {}: ",
                env.config_path().display()
            )),
            "case {name}: {err}"
        );
        assert!(err.contains(expected), "case {name}: {err}");
        assert_eq!(fs::read_to_string(env.config_path()).unwrap(), config);
    }
}

#[test]
fn profile_id_rule_boundaries() {
    let env = TestEnv::new();
    let valid = [
        "a".to_string(),
        "0".to_string(),
        "a_b".to_string(),
        "a-b".to_string(),
        "a_0-z9".to_string(),
        format!("a{}", "b_".repeat(15) + "c"), // exactly 32 chars
    ];
    for id in &valid {
        let home = env.temp.path().join(format!("valid-{id}"));
        fs::create_dir_all(&home).unwrap();
        let out = env.ocd(&[
            "profile",
            "add",
            id,
            "--name",
            "Valid",
            "--home",
            arg(&home),
        ]);
        assert_eq!(out.status.code(), Some(0), "id {id:?}: {}", stderr(&out));
    }
    assert_eq!(valid[5].len(), 32);

    let before = fs::read(env.config_path()).unwrap();
    let invalid = [
        "".to_string(),
        "_a".to_string(),
        "-a".to_string(),
        "A".to_string(),
        "a B".to_string(),
        "a.b".to_string(),
        "a/B".to_string(),
        format!("a{}", "b".repeat(32)), // 33 chars
    ];
    for id in &invalid {
        let home = env.temp.path().join("invalid-home");
        fs::create_dir_all(&home).unwrap();
        let out = env.ocd(&[
            "profile",
            "add",
            id,
            "--name",
            "Invalid",
            "--home",
            arg(&home),
        ]);
        assert_eq!(out.status.code(), Some(1), "id {id:?}");
        assert!(stdout(&out).is_empty(), "id {id:?}");
        let err = stderr(&out);
        assert!(err.contains("invalid profile id"), "id {id:?}: {err}");
        assert_eq!(fs::read(env.config_path()).unwrap(), before, "id {id:?}");
    }
    assert_eq!(invalid[7].len(), 33);
}
