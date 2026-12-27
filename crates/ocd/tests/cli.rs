mod common;

use common::{stderr, stdout, TestEnv};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn ocd(args: &[&str]) -> std::process::Output {
    TestEnv::new().ocd(args)
}

fn arg(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn write_config(env: &TestEnv, text: &str) {
    fs::create_dir_all(env.config_dir()).expect("create config dir");
    fs::write(env.config_path(), text).expect("write config");
}

#[test]
fn version_prints_name_and_version() {
    let out = ocd(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("ocd {}\n", env!("CARGO_PKG_VERSION")));
    assert!(out.stderr.is_empty());
}

#[test]
fn unknown_command_fails_with_usage() {
    let out = ocd(&["bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.starts_with("ocd: unknown command 'bogus'\n"), "{err}");
    assert!(err.contains("usage: ocd"), "{err}");
}

#[test]
fn help_prints_usage_without_error() {
    for args in [&["help"][..], &["--help"][..], &["-h"][..], &[][..]] {
        let out = ocd(args);
        assert_eq!(out.status.code(), Some(0), "args: {args:?}");
        let text = stdout(&out);
        assert!(text.starts_with("usage: ocd <command>\n"), "{text}");
        assert!(text.contains("profile add <id>"), "{text}");
        assert!(text.contains("console remove <n>"), "{text}");
        assert!(
            text.contains("console firewall <n> open|close|status"),
            "{text}"
        );
        assert!(text.contains("--no-firewall"), "{text}");
        assert!(out.stderr.is_empty());
    }
}

#[test]
fn profile_add_registers_in_place() {
    let env = TestEnv::new();
    let home_a = env.profile_home("a");
    let home_b = env.profile_home("b");

    let out = env.ocd(&[
        "profile",
        "add",
        "a",
        "--name",
        "Cuenta A",
        "--home",
        arg(&home_a),
    ]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "added profile 'a'\n");
    assert!(out.stderr.is_empty());

    assert_eq!(
        fs::metadata(env.config_dir()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(env.config_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(fs::read_dir(&home_a).unwrap().count(), 0);

    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("a\tCuenta A\t{}\n", home_a.display()));
    assert!(out.stderr.is_empty());

    let out = env.ocd(&[
        "profile",
        "add",
        "b",
        "--name",
        "Cuenta B",
        "--home",
        arg(&home_b),
    ]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "added profile 'b'\n");
    assert!(out.stderr.is_empty());
    assert_eq!(fs::read_dir(&home_b).unwrap().count(), 0);

    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        format!(
            "a\tCuenta A\t{}\nb\tCuenta B\t{}\n",
            home_a.display(),
            home_b.display()
        )
    );
}

#[test]
fn profile_add_rejects_bad_input_and_keeps_config_byte_identical() {
    let env = TestEnv::new();
    let home_a = env.profile_home("a");
    let home_b = env.profile_home("b");
    let out = env.ocd(&[
        "profile",
        "add",
        "a",
        "--name",
        "Profile A",
        "--home",
        arg(&home_a),
    ]);
    assert_eq!(out.status.code(), Some(0));
    let before = fs::read(env.config_path()).unwrap();

    let out = env.ocd(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        "relative/dir",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: profile home must be an absolute path: 'relative/dir'\n"
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);

    let missing = env.temp.path().join("does-not-exist");
    let out = env.ocd(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        arg(&missing),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: profile home does not exist: '{}'\n",
            missing.display()
        )
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);

    let out = env.ocd(&[
        "profile",
        "add",
        "a",
        "--name",
        "Other",
        "--home",
        arg(&home_b),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(stderr(&out), "ocd: profile 'a' already exists\n");
    assert_eq!(fs::read(env.config_path()).unwrap(), before);

    let link = env.temp.path().join("a-link");
    std::os::unix::fs::symlink(&home_a, &link).unwrap();
    let out = env.ocd(&[
        "profile",
        "add",
        "b",
        "--name",
        "Profile B",
        "--home",
        arg(&link),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: profile home '{}' is already used by profile 'a'\n",
            link.display()
        )
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);

    let out = env.ocd(&[
        "profile",
        "add",
        "Bad",
        "--name",
        "Bad",
        "--home",
        arg(&home_b),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: invalid profile id 'Bad': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit\n"
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);

    let out = env.ocd(&["profile", "add", "b", "--name", "", "--home", arg(&home_b)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(stderr(&out), "ocd: profile 'b' name must not be empty\n");
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
}

#[test]
fn read_only_commands_do_not_create_config() {
    let env = TestEnv::new();
    for args in [&["profile", "list"][..], &["console", "list"][..]] {
        let out = env.ocd(args);
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
        assert!(!env.config_path().exists());
        assert!(!env.config_dir().exists());
    }
}

#[test]
fn config_falls_back_to_home_when_xdg_is_unset() {
    let env = TestEnv::new();
    let home = env.profile_home("a");
    let out = env.ocd_without_xdg(&[
        "profile",
        "add",
        "a",
        "--name",
        "Profile A",
        "--home",
        arg(&home),
    ]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "added profile 'a'\n");
    assert!(out.stderr.is_empty());

    let expected = env
        .home
        .join(".config")
        .join("open-console")
        .join("config.toml");
    assert!(expected.is_file());
    assert_eq!(
        fs::metadata(expected.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&expected).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn profile_list_rejects_invalid_config_without_modifying_it() {
    let env = TestEnv::new();
    let config = "\
[[profiles]]
id = \"a\"
name = \"A\"
home = \"/home/example/a\"

[[profiles]]
id = \"a\"
name = \"A2\"
home = \"/home/example/b\"
";
    write_config(&env, config);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: duplicate profile id 'a'\n",
            env.config_path().display()
        )
    );
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), config);
}

#[test]
fn config_validation_covers_unknown_fields_profiles_and_consoles() {
    let env = TestEnv::new();
    let unknown = "\
mystery = 1
";
    write_config(&env, unknown);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.starts_with(&format!(
            "ocd: invalid config {}: ",
            env.config_path().display()
        )),
        "{err}"
    );
    assert!(err.contains("unknown field"), "{err}");
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), unknown);

    let owner_field = "\
owner = \"a\"

[[profiles]]
id = \"a\"
name = \"A\"
home = \"/home/example/a\"
";
    write_config(&env, owner_field);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.starts_with(&format!(
            "ocd: invalid config {}: ",
            env.config_path().display()
        )),
        "{err}"
    );
    assert!(err.contains("unknown field"), "{err}");
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), owner_field);

    let profiles_without_owner = "\
[[profiles]]
id = \"a\"
name = \"A\"
home = \"/home/example/a\"
";
    write_config(&env, profiles_without_owner);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "a\tA\t/home/example/a\n");
    assert!(out.stderr.is_empty());

    let relative_home = "\
[[profiles]]
id = \"a\"
name = \"A\"
home = \"relative/home\"
";
    write_config(&env, relative_home);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: profile 'a' home must be absolute: 'relative/home'\n",
            env.config_path().display()
        )
    );

    let duplicate_index = "\
[[consoles]]
index = 1
name = \"One\"
port = 28989

