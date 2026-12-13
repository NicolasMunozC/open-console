use std::process::Command;

fn ocd(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ocd"))
        .args(args)
        .output()
        .expect("run ocd")
}

#[test]
fn version_prints_name_and_version() {
    let out = ocd(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("ocd {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(out.stderr.is_empty());
}

#[test]
fn unknown_command_fails_with_usage() {
    let out = ocd(&["bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("ocd: unknown command 'bogus'\n"), "{err}");
    assert!(err.contains("usage: ocd"), "{err}");
}
