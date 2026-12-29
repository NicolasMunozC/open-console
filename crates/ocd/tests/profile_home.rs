mod common;

use common::{stderr, stdout, TestEnv};
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn default_root(env: &TestEnv) -> PathBuf {
    env.xdg_data_home.join("open-console-profiles")
}

fn default_home(env: &TestEnv, id: &str) -> PathBuf {
    default_root(env).join(id)
}

fn arg(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

#[test]
fn profile_add_without_home_creates_a_private_default_folder() {
    let env = TestEnv::new();
    let out = env.ocd(&["profile", "add", "amigos", "--name", "Amigos"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "added profile 'amigos'\n");
    assert!(out.stderr.is_empty());

    let root = default_root(&env);
    let home = default_home(&env, "amigos");
    assert!(
        home.is_dir(),
        "default home {} was not created",
        home.display()
    );
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700,
        "profiles root must be private"
    );
    assert_eq!(
        fs::metadata(&home).unwrap().permissions().mode() & 0o777,
        0o700,
        "profile folder must be private"
    );
    assert_eq!(
        fs::metadata(env.config_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!("amigos\tAmigos\t{}\n", home.display())
    );
    assert!(out.stderr.is_empty());

    let config = fs::read_to_string(env.config_path()).unwrap();
    assert!(config.contains(&format!("home = \"{}\"", home.display())));
}

#[test]
fn profile_add_default_reuses_an_empty_owned_folder_and_refuses_non_empty_data() {
    let env = TestEnv::new();
    let other_home = env.profile_home("first");
    let out = env.ocd(&[
        "profile",
        "add",
        "first",
        "--name",
        "First",
        "--home",
        arg(&other_home),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let before = fs::read(env.config_path()).unwrap();

    let root = default_root(&env);
    let empty = root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let out = env.ocd(&["profile", "add", "empty", "--name", "Empty"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "added profile 'empty'\n");
    assert!(out.stderr.is_empty());
    assert!(empty.is_dir());
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);

    let nonempty = root.join("taken");
    fs::create_dir_all(&nonempty).unwrap();
    fs::write(nonempty.join("important.txt"), "keep me\n").unwrap();
    let before_refusal = fs::read(env.config_path()).unwrap();
    let out = env.ocd(&["profile", "add", "taken", "--name", "Taken"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("already exists and is not empty"), "{err}");
    assert!(err.contains("pass it explicitly as home"), "{err}");
    assert!(err.contains(&nonempty.display().to_string()), "{err}");
    assert_eq!(fs::read(env.config_path()).unwrap(), before_refusal);
    assert_eq!(
        fs::read_to_string(nonempty.join("important.txt")).unwrap(),
        "keep me\n"
    );

    let out = env.ocd(&[
        "profile",
        "add",
        "taken",
        "--name",
        "Taken",
        "--home",
        arg(&nonempty),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(nonempty.join("important.txt")).unwrap(),
        "keep me\n"
    );
    assert_ne!(fs::read(env.config_path()).unwrap(), before);
}

#[test]
fn profile_add_default_refuses_symlink_components_without_following_them() {
    let env = TestEnv::new();
    let root = default_root(&env);
    let external = env.temp.path().join("external");
    fs::create_dir_all(&external).unwrap();
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    symlink(&external, &root).unwrap();

    let out = env.ocd(&["profile", "add", "linked", "--name", "Linked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("symlink"), "{err}");
    assert!(!external.join("linked").exists());
    assert!(!env.config_path().exists());

    let env2 = TestEnv::new();
    let root2 = default_root(&env2);
    fs::create_dir_all(&root2).unwrap();
    let external2 = env2.temp.path().join("external2");
    fs::create_dir_all(&external2).unwrap();
    symlink(&external2, root2.join("linked")).unwrap();
    let out = env2.ocd(&["profile", "add", "linked", "--name", "Linked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(fs::read_dir(&external2).unwrap().count(), 0);
    assert!(!env2.config_path().exists());
}

#[test]
fn profile_add_default_validates_before_creating_the_folder() {
    let env = TestEnv::new();
    let home_a = env.profile_home("a");
    let out = env.ocd(&["profile", "add", "a", "--name", "A", "--home", arg(&home_a)]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let before = fs::read(env.config_path()).unwrap();

    for (args, expected) in [
        (
            vec!["profile", "add", "BAD ID", "--name", "Bad"],
            "invalid profile id",
        ),
        (
            vec!["profile", "add", "b", "--name", "   "],
            "name must not be empty",
        ),
        (
            vec!["profile", "add", "a", "--name", "Other"],
            "already exists",
        ),
    ] {
        let out = env.ocd(&args);
        assert_eq!(out.status.code(), Some(1), "args {args:?}");
        assert!(stdout(&out).is_empty(), "args {args:?}");
        let err = stderr(&out);
        assert!(err.contains(expected), "args {args:?}: {err}");
        assert_eq!(
            fs::read(env.config_path()).unwrap(),
            before,
            "args {args:?}"
        );
    }
    assert!(
        !default_root(&env).exists(),
        "invalid or duplicate profiles must not create the default folder tree"
    );
}

#[test]
fn profile_add_default_rejects_an_overlapping_library_before_creating_anything() {
    let env = TestEnv::new();
    fs::create_dir_all(env.config_dir()).unwrap();
    let root = default_root(&env);
    fs::write(
        env.config_path(),
        format!("[library]\nsteamapps = \"{}\"\n", root.display()),
    )
    .unwrap();
    let before = fs::read(env.config_path()).unwrap();
    let out = env.ocd(&["profile", "add", "a", "--name", "A"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("library"), "{err}");
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
    assert!(
        !root.exists(),
        "overlap must be rejected before creating the folder"
    );
}

#[test]
fn profile_add_default_removes_only_the_empty_folder_it_created_on_write_failure() {
    let env = TestEnv::new();
    let config_dir = env.config_dir();
    fs::create_dir_all(&config_dir).unwrap();
    let lock = config_dir.join(".config.lock");
    fs::write(&lock, "").unwrap();
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o500)).unwrap();

    let out = env.ocd(&["profile", "add", "a", "--name", "A"]);
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(out.status.code(), Some(1), "stdout: {}", stdout(&out));
    assert!(stdout(&out).is_empty());
    assert!(!stderr(&out).is_empty());
    let root = default_root(&env);
    let home = default_home(&env, "a");
    assert!(!home.exists(), "half state left behind: {}", home.display());
    assert!(
        !root.exists(),
        "empty profiles root created by this call must be cleaned up"
    );
    assert!(!env.config_path().exists());
    assert_eq!(
        fs::metadata(&config_dir).unwrap().uid(),
        env.home.metadata().unwrap().uid()
    );
}

#[test]
fn explicit_home_still_behaves_as_before() {
    let env = TestEnv::new();
    let home = env.profile_home("a");
    let out = env.ocd(&[
        "profile",
        "add",
        "a",
        "--name",
        "Profile A",
        "--home",
        arg(&home),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "added profile 'a'\n");
    assert!(out.stderr.is_empty());
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    assert!(!default_root(&env).exists());

    let missing = env.temp.path().join("missing");
    let out = env.ocd(&[
        "profile",
        "add",
        "b",
        "--name",
        "Profile B",
        "--home",
        arg(&missing),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: profile home does not exist: '{}'\n",
            missing.display()
        )
    );
}