[[consoles]]
index = 1
name = \"Again\"
port = 29089
";
    write_config(&env, duplicate_index);
    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: duplicate console index 1\n",
            env.config_path().display()
        )
    );

    let duplicate_port = "\
[[consoles]]
index = 1
name = \"One\"
port = 28989

[[consoles]]
index = 2
name = \"Two\"
port = 28989
";
    write_config(&env, duplicate_port);
    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: duplicate console port 28989\n",
            env.config_path().display()
        )
    );

    let bad_port = "\
[[consoles]]
index = 1
name = \"One\"
port = 65520
";
    write_config(&env, bad_port);
    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: console 1 port 65520 has no valid block: base-5..base+21 must fit in ports 1..=65535\n",
            env.config_path().display()
        )
    );
}

#[test]
fn failed_add_never_overwrites_invalid_config() {
    let env = TestEnv::new();
    let invalid = "mystery = 1\n";
    write_config(&env, invalid);
    let home = env.profile_home("a");
    let out = env.ocd(&["profile", "add", "a", "--name", "A", "--home", arg(&home)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.starts_with(&format!(
        "ocd: invalid config {}: ",
        env.config_path().display()
    )));
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), invalid);
}

#[test]
fn console_list_uses_stored_ports_and_remove_preserves_others() {
    let env = TestEnv::new();
    let config = "\
[[consoles]]
index = 2
name = \"Living room\"
port = 29477

[[consoles]]
index = 5
name = \"Phone\"
port = 29677
";
    write_config(&env, config);
    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "2\tLiving room\t29477\n5\tPhone\t29677\n");
    assert!(out.stderr.is_empty());

    let out = env.ocd(&["console", "remove", "2"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "removed console 2\n");
    assert!(out.stderr.is_empty());

    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "5\tPhone\t29677\n");

    let before = fs::read(env.config_path()).unwrap();
    let out = env.ocd(&["console", "remove", "2"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(stderr(&out), "ocd: console 2 does not exist\n");
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
}

fn parse_added_console(out: &std::process::Output) -> (u32, u16, String) {
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(out));
    let text = stdout(out);
    let line = text.strip_suffix('\n').expect("newline");
    let rest = line
        .strip_prefix("added console ")
        .unwrap_or_else(|| panic!("bad stdout: {line:?}"));
    let (index, rest) = rest.split_once(" (port ").expect("port");
    let (port, rest) = rest.split_once("): ").expect("name");
    let index: u32 = index.parse().expect("index");
    let port: u16 = port.parse().expect("port");
    assert!((1..=8).contains(&index), "index out of range: {index}");
    assert_eq!(port as u32, 28989 + 100 * (index - 1));
    assert!(text.ends_with('\n'));
    for skip_line in stderr(out).lines() {
        let rest = skip_line
            .strip_prefix("ocd: console ")
            .unwrap_or_else(|| panic!("bad stderr line: {skip_line:?}"));
        let (skip_index, rest) = rest.split_once(" skipped: port ").expect("skip format");
        let (skip_port, rest) = rest.split_once(" is busy").expect("skip format");
        assert_eq!(rest, "");
        let skip_index: u32 = skip_index.parse().expect("skip index");
        let skip_port: u16 = skip_port.parse().expect("skip port");
        assert!(skip_index < index);
        let base = (28989 + 100 * (skip_index - 1)) as u16;
        assert!((base - 5..=base + 21).contains(&skip_port));
    }
    (index, port, rest.to_string())
}

