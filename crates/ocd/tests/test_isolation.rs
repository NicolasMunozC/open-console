//! Guards the test harness isolation rule: every process that spawns `ocd`
//! must go through the shared temp-environment constructor in `common`.

use std::fs;
use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read tests dir") {
        let entry = entry.expect("tests dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn test_files_spawn_ocd_only_through_the_shared_constructor() {
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let command_new = ["Command", "::new("].concat();
    let cargo_bin = ["CARGO_BIN_EXE", "_ocd"].concat();
    let allowed_podman = ["Command", "::new(\"", "podman\")"].concat();

    let common = fs::read_to_string(tests_dir.join("common/mod.rs")).expect("read common");
    assert!(common.contains("env_clear()"), "common must clear env");
    for name in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "OCD_PKEXEC",
        "OCD_FIREWALL_HELPER",
    ] {
        assert!(
            common.contains(&format!("\"{name}\"")),
            "common must set {name}"
        );
    }

    let mut files = Vec::new();
    collect_rs_files(&tests_dir, &mut files);
    assert!(!files.is_empty(), "no test files found");
    let mut offenders = Vec::new();
    for path in files {
        let relative = path
            .strip_prefix(&tests_dir)
            .expect("relative path")
            .display()
            .to_string()
            .replace('\\', "/");
        if relative == "common/mod.rs" {
            continue;
        }
        let source = fs::read_to_string(&path).expect("read test file");
        if source.contains(&cargo_bin) {
            offenders.push(format!(
                "{relative}: references {cargo_bin} outside common/mod.rs"
            ));
        }
        for (line_number, line) in source.lines().enumerate() {
            if line.contains(&command_new) {
                let allowed = relative == "integration_podman.rs" && line.contains(&allowed_podman);
                if !allowed {
                    offenders.push(format!(
                        "{relative}:{}: direct Command::new outside common/mod.rs",
                        line_number + 1
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "tests bypass the shared isolated command constructor:\n{}",
        offenders.join("\n")
    );
}