#[test]
fn console_add_uses_first_free_index_and_default_or_given_name() {
    let env = TestEnv::new();
    let out = env.ocd_netns(&["console", "add", "--name", "Living room"]);
    let (index, port, name) = parse_added_console(&out);
    assert_eq!(name, "Living room");

    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("{index}\tLiving room\t{port}\n"));

    let out = env.ocd_netns(&["console", "add"]);
    let (index2, port2, name2) = parse_added_console(&out);
    assert_eq!(name2, format!("Open Console {index2}"));
    assert_ne!(index2, index);
    assert_ne!(port2, port);
    assert_eq!(port2 as u32, 28989 + 100 * (index2 - 1));
}

#[test]
fn console_add_exhaustion_is_clear_and_leaves_config_unchanged() {
    let env = TestEnv::new();
    let mut config = String::new();
    for index in 1..=8u32 {
        let port = 28989 + 100 * (index - 1);
        config.push_str(&format!(
            "[[consoles]]\nindex = {index}\nname = \"Open Console {index}\"\nport = {port}\n\n"
        ));
    }
    write_config(&env, &config);
    let before = fs::read(env.config_path()).unwrap();
    let out = env.ocd_netns(&["console", "add"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: cannot create console: no free console index left (indexes 1..=8 are used or their port block is busy)\n"
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
}

#[test]
fn usage_errors_exit_2() {
    let env = TestEnv::new();
    let cases: &[(&[&str], &str)] = &[
        (&["console", "add", "--bogus"], "unknown option '--bogus'"),
        (
            &["console", "add", "--name"],
            "option '--name' requires a value",
        ),
        (
            &["console", "remove", "abc"],
            "invalid console number 'abc'",
        ),
        (
            &["console", "remove", "0"],
            "console number must be 1 or greater",
        ),
        (&["profile", "add", "a"], "missing required option '--name'"),
        (&["profile", "bogus"], "unknown profile subcommand 'bogus'"),
        (&["console", "bogus"], "unknown console subcommand 'bogus'"),
        (&["console"], "missing console subcommand"),
        (&["profile"], "missing profile subcommand"),
    ];
    for (args, expected) in cases {
        let out = env.ocd(args);
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        assert!(out.stdout.is_empty(), "args: {args:?}");
        let err = stderr(&out);
        assert!(
            err.starts_with(&format!("ocd: {expected}\n")),
            "args: {args:?} stderr: {err:?}"
        );
        assert!(err.contains("usage: ocd"), "args: {args:?} stderr: {err:?}");
    }
}

#[test]
fn config_rejects_overlapping_console_port_blocks_and_nested_profile_homes() {
    let env = TestEnv::new();
    let overlap = "\
[[consoles]]
index = 1
name = \"One\"
port = 28989

[[consoles]]
index = 2
name = \"Two\"
port = 29000
";
    write_config(&env, overlap);
    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: console 2 port 29000 block 28995..=29021 overlaps console 1 port 28989 block 28984..=29010\n",
            env.config_path().display()
        )
    );
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), overlap);

    let home_a = env.profile_home("a");
    let home_b = home_a.join("inner");
    fs::create_dir_all(&home_b).unwrap();
    let nested = format!(
        "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[[profiles]]\nid = \"b\"\nname = \"B\"\nhome = \"{}\"\n",
        home_a.display(),
        home_b.display()
    );
    write_config(&env, &nested);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: profiles 'a' and 'b' have nested homes: '{}' and '{}'\n",
            env.config_path().display(),
            home_a.display(),
            home_b.display()
        )
    );
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), nested);
}

#[test]
fn config_rejects_nested_home_under_symlink_when_missing() {
    let env = TestEnv::new();
    let real = env.temp.path().join("real");
    fs::create_dir_all(&real).unwrap();
    let link = env.temp.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let missing = link.join("missing");
    let config = format!(
        "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n\n[[profiles]]\nid = \"b\"\nname = \"B\"\nhome = \"{}\"\n",
        real.display(),
        missing.display()
    );
    write_config(&env, &config);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let canonical_real = fs::canonicalize(&real).unwrap();
    let expected_missing = canonical_real.join("missing");
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: invalid config {}: profiles 'a' and 'b' have nested homes: '{}' and '{}'\n",
            env.config_path().display(),
            canonical_real.display(),
            expected_missing.display()
        )
    );
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), config);
}

#[test]
fn config_path_that_is_not_a_directory_is_a_clear_error() {
    let env = TestEnv::new();
    let home = env.profile_home("a");
    fs::write(env.config_dir(), "not a directory").unwrap();
    let out = env.ocd(&[
        "profile",
        "add",
        "a",
        "--name",
        "Profile A",
        "--home",
        arg(&home),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: config path {} is not a directory\n",
            env.config_dir().display()
        )
    );
    assert_eq!(
        fs::read_to_string(env.config_dir()).unwrap(),
        "not a directory"
    );
}

#[test]
fn profile_add_rejects_nested_homes_in_both_directions() {
    let env = TestEnv::new();
    let home_a = env.profile_home("a");
    let out = env.ocd(&[
        "profile",
        "add",
        "a",
        "--name",
        "Profile A",
        "--home",
        arg(&home_a),
    ]);
    assert_eq!(out.status.code(), Some(0));
    let before = fs::read(env.config_path()).unwrap();

    let nested = env.profile_home("a/inner");
    let out = env.ocd(&[
        "profile",
        "add",
        "b",
        "--name",
        "Profile B",
        "--home",
        arg(&nested),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: profile home '{}' is nested with profile 'a' home '{}'\n",
            nested.display(),
            home_a.display()
        )
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);

    let parent = env.temp.path().join("profiles");
    let out = env.ocd(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        arg(&parent),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        format!(
            "ocd: profile home '{}' is nested with profile 'a' home '{}'\n",
            parent.display(),
            home_a.display()
        )
    );
    assert_eq!(fs::read(env.config_path()).unwrap(), before);
}

#[test]
fn console_list_is_ordered_by_index() {
    let env = TestEnv::new();
    let config = "\
[[consoles]]
index = 3
name = \"Three\"
port = 29289

[[consoles]]
index = 1
name = \"One\"
port = 28989

[[consoles]]
index = 2
name = \"Two\"
port = 29089
";
    write_config(&env, config);
    let out = env.ocd(&["console", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        "1\tOne\t28989\n2\tTwo\t29089\n3\tThree\t29289\n"
    );
    assert!(out.stderr.is_empty());
}

#[test]
fn relative_xdg_config_home_is_ignored_and_falls_back_to_home() {
    let env = TestEnv::new();
    let home = env.profile_home("a");
    let mut cmd = env.ocd_command(&[
        "profile",
        "add",
        "a",
        "--name",
        "Profile A",
        "--home",
        arg(&home),
    ]);
    cmd.current_dir(env.temp.path())
        .env("XDG_CONFIG_HOME", "relative-xdg");
    let out = cmd.output().expect("run ocd");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out), "added profile 'a'\n");
    assert!(out.stderr.is_empty());

    let expected = env
        .home
        .join(".config")
        .join("open-console")
        .join("config.toml");
    assert!(expected.is_file());
    assert!(!env
        .temp
        .path()
        .join("relative-xdg")
        .join("open-console")
        .join("config.toml")
        .exists());
}

#[test]
fn concurrent_profile_add_processes_lose_no_updates() {
    let env = TestEnv::new();
    assert!(
        !env.config_dir().exists(),
        "concurrent writers must start with no config directory"
    );
    assert!(!env.config_path().exists());
    let count = 12usize;
    let homes: Vec<_> = (0..count)
        .map(|n| env.profile_home(&format!("p{n}")))
        .collect();
    let mut children = Vec::new();
    for (n, home) in homes.iter().enumerate() {
        let id = format!("p{n}");
        let name = format!("Profile {n}");
        let mut command =
            env.ocd_command(&["profile", "add", &id, "--name", &name, "--home", arg(home)]);
        children.push(command.spawn().expect("spawn ocd"));
    }
    for (n, child) in children.into_iter().enumerate() {
        let out = child.wait_with_output().expect("wait ocd");
        assert_eq!(
            out.status.code(),
            Some(0),
            "writer {n} stderr: {}",
            stderr(&out)
        );
    }

    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let listed = stdout(&out);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), count, "listed profiles:\n{listed}");
    let mut ids: Vec<&str> = lines
        .iter()
        .map(|line| line.split('\t').next().expect("id field"))
        .collect();
    ids.sort_unstable();
    let mut expected: Vec<String> = (0..count).map(|n| format!("p{n}")).collect();
    expected.sort_unstable();
    assert_eq!(ids, expected);
    for line in &lines {
        assert_eq!(line.split('\t').count(), 3, "profile line: {line}");
        assert!(!line.contains('*'), "no owner mark expected: {line}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn busy_port_skip_reports_ephemeral_range_and_reserved_ports_remedy() {
    use ocd::{base_port, block_for_base, PortProbe, SystemPortProbe, MAX_CONSOLE_INDEX};
    use std::net::TcpListener;

    let probe = SystemPortProbe;
    let target = (1..MAX_CONSOLE_INDEX)
        .find(|index| {
            let base = base_port(*index).expect("block base");
            probe.first_busy_port(base).expect("probe").is_none()
                && ((*index + 1)..=MAX_CONSOLE_INDEX).any(|next| {
                    probe
                        .first_busy_port(base_port(next).expect("next base"))
                        .expect("probe")
                        .is_none()
                })
        })
        .expect("a free console port block with a later free block");
    let base = base_port(target).expect("target base");
    let (low, high) = block_for_base(base).expect("target block");
    let listener = TcpListener::bind(("127.0.0.1", base)).expect("bind free block base");
    let busy_port = listener.local_addr().unwrap().port();
    assert_eq!(busy_port, base);

    let network_env = TestEnv::new();
    let mut config = String::new();
    for index in 1..target {
        let port = base_port(index).expect("existing base");
        config.push_str(&format!(
            "[[consoles]]\nindex = {index}\nname = \"Existing {index}\"\nport = {port}\n\n"
        ));
    }
    write_config(&network_env, &config);
    let range_file = network_env.temp.path().join("ip_local_port_range");
    fs::write(&range_file, format!("{low} {high}\n")).unwrap();

    let mut cmd = network_env.ocd_command(&["console", "add"]);
    cmd.env("OCD_IP_LOCAL_PORT_RANGE_FILE", &range_file);
    let out = cmd.output().expect("run ocd console add");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    let line = err.lines().next().unwrap_or("");
    assert!(
        line.starts_with(&format!(
            "ocd: console {target} skipped: port {busy_port} is busy"
        )),
        "{err}"
    );
    assert!(line.contains("ip_local_port_range"), "{err}");
    assert!(line.contains("ip_local_reserved_ports"), "{err}");
    let out_text = stdout(&out);
    let rest = out_text
        .trim_end()
        .strip_prefix("added console ")
        .unwrap_or_else(|| panic!("bad stdout: {out_text:?}"));
    let (added_index, rest) = rest.split_once(" (port ").expect("added index");
    let (added_port, rest) = rest.split_once("): ").expect("added port");
    let added_index: u32 = added_index.parse().expect("index");
    let added_port: u16 = added_port.parse().expect("port");
    assert!(
        added_index > target,
        "expected a later console: {out_text:?}"
    );
    assert_eq!(
        added_port,
        base_port(added_index).expect("added base"),
        "{out_text:?}"
    );
    assert_eq!(rest, format!("Open Console {added_index}"));
    drop(listener);
}

#[test]
fn legacy_prepare_keys_are_ignored_with_one_warning_and_file_unchanged() {
    let env = TestEnv::new();
    let text = "\
[prepare]
enabled = false

[[profiles]]
id = \"a\"
name = \"A\"
home = \"/home/example/a\"
prepare = false
";
    write_config(&env, text);
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "a\tA\t/home/example/a\n");
    let err = stderr(&out);
    assert_eq!(
        err.lines().count(),
        1,
        "expected one warning line, got: {err:?}"
    );
    assert!(err.contains("warning"), "{err}");
    assert!(err.contains("prepare"), "{err}");
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), text);
}
