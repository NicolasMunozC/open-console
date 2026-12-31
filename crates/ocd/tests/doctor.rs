mod common;

use common::{stderr, stdout, FakeAvahi, FakePodman, PrivateBus, TestEnv};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SHIPPED_UDEV_RULE: &str =
    include_str!("../../../images/console/host/72-open-console-console-input.rules");
const SHIPPED_UHID_RULE: &str =
    include_str!("../../../images/console/host/71-open-console-uhid.rules");
const UHID_ALREADY_INSTALLED_FIX: &str = "the uhid rule is installed; access exists only during an active local session: log in locally on the PC or reboot, then run: ocd doctor";
const INSTALL_FIREWALL: &str = "cargo build --release -p oc-firewall && sudo install -Dm755 target/release/oc-firewall /usr/lib/open-console/oc-firewall && sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy";
const INSTALL_POLICY: &str = "sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy";
const INSTALL_UDEV: &str = "sudo install -m 644 images/console/host/72-open-console-console-input.rules /etc/udev/rules.d/ && sudo udevadm control --reload";
const GENERATE_CDI: &str = "sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml";
const INSTALL_UHID: &str = "sudo install -m 644 images/console/host/71-open-console-uhid.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=misc --sysname-match=uhid";
const GIB: u64 = 1024 * 1024 * 1024;

struct Fixture {
    env: TestEnv,
    _fake_avahi: FakeAvahi,
    _bus: PrivateBus,
    fake_podman: FakePodman,
    config_path: PathBuf,
    profile_home: PathBuf,
    library: PathBuf,
    uhid: PathBuf,
    uhid_rule: PathBuf,
    nvidia_file: PathBuf,
    cdi_etc: PathBuf,
    cdi_run: PathBuf,
    cdi_run_spec: PathBuf,
    encode_lib: PathBuf,
    udev_rule: PathBuf,
    policy: PathBuf,
    unit: PathBuf,
    systemctl_control: PathBuf,
    systemctl_log: PathBuf,
    group_file: PathBuf,
    subgid_file: PathBuf,
    overrides: Vec<(&'static str, String)>,
}

impl Fixture {
    fn new() -> Self {
        let env = TestEnv::new();
        let profile_home = env.profile_home("a");
        let library = env.temp.path().join("steamapps");
        fs::create_dir_all(&library).expect("create library");
        let host = env.temp.path().join("host");
        fs::create_dir_all(&host).expect("create host dir");
        let group_file = host.join("group");
        let mut groups = String::new();
        for n in 1..=8u32 {
            groups.push_str(&format!("oc-console-{n}:x:{}:\n", 102009 + n));
        }
        fs::write(&group_file, groups).expect("write group file");
        let subgid_file = host.join("subgid");
        fs::write(&subgid_file, "tester:100000:65536\n").expect("write subgid file");
        let passwd_file = host.join("passwd");
        fs::write(&passwd_file, "tester:x:1000:1000:Test:/tmp:/bin/sh\n")
            .expect("write passwd file");
        let uhid = host.join("uhid");
        fs::write(&uhid, "").expect("write uhid");
        let uhid_rule = env.temp.path().join("71-open-console-uhid.rules");
        let lib32_dir = env.temp.path().join("lib32");
        fs::create_dir_all(&lib32_dir).expect("create lib32 dir");
        let lib32_file = lib32_dir.join("libnvidia-glcore.so.620.85.02");
        fs::write(&lib32_file, "").expect("write lib32 file");
        let nvidia_file = env.temp.path().join("nvidia-version");
        fs::write(
            &nvidia_file,
            "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  620.85.02  Release Build  (builder@host)\n",
        )
        .expect("write nvidia version");
        let cdi_etc = env.temp.path().join("cdi-etc");
        let cdi_run = env.temp.path().join("cdi-run");
        fs::create_dir_all(&cdi_etc).expect("create cdi etc");
        fs::create_dir_all(&cdi_run).expect("create cdi run");
        let encode_lib = env.temp.path().join("libnvidia-encode.so.620.85.02");
        fs::write(&encode_lib, "").expect("write encode lib");
        let cuda_lib = env.temp.path().join("libcuda.so.620.85.02");
        let cdi_run_spec = cdi_run.join("nvidia.yaml");
        fs::write(&cdi_run_spec, cdi_spec(&cuda_lib, Some(&encode_lib))).expect("write cdi spec");
        let udev_rule = env.temp.path().join("72-open-console-console-input.rules");
        fs::write(&udev_rule, SHIPPED_UDEV_RULE).expect("write udev rule");
        let policy = env.temp.path().join("firewall.policy");
        fs::write(&policy, "<policyconfig/>\n").expect("write policy");
        let unit = env.temp.path().join("systemd/ocd.service");
        if let Some(parent) = unit.parent() {
            fs::create_dir_all(parent).expect("create unit dir");
        }
        fs::write(&unit, "[Unit]\nDescription=ocd\n").expect("write unit");
        let systemctl_dir = env.temp.path().join("fake-systemctl");
        let systemctl_control = systemctl_dir.join("control");
        fs::create_dir_all(&systemctl_control).expect("create fake systemctl control");
        let systemctl_script = systemctl_dir.join("systemctl");
        let tool_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("fake-firewall-tool.sh");
        symlink(&tool_fixture, &systemctl_script).expect("symlink fake systemctl");
        fs::write(systemctl_control.join("stdout"), "active\n").expect("set systemctl stdout");
        let systemctl_log = systemctl_dir.join("argv.log");
        let fake = FakePodman::new(env.temp.path());
        env.fake_firewall_helper
            .set_stdout("console\t1\nbackend\tufw\nstate\topen\n");
        let config_path = env.config_path();
        fs::create_dir_all(env.config_dir()).expect("create config dir");
        fs::write(&config_path, base_config(&profile_home, &library, true)).expect("write config");
        let bus = PrivateBus::start();
        let fake_avahi = FakeAvahi::start(&bus);
        let overrides = vec![
            ("OCD_PODMAN", fake.script.display().to_string()),
            ("OCD_IMAGE", "localhost/open-console:dev".to_string()),
            ("OCD_GROUP_FILE", group_file.display().to_string()),
            ("OCD_SUBGID_FILE", subgid_file.display().to_string()),
            ("OCD_PASSWD_FILE", passwd_file.display().to_string()),
            ("OCD_USER", "tester".to_string()),
            (
                "OCD_ID_COMMAND",
                "/nonexistent/ocd-doctor-test-id".to_string(),
            ),
            ("OCD_UHID", uhid.display().to_string()),
            ("OCD_TEST_UHID_RULE_PATH", uhid_rule.display().to_string()),
            ("OCD_LIB32_BINDS", lib32_file.display().to_string()),
            (
                "OCD_TEST_NVIDIA_VERSION_FILE",
                nvidia_file.display().to_string(),
            ),
            ("OCD_TEST_CDI_ETC_DIR", cdi_etc.display().to_string()),
            ("OCD_TEST_CDI_RUN_DIR", cdi_run.display().to_string()),
            ("OCD_TEST_UDEV_RULE_PATH", udev_rule.display().to_string()),
            ("OCD_TEST_POLKIT_POLICY_PATH", policy.display().to_string()),
            ("OCD_TEST_SYSTEMD_UNIT_PATH", unit.display().to_string()),
            ("OCD_TEST_SYSTEMCTL", systemctl_script.display().to_string()),
            ("OCD_TEST_AVAHI_BUS_ADDRESS", bus.address.clone()),
            ("OCD_TEST_LAN_INTERFACES", "2".to_string()),
            ("OCD_TEST_IMPORT_AVAILABLE_BYTES", (20 * GIB).to_string()),
            ("OCD_DISCOVERY_DBUS_TIMEOUT_MS", "1000".to_string()),
        ];
        Self {
            env,
            _fake_avahi: fake_avahi,
            _bus: bus,
            fake_podman: fake,
            config_path,
            profile_home,
            library,
            uhid,
            uhid_rule,
            nvidia_file,
            cdi_etc,
            cdi_run,
            cdi_run_spec,
            encode_lib,
            udev_rule,
            policy,
            unit,
            systemctl_control,
            systemctl_log,
            group_file,
            subgid_file,
            overrides,
        }
    }

    fn command_args(
        &self,
        args: &[&str],
        unset: &[&str],
        extra: &[(&str, &str)],
    ) -> std::process::Command {
        let mut cmd = self.env.ocd_command(args);
        for (key, value) in &self.overrides {
            if !unset.iter().any(|name| name == key) {
                cmd.env(key, value);
            }
        }
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd
    }

    fn command(&self, unset: &[&str], extra: &[(&str, &str)]) -> std::process::Command {
        self.command_args(&["doctor"], unset, extra)
    }

    fn run_with(&self, unset: &[&str], extra: &[(&str, &str)]) -> Output {
        self.command(unset, extra).output().expect("run ocd doctor")
    }

    fn run_json_with(&self, unset: &[&str], extra: &[(&str, &str)]) -> Output {
        self.command_args(&["doctor", "--json"], unset, extra)
            .output()
            .expect("run ocd doctor --json")
    }

    fn run(&self, extra: &[(&str, &str)]) -> Output {
        self.run_with(&[], extra)
    }

    fn base_lines(&self) -> Vec<String> {
        vec![
            format!("ok\tconfig\tvalid ({})", self.config_path.display()),
            "ok\tprofiles\t1 profile home exists".to_string(),
            format!("ok\tlibrary\texists ({})", self.library.display()),
            "ok\timage\timage 'localhost/open-console:dev' has contract '5'".to_string(),
            "ok\tnvidia_driver\tloaded driver 620.85.02".to_string(),
            format!(
                "ok\tcdi\tNVIDIA CDI spec matches driver 620.85.02 ({})",
                self.cdi_run_spec.display()
            ),
            "ok\tstale_cdi\tno stale or conflicting CDI specs".to_string(),
            "ok\tlib32\t32-bit NVIDIA libraries match driver 620.85.02".to_string(),
            "ok\tgamepad_groups\thost groups oc-console-1..8 exist".to_string(),
            "ok\tgamepad_subgid\tsubgid maps oc-console-1..8 for user 'tester'".to_string(),
            format!(
                "ok\tuhid\t'{}' is readable and writable",
                self.uhid.display()
            ),
            format!(
                "ok\tudev_rule\tinstalled and matches the shipped rule ({})",
                self.udev_rule.display()
            ),
            format!(
                "ok\tfirewall_helper\tinstalled ({})",
                self.env.fake_firewall_helper.script.display()
            ),
            format!(
                "ok\tfirewall_policy\tinstalled ({})",
                self.policy.display()
            ),
            "ok\tfirewall_ports\tconsole 1 firewall is open".to_string(),
            "ok\tdiscovery\tAvahi is running on the system bus; 1 LAN interface found".to_string(),
            format!(
                "ok\tnvenc\tNVENC library is present for driver 620.85.02 ({}); real encoding is not tested by doctor",
                self.encode_lib.display()
            ),
            "ok\tdisk_space\tdata and library share one filesystem with 20.0 GiB free".to_string(),
            format!("ok\tservice\tinstalled and active ({})", self.unit.display()),
            "warn\tdaemon\tdaemon is not running\tstart it with: systemctl --user start ocd.service"
                .to_string(),
        ]
    }

    fn write_config(&self, text: &str) {
        fs::write(&self.config_path, text).expect("rewrite config");
    }
}

fn cdi_spec(cuda_lib: &Path, encode_lib: Option<&Path>) -> String {
    let mut text = format!(
        "cdiVersion: \"0.6.0\"\nkind: nvidia.com/gpu\ndevices:\n  - name: \"0\"\n  - name: all\ncontainerEdits:\n  mounts:\n    - hostPath: {}\n      containerPath: /usr/lib/libcuda.so\n    - hostPath: /usr/lib/libnvidia-egl-wayland.so.1.1.3\n",
        cuda_lib.display()
    );
    if let Some(path) = encode_lib {
        text.push_str(&format!(
            "    - hostPath: {}\n      containerPath: /usr/lib/libnvidia-encode.so.620.70.06\n",
            path.display()
        ));
    }
    text
}

fn json_cdi_spec(cuda_lib: &Path, encode_lib: &Path, pretty: bool) -> String {
    let value = serde_json::json!({
        "cdiVersion": "0.6.0",
        "kind": "nvidia.com/gpu",
        "devices": [
            {
                "name": "0",
                "containerEdits": {
                    "mounts": [{
                        "hostPath": cuda_lib.display().to_string(),
                        "containerPath": "/usr/lib/libcuda.so"
                    }]
                }
            },
            {
                "name": "all",
                "containerEdits": {
                    "mounts": [{
                        "hostPath": encode_lib.display().to_string(),
                        "containerPath": "/usr/lib/libnvidia-encode.so.620.70.06"
                    }]
                }
            }
        ],
        "containerEdits": {
            "mounts": [{
                "hostPath": cuda_lib.display().to_string(),
                "containerPath": "/usr/lib/libcuda.so"
            }]
        }
    });
    if pretty {
        serde_json::to_string_pretty(&value).expect("pretty json")
    } else {
        serde_json::to_string(&value).expect("compact json")
    }
}

fn sanitize_test(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn two_console_config(profile_home: &Path, library: &Path) -> String {
    format!(
        "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\n[[consoles]]\nindex = 1\nname = \"Open Console 1\"\nport = 28989\n\n[[consoles]]\nindex = 2\nname = \"Open Console 2\"\nport = 29089\n\n[library]\nsteamapps = \"{}\"\n",
        profile_home.display(),
        library.display()
    )
}

fn base_config(profile_home: &Path, library: &Path, discovery_enabled: bool) -> String {
    let mut text = format!(
        "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\n[[consoles]]\nindex = 1\nname = \"Open Console 1\"\nport = 28989\n\n[library]\nsteamapps = \"{}\"\n",
        profile_home.display(),
        library.display()
    );
    if !discovery_enabled {
        text.push_str("\n[discovery]\nenabled = false\n");
    }
    text
}

fn set_check(lines: &mut [String], name: &str, line: &str) {
    let position = lines
        .iter()
        .position(|entry| entry.split('\t').nth(1) == Some(name))
        .unwrap_or_else(|| panic!("no check line for {name}"));
    lines[position] = line.to_string();
}

fn assert_doctor(
    fixture: &Fixture,
    extra: &[(&str, &str)],
    failing: usize,
    expected: &[String],
) -> Output {
    assert_doctor_with(fixture, &[], extra, failing, expected)
}

fn assert_doctor_with(
    fixture: &Fixture,
    unset: &[&str],
    extra: &[(&str, &str)],
    failing: usize,
    expected: &[String],
) -> Output {
    let out = fixture.run_with(unset, extra);
    let code = if failing == 0 { 0 } else { 1 };
    assert_eq!(
        out.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(&out),
        stderr(&out)
    );
    let text = stdout(&out);
    assert_eq!(text, format!("{}\n", expected.join("\n")));
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let expected_fields = if fields.first() == Some(&"ok") { 3 } else { 4 };
        assert_eq!(
            fields.len(),
            expected_fields,
            "wrong field count in line {line:?}"
        );
        for field in &fields {
            assert!(
                !field.chars().any(char::is_control),
                "control character in field {field:?} of line {line:?}"
            );
        }
    }
    if failing == 0 {
        assert_eq!(stderr(&out), "");
    } else {
        let word = if failing == 1 { "check" } else { "checks" };
        assert_eq!(
            stderr(&out),
            format!("ocd: doctor found {failing} failing {word}\n")
        );
    }
    out
}

fn json_commands(
    fixture: &Fixture,
    unset: &[&str],
    extra: &[(&str, &str)],
    id: &str,
) -> Vec<String> {
    let out = fixture.run_json_with(unset, extra);
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap_or_else(|err| {
        panic!(
            "invalid doctor --json for {id}: {err}\nstdout:\n{}\nstderr:\n{}",
            stdout(&out),
            stderr(&out)
        )
    });
    value["checks"]
        .as_array()
        .expect("checks array")
        .iter()
        .find(|check| check["id"] == id)
        .unwrap_or_else(|| panic!("missing check {id}"))["commands"]
        .as_array()
        .expect("commands array")
        .iter()
        .map(|item| item.as_str().expect("command string").to_string())
        .collect()
}

fn assert_commands(
    fixture: &Fixture,
    unset: &[&str],
    extra: &[(&str, &str)],
    id: &str,
    expected: &[&str],
) {
    assert_eq!(
        json_commands(fixture, unset, extra, id),
        expected,
        "commands for {id}"
    );
}

#[test]
fn doctor_passes_on_a_healthy_isolated_host() {
    let fixture = Fixture::new();
    let expected = fixture.base_lines();
    assert_doctor(&fixture, &[], 0, &expected);
    let log = fs::read_to_string(&fixture.systemctl_log).expect("systemctl log");
    assert!(log.contains("--user"), "{log}");
    assert!(log.contains("is-active"), "{log}");
    assert!(log.contains("ocd.service"), "{log}");
}

#[test]
fn doctor_rejects_arguments_and_help_lists_it() {
    let env = TestEnv::new();
    let out = env.ocd(&["doctor", "extra"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.starts_with("ocd: doctor takes no arguments\n"), "{err}");
    assert!(err.contains("usage: ocd <command>"), "{err}");
    let out = env.ocd(&["help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).contains("doctor"), "{}", stdout(&out));
}

#[test]
fn doctor_fails_on_invalid_config_and_skips_dependent_checks() {
    let fixture = Fixture::new();
    fixture.write_config("[library]\nsteamapps = \"relative/path\"\n");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "config",
        &format!(
            "fail\tconfig\tinvalid config {}: library steamapps must be absolute: 'relative/path'\tfix '{}' (see docs/CONFIG.md)",
            fixture.config_path.display(),
            fixture.config_path.display()
        ),
    );
    for check in [
        "profiles",
        "library",
        "firewall_ports",
        "discovery",
        "disk_space",
    ] {
        set_check(
            &mut expected,
            check,
            &format!(
                "skip\t{check}\tconfig is not valid\tfix the config first and run: ocd doctor"
            ),
        );
    }
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_fails_when_a_profile_home_is_missing() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-profile");
    fixture.write_config(&base_config(&missing, &fixture.library, true));
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "profiles",
        &format!(
            "fail\tprofiles\tprofile 'a' home does not exist or is not a directory: '{}'\tcreate the missing profile home or fix it in '{}'",
            missing.display(),
            fixture.config_path.display()
        ),
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_fails_when_the_library_path_is_missing() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-library");
    fixture.write_config(&base_config(&fixture.profile_home, &missing, true));
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "library",
        &format!(
            "fail\tlibrary\tSteam library '{}' is not usable: directory not found; set [library] steamapps in the config (see docs/CONFIG.md)\tcreate '{}' or set [library] steamapps in '{}'",
            missing.display(),
            missing.display(),
            fixture.config_path.display()
        ),
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_fails_for_a_missing_image_and_a_contract_mismatch() {
    let fixture = Fixture::new();
    fixture.fake_podman.set("image.rc", "1");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "image",
        "fail\timage\tcontainer image 'localhost/open-console:dev' not found; build it with: podman build -t localhost/open-console:dev -f images/console/Containerfile .\tpodman build -t localhost/open-console:dev -f images/console/Containerfile .",
    );
    assert_doctor(&fixture, &[], 1, &expected);

    let fixture = Fixture::new();
    fixture.fake_podman.set("image.contract", "2");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "image",
        "fail\timage\tcontainer image 'localhost/open-console:dev' has contract '2' but ocd expects contract '5'; rebuild the image with: podman build -t localhost/open-console:dev -f images/console/Containerfile . (and install matching ocd if the image is already current)\tpodman build -t localhost/open-console:dev -f images/console/Containerfile .",
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_fails_when_the_nvidia_driver_is_not_loaded() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("no-nvidia-version");
    let missing_text = missing.display().to_string();
    let extra = [("OCD_TEST_NVIDIA_VERSION_FILE", missing_text.as_str())];
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "nvidia_driver",
        &format!(
            "fail\tnvidia_driver\tNVIDIA driver is not loaded (cannot read '{}')\tinstall the NVIDIA driver and load it (for example: sudo modprobe nvidia)",
            missing.display()
        ),
    );
    set_check(
        &mut expected,
        "cdi",
        "skip\tcdi\tNVIDIA driver version is unknown\tfix the nvidia_driver check first",
    );
    set_check(
        &mut expected,
        "stale_cdi",
        "skip\tstale_cdi\tNVIDIA driver version is unknown\tfix the nvidia_driver check first",
    );
    set_check(
        &mut expected,
        "lib32",
        "skip\tlib32\t32-bit NVIDIA libraries are 620.85.02 but the loaded driver version is unknown\tfix the nvidia_driver check first",
    );
    set_check(
        &mut expected,
        "nvenc",
        "skip\tnvenc\tNVIDIA driver version is unknown\tfix the nvidia_driver check first",
    );
    assert_doctor(&fixture, &extra, 1, &expected);
}

#[test]
fn doctor_fails_when_the_cdi_spec_names_another_driver() {
    let fixture = Fixture::new();
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(
        &fixture.cdi_run_spec,
        cdi_spec(&old_cuda, Some(&old_encode)),
    )
    .expect("write old cdi spec");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "cdi",
        &format!(
            "fail\tcdi\teffective NVIDIA CDI spec '{}' names 620.70.06 but loaded driver is 620.85.02\tregenerate it with: sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display(),
            fixture.cdi_run_spec.display()
        ),
    );
    set_check(
        &mut expected,
        "stale_cdi",
        "skip\tstale_cdi\tthe effective CDI spec is stale; see the cdi check\tfix the cdi check first",
    );
    set_check(
        &mut expected,
        "nvenc",
        "skip\tnvenc\tno valid NVIDIA CDI spec is available\tfix the cdi check first",
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_warns_on_a_stale_cdi_spec_overridden_by_run() {
    let fixture = Fixture::new();
    let stale = fixture.cdi_etc.join("nvidia.yaml");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(&stale, cdi_spec(&old_cuda, Some(&old_encode))).expect("write stale spec");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "stale_cdi",
        &format!(
            "warn\tstale_cdi\tCDI spec '{}' names 620.70.06 but loaded driver is 620.85.02; it is overridden by the valid spec '{}' so Podman uses that one for now\tremove the stale file with: sudo rm {}",
            stale.display(),
            fixture.cdi_run_spec.display(),
            stale.display()
        ),
    );
    assert_doctor(&fixture, &[], 0, &expected);
}

#[test]
fn doctor_fails_when_a_stale_run_cdi_spec_overrides_a_valid_etc_one() {
    let fixture = Fixture::new();
    let etc_valid = fixture.cdi_etc.join("nvidia.yaml");
    let new_cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&etc_valid, cdi_spec(&new_cuda, Some(&fixture.encode_lib)))
        .expect("write valid etc spec");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(
        &fixture.cdi_run_spec,
        cdi_spec(&old_cuda, Some(&old_encode)),
    )
    .expect("write stale run spec");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "cdi",
        &format!(
            "fail\tcdi\teffective NVIDIA CDI spec '{}' names 620.70.06 but loaded driver is 620.85.02\tregenerate it with: sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display(),
            fixture.cdi_run_spec.display()
        ),
    );
    set_check(
        &mut expected,
        "stale_cdi",
        "skip\tstale_cdi\tthe effective CDI spec is stale; see the cdi check\tfix the cdi check first",
    );
    set_check(
        &mut expected,
        "nvenc",
        "skip\tnvenc\tno valid NVIDIA CDI spec is available\tfix the cdi check first",
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_fails_when_only_a_stale_etc_cdi_spec_exists() {
    let fixture = Fixture::new();
    let empty_run = fixture.env.temp.path().join("empty-cdi-run");
    fs::create_dir_all(&empty_run).expect("create empty cdi run dir");
    let stale = fixture.cdi_etc.join("nvidia.yaml");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(&stale, cdi_spec(&old_cuda, Some(&old_encode))).expect("write stale spec");
    let empty_run_text = empty_run.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "cdi",
        &format!(
            "fail\tcdi\teffective NVIDIA CDI spec '{}' names 620.70.06 but loaded driver is 620.85.02\tregenerate it with: sudo nvidia-ctk cdi generate --output={}",
            stale.display(),
            stale.display()
        ),
    );
    set_check(
        &mut expected,
        "stale_cdi",
        "skip\tstale_cdi\tthe effective CDI spec is stale; see the cdi check\tfix the cdi check first",
    );
    set_check(
        &mut expected,
        "nvenc",
        "skip\tnvenc\tno valid NVIDIA CDI spec is available\tfix the cdi check first",
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_CDI_RUN_DIR", empty_run_text.as_str())],
        1,
        &expected,
    );
}

#[test]
fn doctor_ignores_cdi_backup_files() {
    let fixture = Fixture::new();
    let backup = fixture.cdi_etc.join("nvidia.yaml.bak-20261212");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(&backup, cdi_spec(&old_cuda, Some(&old_encode))).expect("write backup spec");
    let expected = fixture.base_lines();
    assert_doctor(&fixture, &[], 0, &expected);
}

#[test]
fn doctor_fails_when_lib32_is_missing_or_mismatched() {
    let fixture = Fixture::new();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "lib32",
        "fail\tlib32\t32-bit NVIDIA libraries are not installed\tinstall them with: sudo pacman -S lib32-nvidia-utils",
    );
    assert_doctor(&fixture, &[("OCD_LIB32_BINDS", "")], 1, &expected);

    let fixture = Fixture::new();
    let old_dir = fixture.env.temp.path().join("lib32-old");
    fs::create_dir_all(&old_dir).expect("create old lib32 dir");
    let old = old_dir.join("libnvidia-glcore.so.620.70.06");
    fs::write(&old, "").expect("write old lib32");
    let old_text = old.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "lib32",
        "fail\tlib32\t32-bit NVIDIA libraries are 620.70.06 but loaded driver is 620.85.02\tupdate them to match the driver with: sudo pacman -Syu lib32-nvidia-utils",
    );
    assert_doctor(
        &fixture,
        &[("OCD_LIB32_BINDS", old_text.as_str())],
        1,
        &expected,
    );
}

#[test]
fn doctor_fails_on_missing_gamepad_groups_and_subgid() {
    let fixture = Fixture::new();
    let mut groups = String::new();
    for n in [1u32, 2, 4, 5, 6, 7, 8] {
        groups.push_str(&format!("oc-console-{n}:x:{}:\n", 102009 + n));
    }
    fs::write(&fixture.group_file, groups).expect("write partial groups");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "gamepad_groups",
        &format!(
            "fail\tgamepad_groups\thost group 'oc-console-3' for console 3 not found in '{}'; run the one-time host setup in images/console/host/README.md\trun the one-time host setup commands in images/console/host/README.md",
            fixture.group_file.display()
        ),
    );
    set_check(
        &mut expected,
        "gamepad_subgid",
        "skip\tgamepad_subgid\thost groups are missing\tfix the gamepad_groups check first",
    );
    assert_doctor(&fixture, &[], 1, &expected);

    let fixture = Fixture::new();
    fs::write(&fixture.subgid_file, "other:100000:65536\n").expect("write bad subgid");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "gamepad_subgid",
        &format!(
            "fail\tgamepad_subgid\thost group 'oc-console-1' (gid 102010) for console 1 cannot be mapped for user 'tester' through '{}': no subgid range for user 'tester' (uid 1000) contains gid 102010; add 'tester:100000:65536' (see images/console/host/README.md); see images/console/host/README.md\tadd the subgid range for user 'tester' to '{}' (see images/console/host/README.md)",
            fixture.subgid_file.display(),
            fixture.subgid_file.display()
        ),
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_fails_when_uhid_is_missing() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-uhid");
    let missing_text = missing.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "uhid",
        &format!(
            "fail\tuhid\tuhid device missing: '{}' (expected /dev/uhid); allow the user session to access the host /dev/uhid\tload the uhid module and allow access to '{}' (for example: sudo modprobe uhid)",
            missing.display(),
            missing.display()
        ),
    );
    assert_doctor(
        &fixture,
        &[("OCD_UHID", missing_text.as_str())],
        1,
        &expected,
    );
}

#[test]
fn doctor_fails_when_the_udev_rule_is_missing_or_different() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing.rules");
    let missing_text = missing.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "udev_rule",
        &format!(
            "fail\tudev_rule\tudev rule is not installed at '{}'\t{}",
            missing.display(),
            INSTALL_UDEV
        ),
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_UDEV_RULE_PATH", missing_text.as_str())],
        1,
        &expected,
    );

    let fixture = Fixture::new();
    let other = fixture.env.temp.path().join("other.rules");
    fs::write(&other, "different\n").expect("write other rule");
    let other_text = other.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "udev_rule",
        &format!(
            "fail\tudev_rule\tudev rule '{}' differs from the shipped rule\t{}",
            other.display(),
            INSTALL_UDEV
        ),
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_UDEV_RULE_PATH", other_text.as_str())],
        1,
        &expected,
    );
}

#[test]
fn doctor_fails_when_the_firewall_helper_or_policy_is_missing() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-helper");
    let missing_text = missing.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "firewall_helper",
        &format!(
            "fail\tfirewall_helper\tfirewall helper is not installed ({})\tinstall it with: {}",
            missing.display(),
            INSTALL_FIREWALL
        ),
    );
    set_check(
        &mut expected,
        "firewall_ports",
        "skip\tfirewall_ports\tfirewall helper is not installed\tinstall the firewall helper first (see the firewall_helper check)",
    );
    assert_doctor(
        &fixture,
        &[("OCD_FIREWALL_HELPER", missing_text.as_str())],
        1,
        &expected,
    );
    assert!(fixture.env.fake_pkexec.invocations().is_empty());
    assert!(fixture.env.fake_firewall_helper.invocations().is_empty());

    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-policy");
    let missing_text = missing.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "firewall_policy",
        &format!(
            "fail\tfirewall_policy\tpolkit policy is not installed ({})\t{}",
            missing.display(),
            INSTALL_POLICY
        ),
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_POLKIT_POLICY_PATH", missing_text.as_str())],
        1,
        &expected,
    );
}

#[test]
fn doctor_reports_closed_firewall_ports_and_skips_when_root_is_needed() {
    let fixture = Fixture::new();
    fixture
        .env
        .fake_firewall_helper
        .set_stdout("console\t1\nbackend\tufw\nstate\tclosed\n");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "firewall_ports",
        "fail\tfirewall_ports\tconsole 1 firewall is closed\tocd console firewall 1 open",
    );
    assert_doctor(&fixture, &[], 1, &expected);
    assert_eq!(
        fixture.env.fake_firewall_helper.invocations(),
        vec![vec!["status".to_string(), "1".to_string()]]
    );
    assert!(fixture.env.fake_pkexec.invocations().is_empty());

    let fixture = Fixture::new();
    fixture
        .env
        .fake_firewall_helper
        .set_stderr("oc-firewall: status requires root\n");
    fixture.env.fake_firewall_helper.set_exit(6);
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "firewall_ports",
        "skip\tfirewall_ports\tconsole 1 firewall status needs root\tocd console firewall 1 status",
    );
    assert_doctor(&fixture, &[], 0, &expected);
    assert!(fixture.env.fake_pkexec.invocations().is_empty());
}

#[test]
fn doctor_checks_lan_discovery_and_honours_disabled_config() {
    let fixture = Fixture::new();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "discovery",
        "fail\tdiscovery\tno LAN network interface found\tconnect the PC to the LAN (an up physical Ethernet or Wi-Fi interface with an IPv4 address)",
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_LAN_INTERFACES", "none")],
        1,
        &expected,
    );

    let fixture = Fixture::new();
    fixture.write_config(&base_config(&fixture.profile_home, &fixture.library, false));
    let dead = fixture.env.dead_bus_address();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "discovery",
        "ok\tdiscovery\tdisabled in config",
    );
    assert_doctor(
        &fixture,
        &[
            ("OCD_TEST_AVAHI_BUS_ADDRESS", dead.as_str()),
            ("OCD_TEST_LAN_INTERFACES", "none"),
        ],
        0,
        &expected,
    );
}

#[test]
fn doctor_fails_when_nvenc_is_not_in_the_cdi_spec() {
    let fixture = Fixture::new();
    let cuda_lib = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&fixture.cdi_run_spec, cdi_spec(&cuda_lib, None)).expect("write spec without nvenc");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "nvenc",
        &format!(
            "fail\tnvenc\tNVENC library libnvidia-encode.so is not listed in the NVIDIA CDI spec\tmake sure the NVIDIA CDI spec includes libnvidia-encode.so (regenerate it with: sudo nvidia-ctk cdi generate --output={})",
            fixture.cdi_run_spec.display()
        ),
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_warns_and_fails_on_low_disk_space() {
    let warn = (5 * GIB).to_string();
    let fixture = Fixture::new();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "disk_space",
        "warn\tdisk_space\tdata and library share one filesystem with 5.0 GiB free\tfree up disk space on the data/library filesystem (at least 10 GiB recommended, 2 GiB required)",
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_IMPORT_AVAILABLE_BYTES", warn.as_str())],
        0,
        &expected,
    );

    let fail = (GIB).to_string();
    let fixture = Fixture::new();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "disk_space",
        "fail\tdisk_space\tdata and library share one filesystem with 1.0 GiB free\tfree up disk space on the data/library filesystem (at least 10 GiB recommended, 2 GiB required)",
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_IMPORT_AVAILABLE_BYTES", fail.as_str())],
        1,
        &expected,
    );
}

#[test]
fn doctor_fails_when_the_user_service_is_missing_or_inactive() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing.service");
    let missing_text = missing.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "service",
        &format!(
            "fail\tservice\tuser service is not installed ({})\tinstall -Dm644 packaging/systemd/ocd.service ~/.config/systemd/user/ocd.service && systemctl --user daemon-reload && systemctl --user enable --now ocd.service",
            missing.display()
        ),
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_SYSTEMD_UNIT_PATH", missing_text.as_str())],
        1,
        &expected,
    );
    assert!(!fixture.systemctl_log.exists());

    let fixture = Fixture::new();
    fs::write(fixture.systemctl_control.join("stdout"), "inactive\n")
        .expect("write inactive stdout");
    fs::write(fixture.systemctl_control.join("exit"), "3\n").expect("write systemctl exit");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "service",
        "fail\tservice\tuser service is installed but not running (inactive)\tsystemctl --user enable --now ocd.service",
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_reads_two_part_driver_version_from_nvrm_line() {
    let fixture = Fixture::new();
    fs::write(
        &fixture.nvidia_file,
        "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  550.78  Release Build  (builder@host)\nGCC version: gcc version 13.2.1 20231110 (GCC)\n",
    )
    .expect("write two-part driver version");
    let cuda = fixture.env.temp.path().join("libcuda.so.550.78");
    let encode = fixture.env.temp.path().join("libnvidia-encode.so.550.78");
    fs::write(&encode, "").expect("write encode lib");
    fs::write(&fixture.cdi_run_spec, cdi_spec(&cuda, Some(&encode))).expect("write cdi spec");
    let lib32 = fixture.env.temp.path().join("libnvidia-glcore.so.550.78");
    fs::write(&lib32, "").expect("write lib32");
    let lib32_text = lib32.display().to_string();
    let old_encode = fixture.encode_lib.display().to_string();
    let new_encode = encode.display().to_string();
    let expected: Vec<String> = fixture
        .base_lines()
        .into_iter()
        .map(|line| {
            line.replace("620.85.02", "550.78")
                .replace(&old_encode, &new_encode)
        })
        .collect();
    assert!(expected
        .iter()
        .any(|line| line == "ok\tnvidia_driver\tloaded driver 550.78"));
    assert_doctor(
        &fixture,
        &[("OCD_LIB32_BINDS", lib32_text.as_str())],
        0,
        &expected,
    );
}

#[test]
fn doctor_sanitizes_multiline_toml_error_into_one_line() {
    let fixture = Fixture::new();
    fixture.write_config("[library]\nsteamapps = \n");
    let err = ocd::load_config(&fixture.config_path)
        .expect_err("invalid TOML")
        .to_string();
    assert!(
        err.chars().any(char::is_control),
        "TOML error should contain control characters: {err:?}"
    );
    let detail = sanitize_test(&err);
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "config",
        &format!(
            "fail\tconfig\t{detail}\tfix '{}' (see docs/CONFIG.md)",
            fixture.config_path.display()
        ),
    );
    for check in [
        "profiles",
        "library",
        "firewall_ports",
        "discovery",
        "disk_space",
    ] {
        set_check(
            &mut expected,
            check,
            &format!(
                "skip\t{check}\tconfig is not valid\tfix the config first and run: ocd doctor"
            ),
        );
    }
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_handles_a_closed_stdout_pipe_without_panicking() {
    let fixture = Fixture::new();
    let mut cmd = fixture.command(&[], &[]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn doctor");
    drop(child.stdout.take());
    let out = child.wait_with_output().expect("wait for doctor");
    assert_eq!(out.status.code(), Some(0));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("panicked"), "{err}");
    assert!(err.is_empty(), "{err}");
}

#[test]
fn doctor_reads_compact_and_indented_json_cdi_specs() {
    for pretty in [false, true] {
        let fixture = Fixture::new();
        let json_run = fixture.env.temp.path().join(if pretty {
            "cdi-json-pretty"
        } else {
            "cdi-json-compact"
        });
        fs::create_dir_all(&json_run).expect("create json cdi run dir");
        let json_spec = json_run.join("nvidia.json");
        let cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
        fs::write(
            &json_spec,
            json_cdi_spec(&cuda, &fixture.encode_lib, pretty),
        )
        .expect("write json cdi spec");
        let json_run_text = json_run.display().to_string();
        let mut expected = fixture.base_lines();
        set_check(
            &mut expected,
            "cdi",
            &format!(
                "ok\tcdi\tNVIDIA CDI spec matches driver 620.85.02 ({})",
                json_spec.display()
            ),
        );
        if !pretty {
            let stale = fixture.cdi_etc.join("nvidia-old.yaml");
            let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
            let old_encode = fixture
                .env
                .temp
                .path()
                .join("libnvidia-encode.so.620.70.06");
            fs::write(&stale, cdi_spec(&old_cuda, Some(&old_encode)))
                .expect("write stale etc spec");
            set_check(
                &mut expected,
                "stale_cdi",
                &format!(
                    "warn\tstale_cdi\tCDI spec '{}' names 620.70.06 but loaded driver is 620.85.02; it is overridden by the valid spec '{}' so Podman uses that one for now\tremove the stale file with: sudo rm {}",
                    stale.display(),
                    json_spec.display(),
                    stale.display()
                ),
            );
        }
        assert_doctor(
            &fixture,
            &[("OCD_TEST_CDI_RUN_DIR", json_run_text.as_str())],
            0,
            &expected,
        );
    }
}

#[test]
fn doctor_fails_when_two_cdi_specs_in_one_directory_define_all() {
    let fixture = Fixture::new();
    let second = fixture.cdi_run.join("nvidia2.yaml");
    let cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&second, cdi_spec(&cuda, Some(&fixture.encode_lib))).expect("write second spec");
    let first = fixture.cdi_run_spec.clone();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "cdi",
        &format!(
            "fail\tcdi\tCDI specs '{}' and '{}' both define nvidia.com/gpu=all in '{}'; Podman cannot resolve it\tremove one of them ('{}' or '{}') with: sudo rm '{}'",
            first.display(),
            second.display(),
            fixture.cdi_run.display(),
            first.display(),
            second.display(),
            second.display()
        ),
    );
    set_check(
        &mut expected,
        "stale_cdi",
        "skip\tstale_cdi\tthe effective CDI spec has a problem; see the cdi check\tfix the cdi check first",
    );
    set_check(
        &mut expected,
        "nvenc",
        "skip\tnvenc\tno valid NVIDIA CDI spec is available\tfix the cdi check first",
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_warns_on_a_stale_cdi_spec_for_other_devices_only() {
    let fixture = Fixture::new();
    let stale = fixture.cdi_etc.join("nvidia-old.yaml");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    let old_spec = cdi_spec(&old_cuda, Some(&old_encode)).replace("  - name: all\n", "");
    let old_spec = old_spec.replace("  - name: \"0\"", "  - name: GPU-old");
    fs::write(&stale, old_spec).expect("write stale other-device spec");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "stale_cdi",
        &format!(
            "warn\tstale_cdi\tCDI spec '{}' names 620.70.06 but loaded driver is 620.85.02; it does not define nvidia.com/gpu=all, so it does not affect the console\tremove the stale file with: sudo rm {}",
            stale.display(),
            stale.display()
        ),
    );
    assert_doctor(&fixture, &[], 0, &expected);
}

#[test]
fn doctor_reports_unreadable_or_invalid_cdi_specs() {
    let broken_detail = sanitize_test(
        &serde_json::from_str::<serde_json::Value>("{")
            .expect_err("invalid json")
            .to_string(),
    );
    for in_run in [false, true] {
        let fixture = Fixture::new();
        let dir = if in_run {
            fixture.cdi_run.clone()
        } else {
            fixture.cdi_etc.clone()
        };
        let broken = dir.join("other.json");
        fs::write(&broken, "{").expect("write broken json");
        let mut expected = fixture.base_lines();
        set_check(
            &mut expected,
            "stale_cdi",
            &format!(
                "warn\tstale_cdi\tinvalid CDI JSON in '{}': {broken_detail}\tfix or remove '{}'",
                broken.display(),
                broken.display()
            ),
        );
        assert_doctor(&fixture, &[], 0, &expected);
    }

    let fixture = Fixture::new();
    let empty_run = fixture.env.temp.path().join("empty-cdi-run");
    fs::create_dir_all(&empty_run).expect("create empty run dir");
    let broken = fixture.cdi_etc.join("broken.json");
    fs::write(&broken, "{").expect("write broken json");
    let empty_text = empty_run.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "cdi",
        &format!(
            "fail\tcdi\tinvalid CDI JSON in '{}': {broken_detail}\tfix or remove '{}'",
            broken.display(),
            broken.display()
        ),
    );
    set_check(
        &mut expected,
        "stale_cdi",
        "skip\tstale_cdi\tthe effective CDI spec has a problem; see the cdi check\tfix the cdi check first",
    );
    set_check(
        &mut expected,
        "nvenc",
        "skip\tnvenc\tno valid NVIDIA CDI spec is available\tfix the cdi check first",
    );
    assert_doctor_with(
        &fixture,
        &[],
        &[("OCD_TEST_CDI_RUN_DIR", empty_text.as_str())],
        1,
        &expected,
    );

    let fixture = Fixture::new();
    let unreadable = fixture.cdi_etc.join("secret.yaml");
    fs::write(&unreadable, cdi_spec(&fixture.encode_lib, None)).expect("write unreadable spec");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000))
        .expect("chmod unreadable spec");
    if fs::read_to_string(&unreadable).is_err() {
        let mut expected = fixture.base_lines();
        set_check(
            &mut expected,
            "stale_cdi",
            &format!(
                "warn\tstale_cdi\tcannot read CDI spec '{}': Permission denied (os error 13)\tfix or remove '{}'",
                unreadable.display(),
                unreadable.display()
            ),
        );
        assert_doctor(&fixture, &[], 0, &expected);
    }
}

#[test]
fn doctor_fails_when_uhid_is_not_readable_and_writable() {
    let fixture = Fixture::new();
    fs::set_permissions(&fixture.uhid, fs::Permissions::from_mode(0o000)).expect("chmod uhid 000");
    if fs::read_to_string(&fixture.uhid).is_err() {
        let mut expected = fixture.base_lines();
        set_check(
            &mut expected,
            "uhid",
            &format!(
                "fail\tuhid\tuhid device '{}' is not readable and writable by the current user\t{}",
                fixture.uhid.display(),
                INSTALL_UHID
            ),
        );
        assert_doctor(&fixture, &[], 1, &expected);
    }

    let fixture = Fixture::new();
    fs::write(&fixture.uhid_rule, SHIPPED_UHID_RULE).expect("write installed uhid rule");
    fs::set_permissions(&fixture.uhid, fs::Permissions::from_mode(0o000)).expect("chmod uhid 000");
    if fs::read_to_string(&fixture.uhid).is_ok() {
        return;
    }
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "uhid",
        &format!(
            "fail\tuhid\tuhid device '{}' is not readable and writable by the current user\t{}",
            fixture.uhid.display(),
            UHID_ALREADY_INSTALLED_FIX
        ),
    );
    assert_doctor(&fixture, &[], 1, &expected);
}

#[test]
fn doctor_distinguishes_podman_problems_from_missing_image() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-podman");
    let missing_text = missing.display().to_string();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "image",
        &format!(
            "fail\timage\tcannot run podman '{}'\tinstall podman or fix the podman binary, then try: ocd doctor",
            missing.display()
        ),
    );
    let out = fixture.run(&[("OCD_PODMAN", missing_text.as_str())]);
    assert!(!stdout(&out).contains("podman build"), "{}", stdout(&out));
    assert_doctor(
        &fixture,
        &[("OCD_PODMAN", missing_text.as_str())],
        1,
        &expected,
    );

    let fixture = Fixture::new();
    fixture.fake_podman.set("image.rc", "125");
    fixture
        .fake_podman
        .set("image.stderr", "storage broken\nsecond line\tbad\n");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "image",
        "fail\timage\tcannot use podman to check the container image (exit 125): storage broken second line bad\tcheck that podman works (for example: podman info) and try: ocd doctor",
    );
    let out = fixture.run(&[]);
    assert!(!stdout(&out).contains("podman build"), "{}", stdout(&out));
    assert_doctor(&fixture, &[], 1, &expected);

    let fixture = Fixture::new();
    fixture.fake_podman.set("image.sleep", "10");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "image",
        "fail\timage\tpodman timed out while checking the container image\tcheck whether podman is responsive (for example: podman info) and try: ocd doctor",
    );
    let started = Instant::now();
    let out = fixture.run(&[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")]);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!stdout(&out).contains("podman build"), "{}", stdout(&out));
    assert_doctor(
        &fixture,
        &[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
        1,
        &expected,
    );
}

#[test]
fn doctor_does_not_call_pacman_errors_missing_lib32() {
    let fixture = Fixture::new();
    let fake_dir = fixture.env.temp.path().join("fake-pacman");
    let control = fake_dir.join("control");
    fs::create_dir_all(&control).expect("create fake pacman control");
    let script = fake_dir.join("pacman");
    let tool_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-firewall-tool.sh");
    symlink(&tool_fixture, &script).expect("symlink fake pacman");
    fs::write(control.join("exit"), "1\n").expect("fake pacman exit");
    fs::write(control.join("stderr"), "pacman: database locked\n").expect("fake pacman stderr");
    let path = format!("{}:/usr/bin:/bin", fake_dir.display());
    let path_text = path.as_str();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "lib32",
        "fail\tlib32\tcannot check 32-bit NVIDIA libraries: pacman failed (exit 1): pacman: database locked\tcheck that pacman works (for example: pacman -Q lib32-nvidia-utils) and try: ocd doctor",
    );
    let out = fixture.run_with(&["OCD_LIB32_BINDS"], &[("PATH", path_text)]);
    assert!(!stdout(&out).contains("not installed"), "{}", stdout(&out));
    assert_doctor_with(
        &fixture,
        &["OCD_LIB32_BINDS"],
        &[("PATH", path_text)],
        1,
        &expected,
    );

    let fixture = Fixture::new();
    let fake_dir = fixture.env.temp.path().join("fake-pacman-timeout");
    let control = fake_dir.join("control");
    fs::create_dir_all(&control).expect("create fake pacman control");
    let script = fake_dir.join("pacman");
    symlink(&tool_fixture, &script).expect("symlink fake pacman");
    fs::write(control.join("sleep"), "10\n").expect("fake pacman sleep");
    let path = format!("{}:/usr/bin:/bin", fake_dir.display());
    let path_text = path.as_str();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "lib32",
        "fail\tlib32\tcannot check 32-bit NVIDIA libraries: pacman timed out after 150ms\tcheck that pacman works (for example: pacman -Q lib32-nvidia-utils) and try: ocd doctor",
    );
    let started = Instant::now();
    let out = fixture.run_with(
        &["OCD_LIB32_BINDS"],
        &[("PATH", path_text), ("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!stdout(&out).contains("not installed"), "{}", stdout(&out));
    assert_doctor_with(
        &fixture,
        &["OCD_LIB32_BINDS"],
        &[("PATH", path_text), ("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
        1,
        &expected,
    );
}

#[test]
fn doctor_reports_a_missing_lib32_package_from_pacman() {
    let fixture = Fixture::new();
    let fake_dir = fixture.env.temp.path().join("fake-pacman-missing");
    let control = fake_dir.join("control");
    fs::create_dir_all(&control).expect("create fake pacman control");
    let script = fake_dir.join("pacman");
    let tool_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-firewall-tool.sh");
    symlink(&tool_fixture, &script).expect("symlink fake pacman");
    fs::write(control.join("exit"), "1\n").expect("fake pacman exit");
    fs::write(
        control.join("stderr"),
        "error: package 'lib32-nvidia-utils' was not found\n",
    )
    .expect("fake pacman missing stderr");
    fs::write(control.join("require-lc-all-c"), "").expect("require LC_ALL=C");
    let path = format!("{}:/usr/bin:/bin", fake_dir.display());
    let path_text = path.as_str();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "lib32",
        "fail\tlib32\t32-bit NVIDIA libraries are not installed\tinstall them with: sudo pacman -S lib32-nvidia-utils",
    );
    let out = fixture.run_with(&["OCD_LIB32_BINDS"], &[("PATH", path_text)]);
    assert!(!stdout(&out).contains("cannot check"), "{}", stdout(&out));
    assert_doctor_with(
        &fixture,
        &["OCD_LIB32_BINDS"],
        &[("PATH", path_text)],
        1,
        &expected,
    );
}

#[test]
fn doctor_falls_back_to_home_for_unit_when_xdg_config_home_is_empty_or_relative() {
    let fixture = Fixture::new();
    let home_config = fixture.env.home.join(".config/open-console/config.toml");
    fs::create_dir_all(home_config.parent().unwrap()).expect("create home config dir");
    fs::write(
        &home_config,
        base_config(&fixture.profile_home, &fixture.library, true),
    )
    .expect("write home config");
    let home_unit = fixture.env.home.join(".config/systemd/user/ocd.service");
    fs::create_dir_all(home_unit.parent().unwrap()).expect("create home unit dir");
    fs::write(&home_unit, "[Unit]\nDescription=ocd\n").expect("write home unit");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "config",
        &format!("ok\tconfig\tvalid ({})", home_config.display()),
    );
    set_check(
        &mut expected,
        "service",
        &format!(
            "ok\tservice\tinstalled and active ({})",
            home_unit.display()
        ),
    );
    for xdg in ["", "relative/config"] {
        assert_doctor_with(
            &fixture,
            &["OCD_TEST_SYSTEMD_UNIT_PATH"],
            &[("XDG_CONFIG_HOME", xdg)],
            0,
            &expected,
        );
    }
}

#[test]
fn doctor_resolves_the_user_once_with_a_slow_id_command() {
    let fixture = Fixture::new();
    let id_dir = fixture.env.temp.path().join("slow-id");
    fs::create_dir_all(&id_dir).expect("create fake id dir");
    let fixture_id = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-id.sh");
    symlink(&fixture_id, id_dir.join("id")).expect("symlink fake id");
    fs::write(id_dir.join("id-values"), "tester\n4242\n7777\n").expect("write id values");
    fs::write(id_dir.join("id-sleep"), "0.25\n").expect("write id sleep");
    fs::write(id_dir.join("id-count"), "").expect("create id count");
    let passwd = fixture.env.temp.path().join("empty-passwd");
    fs::write(&passwd, "").expect("write empty passwd");
    let id_path = id_dir.join("id").display().to_string();
    let passwd_path = passwd.display().to_string();
    let expected = fixture.base_lines();
    let started = Instant::now();
    assert_doctor_with(
        &fixture,
        &[],
        &[
            ("OCD_ID_COMMAND", id_path.as_str()),
            ("OCD_PASSWD_FILE", passwd_path.as_str()),
        ],
        0,
        &expected,
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "doctor took {:?}",
        started.elapsed()
    );
    let count = fs::read_to_string(id_dir.join("id-count"))
        .expect("read id count")
        .lines()
        .count();
    assert_eq!(count, 3, "id should be called once (3 flags)");
}

#[test]
fn doctor_checks_service_outside_user_config_and_reports_check_errors() {
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-user.service");
    let system_unit = fixture.env.temp.path().join("system/ocd.service");
    if let Some(parent) = system_unit.parent() {
        fs::create_dir_all(parent).expect("create system unit dir");
    }
    fs::write(&system_unit, "[Unit]\nDescription=ocd\n").expect("write system unit");
    let list = format!("{}:{}", missing.display(), system_unit.display());
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "service",
        &format!(
            "ok\tservice\tinstalled and active ({})",
            system_unit.display()
        ),
    );
    assert_doctor(
        &fixture,
        &[("OCD_TEST_SYSTEMD_UNIT_PATH", list.as_str())],
        0,
        &expected,
    );

    let fixture = Fixture::new();
    fs::write(fixture.systemctl_control.join("stdout"), "").expect("empty systemctl stdout");
    fs::write(
        fixture.systemctl_control.join("stderr"),
        "Failed to connect to bus: No such file or directory\n",
    )
    .expect("systemctl stderr");
    fs::write(fixture.systemctl_control.join("exit"), "1\n").expect("systemctl exit");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "service",
        "warn\tservice\tcannot check the user service: Failed to connect to bus: No such file or directory\tcheck it with: systemctl --user is-active ocd.service",
    );
    let out = fixture.run(&[]);
    assert!(
        !stdout(&out).contains("user service is installed but not running"),
        "{}",
        stdout(&out)
    );
    assert!(!stdout(&out).contains("Some("), "{}", stdout(&out));
    assert_doctor(&fixture, &[], 0, &expected);
}

#[test]
fn doctor_bounds_a_wedged_daemon_and_requires_a_status_answer() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.env.runtime_dir()).expect("create runtime dir");
    let listener = UnixListener::bind(fixture.env.admin_socket()).expect("bind daemon socket");
    let (done_tx, done_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept doctor probe");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let _ = done_rx.recv();
    });
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "daemon",
        "warn\tdaemon\tcannot check daemon: timed out after 150ms\tcheck the daemon with: ocd status",
    );
    let started = Instant::now();
    assert_doctor(
        &fixture,
        &[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
        0,
        &expected,
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    let _ = done_tx.send(());
    handle.join().expect("join daemon server");
}

#[test]
fn doctor_bounds_firewall_ports_and_stops_after_first_timeout() {
    let fixture = Fixture::new();
    fixture.write_config(&two_console_config(&fixture.profile_home, &fixture.library));
    fs::write(
        fixture.env.fake_firewall_helper.control.join("sleep"),
        "10\n",
    )
    .expect("slow firewall helper");
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "firewall_ports",
        "fail\tfirewall_ports\tconsole 1 firewall status timed out after 150ms; console 2 firewall status not checked after timeout\tocd console firewall 1 status",
    );
    let started = Instant::now();
    let out = fixture.run(&[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")]);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(fixture.env.fake_firewall_helper.invocations().len(), 1);
    assert!(stdout(&out).contains("console 2 firewall status not checked"));
    assert_doctor(
        &fixture,
        &[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
        1,
        &expected,
    );
}

#[test]
fn doctor_reports_a_running_daemon_after_a_status_request() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.env.runtime_dir()).expect("create runtime dir");
    let listener = UnixListener::bind(fixture.env.admin_socket()).expect("bind daemon socket");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept doctor status request");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .expect("write status response");
    });
    let mut expected = fixture.base_lines();
    set_check(&mut expected, "daemon", "ok\tdaemon\trunning");
    assert_doctor(&fixture, &[], 0, &expected);
    handle.join().expect("join daemon server");
}

#[test]
fn doctor_reads_yaml_cdi_edge_cases_and_reports_syntax_errors() {
    let f = Fixture::new();
    let cuda = f.env.temp.path().join("libcuda.so.620.85.02");
    let encode = f.encode_lib.display().to_string();
    let yaml = format!("kind: nvidia.com/gpu # kind\ncdiVersion: \"0.6.0\"\ncontainerEdits:\n  mounts:\n    - hostPath: \"{}\"\n      containerPath: /usr/lib/libcuda.so\ndevices:\n- containerEdits:\n    mounts:\n      - {{hostPath: '{}', containerPath: /wrong}}\n  name: \"all\" # name\n", cuda.display(), encode);
    fs::write(&f.cdi_run_spec, yaml).unwrap();
    assert_doctor(&f, &[], 0, &f.base_lines());
    let f = Fixture::new();
    let empty_run = f.env.temp.path().join("empty-cdi-run");
    fs::create_dir_all(&empty_run).unwrap();
    let broken = f.cdi_etc.join("broken.yaml");
    fs::write(&broken, "kind: nvidia.com/gpu\ndevices: [unclosed\n").unwrap();
    let empty_text = empty_run.display().to_string();
    let out = f.run_with(&[], &[("OCD_TEST_CDI_RUN_DIR", empty_text.as_str())]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    let line = text.lines().find(|l| l.starts_with("fail\tcdi\t")).unwrap();
    let prefix = format!("fail\tcdi\tinvalid CDI YAML in '{}':", broken.display());
    assert!(line.starts_with(&prefix), "{line}");
    assert_eq!(line.split('\t').count(), 4);
    assert_eq!(stderr(&out), "ocd: doctor found 1 failing check\n");
}

#[test]
fn doctor_warns_on_cdi_specs_that_parse_but_are_not_valid_cdi() {
    let cases = [
        ("empty.yaml", ""),
        ("comments.yaml", "# only a comment\n"),
        ("null.yaml", "null\n"),
        ("object.yaml", "{}\n"),
        ("scalar.yaml", "hello\n"),
        ("no-kind.yaml", "devices: []\n"),
    ];
    for (name, content) in cases {
        let fixture = Fixture::new();
        let bad = fixture.cdi_etc.join(name);
        fs::write(&bad, content).expect("write invalid cdi shape");
        let out = fixture.run(&[]);
        assert_eq!(out.status.code(), Some(0), "case {name}: {}", stderr(&out));
        let text = stdout(&out);
        let line = text
            .lines()
            .find(|line| line.starts_with("warn\tstale_cdi\t"))
            .unwrap_or_else(|| panic!("case {name}: no warning line:\n{text}"));
        assert!(
            line.contains(&bad.display().to_string()),
            "case {name}: {line}"
        );
        assert_eq!(line.split('\t').count(), 4, "case {name}: {line:?}");
        assert!(
            line.ends_with(&format!("\tfix or remove '{}'", bad.display())),
            "case {name}: {line}"
        );
        assert!(
            text.lines().any(|entry| entry.starts_with("ok\tcdi\t")),
            "case {name}: cdi should be ok:\n{text}"
        );
        assert_eq!(stderr(&out), "", "case {name}");
    }

    let fixture = Fixture::new();
    fs::write(
        fixture.cdi_etc.join("other-vendor.yaml"),
        "kind: example.com/other\ndevices: []\n",
    )
    .expect("write other vendor spec");
    let expected = fixture.base_lines();
    assert_doctor(&fixture, &[], 0, &expected);

    let fixture = Fixture::new();
    let empty_run = fixture.env.temp.path().join("empty-cdi-run");
    fs::create_dir_all(&empty_run).expect("create empty cdi run dir");
    let bad = fixture.cdi_etc.join("bad.yaml");
    fs::write(&bad, "{}\n").expect("write bad cdi");
    let empty_text = empty_run.display().to_string();
    let out = fixture.run_with(&[], &[("OCD_TEST_CDI_RUN_DIR", empty_text.as_str())]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    let line = text
        .lines()
        .find(|line| line.starts_with("fail\tcdi\t"))
        .expect("cdi failure line");
    assert!(line.contains(&bad.display().to_string()), "{line}");
    assert_eq!(line.split('\t').count(), 4, "{line:?}");
    assert_eq!(stderr(&out), "ocd: doctor found 1 failing check\n");
}

#[test]
fn doctor_reports_a_lib32_file_missing_when_pacman_lists_it() {
    let fixture = Fixture::new();
    let fake_dir = fixture.env.temp.path().join("fake-pacman-missing-file");
    let control = fake_dir.join("control");
    fs::create_dir_all(&control).expect("create fake pacman control");
    let script = fake_dir.join("pacman");
    let tool_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-firewall-tool.sh");
    symlink(&tool_fixture, &script).expect("symlink fake pacman");
    fs::write(
        control.join("stdout"),
        "/usr/lib32/oc-doctor-does-not-exist.so.620.85.02\n",
    )
    .expect("fake pacman stdout");
    fs::write(control.join("require-lc-all-c"), "").expect("require LC_ALL=C");
    let path = format!("{}:/usr/bin:/bin", fake_dir.display());
    let path_text = path.as_str();
    let mut expected = fixture.base_lines();
    set_check(
        &mut expected,
        "lib32",
        "fail\tlib32\t32-bit NVIDIA library file is missing: '/usr/lib32/oc-doctor-does-not-exist.so.620.85.02'\tinstall them with: sudo pacman -S lib32-nvidia-utils",
    );
    let out = fixture.run_with(&["OCD_LIB32_BINDS"], &[("PATH", path_text)]);
    assert!(!stdout(&out).contains("not installed"), "{}", stdout(&out));
    assert_doctor_with(
        &fixture,
        &["OCD_LIB32_BINDS"],
        &[("PATH", path_text)],
        1,
        &expected,
    );
}

#[test]
fn doctor_json_lists_exact_commands_for_every_check_with_a_fix() {
    // Healthy host: no check carries commands.
    let fixture = Fixture::new();
    let out = fixture.run_json_with(&[], &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("json");
    for check in value["checks"].as_array().expect("checks") {
        if check["id"] == "daemon" {
            assert_eq!(check["status"], "warn");
            assert_eq!(
                check["commands"],
                serde_json::json!(["systemctl --user start ocd.service"])
            );
        } else if check["status"] == "ok" {
            assert_eq!(check["commands"], serde_json::json!([]));
        }
    }

    // config + checks skipped by an invalid config.
    let fixture = Fixture::new();
    fixture.write_config("[library]\nsteamapps = \"relative/path\"\n");
    assert_commands(&fixture, &[], &[], "config", &[]);
    for id in [
        "profiles",
        "library",
        "firewall_ports",
        "discovery",
        "disk_space",
    ] {
        assert_commands(&fixture, &[], &[], id, &["ocd doctor"]);
    }

    // profiles (missing home) and library (missing directory): prose only.
    let fixture = Fixture::new();
    fs::remove_dir_all(&fixture.profile_home).expect("remove profile home");
    assert_commands(&fixture, &[], &[], "profiles", &[]);
    let fixture = Fixture::new();
    fs::remove_dir_all(&fixture.library).expect("remove library");
    assert_commands(&fixture, &[], &[], "library", &[]);

    // image: rebuild, podman info example, missing podman, timeout.
    let fixture = Fixture::new();
    fixture.fake_podman.set("image.rc", "1");
    assert_commands(
        &fixture,
        &[],
        &[],
        "image",
        &["podman build -t localhost/open-console:dev -f images/console/Containerfile ."],
    );
    let fixture = Fixture::new();
    fixture.fake_podman.set("image.rc", "125");
    fixture.fake_podman.set("image.stderr", "storage broken\n");
    assert_commands(&fixture, &[], &[], "image", &["podman info", "ocd doctor"]);
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-podman");
    let missing_text = missing.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_PODMAN", missing_text.as_str())],
        "image",
        &["ocd doctor"],
    );
    let fixture = Fixture::new();
    fixture.fake_podman.set("image.sleep", "10");
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
        "image",
        &["podman info", "ocd doctor"],
    );

    // nvidia_driver and dependent skips.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("no-nvidia-version");
    let missing_text = missing.display().to_string();
    let extra = [("OCD_TEST_NVIDIA_VERSION_FILE", missing_text.as_str())];
    assert_commands(
        &fixture,
        &[],
        &extra,
        "nvidia_driver",
        &["sudo modprobe nvidia"],
    );
    for id in ["cdi", "stale_cdi", "lib32", "nvenc"] {
        assert_commands(&fixture, &[], &extra, id, &[]);
    }

    // cdi: stale effective spec, missing spec, broken spec, and conflicting alternatives.
    let fixture = Fixture::new();
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(
        &fixture.cdi_run_spec,
        cdi_spec(&old_cuda, Some(&old_encode)),
    )
    .expect("write old cdi spec");
    assert_commands(
        &fixture,
        &[],
        &[],
        "cdi",
        &[&format!(
            "sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display()
        )],
    );
    let fixture = Fixture::new();
    let empty_etc = fixture.env.temp.path().join("empty-cdi-etc");
    let empty_run = fixture.env.temp.path().join("empty-cdi-run");
    fs::create_dir_all(&empty_etc).expect("create empty etc");
    fs::create_dir_all(&empty_run).expect("create empty run");
    let etc_text = empty_etc.display().to_string();
    let run_text = empty_run.display().to_string();
    let extra = [
        ("OCD_TEST_CDI_ETC_DIR", etc_text.as_str()),
        ("OCD_TEST_CDI_RUN_DIR", run_text.as_str()),
    ];
    assert_commands(&fixture, &[], &extra, "cdi", &[GENERATE_CDI]);
    let fixture = Fixture::new();
    let broken = fixture.cdi_etc.join("broken.json");
    fs::write(&broken, "{").expect("write broken cdi");
    let empty_run = fixture.env.temp.path().join("empty-cdi-run-2");
    fs::create_dir_all(&empty_run).expect("create empty run");
    let empty_run_text = empty_run.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_CDI_RUN_DIR", empty_run_text.as_str())],
        "cdi",
        &[],
    );
    let fixture = Fixture::new();
    let second = fixture.cdi_run.join("nvidia2.yaml");
    let cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&second, cdi_spec(&cuda, Some(&fixture.encode_lib))).expect("write second cdi");
    assert_commands(&fixture, &[], &[], "cdi", &[]);

    // stale_cdi: stale file, duplicate file, other-device stale file, invalid spec.
    let fixture = Fixture::new();
    let stale = fixture.cdi_etc.join("nvidia.yaml");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(&stale, cdi_spec(&old_cuda, Some(&old_encode))).expect("write stale spec");
    assert_commands(
        &fixture,
        &[],
        &[],
        "stale_cdi",
        &[&format!("sudo rm {}", stale.display())],
    );
    let fixture = Fixture::new();
    let duplicate = fixture.cdi_etc.join("nvidia-duplicate.yaml");
    let cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&duplicate, cdi_spec(&cuda, Some(&fixture.encode_lib))).expect("write duplicate");
    assert_commands(
        &fixture,
        &[],
        &[],
        "stale_cdi",
        &[&format!("sudo rm {}", duplicate.display())],
    );
    let fixture = Fixture::new();
    let other = fixture.cdi_etc.join("nvidia-old.yaml");
    let old_spec = cdi_spec(&old_cuda, Some(&old_encode)).replace("  - name: all\n", "");
    let old_spec = old_spec.replace("  - name: \"0\"", "  - name: GPU-old");
    fs::write(&other, old_spec).expect("write other-device spec");
    assert_commands(
        &fixture,
        &[],
        &[],
        "stale_cdi",
        &[&format!("sudo rm {}", other.display())],
    );
    let fixture = Fixture::new();
    fs::write(fixture.cdi_etc.join("broken.json"), "{").expect("write broken cdi");
    assert_commands(&fixture, &[], &[], "stale_cdi", &[]);

    // lib32: missing package, version mismatch, unknown version warning.
    let fixture = Fixture::new();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_LIB32_BINDS", "")],
        "lib32",
        &["sudo pacman -S lib32-nvidia-utils"],
    );
    let fixture = Fixture::new();
    let old_dir = fixture.env.temp.path().join("lib32-old");
    fs::create_dir_all(&old_dir).expect("create old lib32 dir");
    let old = old_dir.join("libnvidia-glcore.so.620.70.06");
    fs::write(&old, "").expect("write old lib32");
    let old_text = old.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_LIB32_BINDS", old_text.as_str())],
        "lib32",
        &["sudo pacman -Syu lib32-nvidia-utils"],
    );
    let fixture = Fixture::new();
    let no_version = fixture.env.temp.path().join("libnvidia-glcore.so");
    fs::write(&no_version, "").expect("write unversioned lib32");
    let no_version_text = no_version.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_LIB32_BINDS", no_version_text.as_str())],
        "lib32",
        &["sudo pacman -Syu lib32-nvidia-utils"],
    );

    // gamepad groups and subgid: prose only.
    let fixture = Fixture::new();
    let mut groups = String::new();
    for n in [1u32, 2, 4, 5, 6, 7, 8] {
        groups.push_str(&format!("oc-console-{n}:x:{}:\n", 102009 + n));
    }
    fs::write(&fixture.group_file, groups).expect("write partial groups");
    assert_commands(&fixture, &[], &[], "gamepad_groups", &[]);
    assert_commands(&fixture, &[], &[], "gamepad_subgid", &[]);
    let fixture = Fixture::new();
    fs::write(&fixture.subgid_file, "other:100000:65536\n").expect("write bad subgid");
    assert_commands(&fixture, &[], &[], "gamepad_subgid", &[]);

    // uhid: modprobe example, install rule, already-installed rerun.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-uhid");
    let missing_text = missing.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_UHID", missing_text.as_str())],
        "uhid",
        &["sudo modprobe uhid"],
    );
    let fixture = Fixture::new();
    fs::set_permissions(&fixture.uhid, fs::Permissions::from_mode(0o000)).expect("chmod uhid");
    if fs::read_to_string(&fixture.uhid).is_err() {
        assert_commands(&fixture, &[], &[], "uhid", &[INSTALL_UHID]);
        let fixture = Fixture::new();
        fs::write(&fixture.uhid_rule, SHIPPED_UHID_RULE).expect("write installed uhid rule");
        fs::set_permissions(&fixture.uhid, fs::Permissions::from_mode(0o000)).expect("chmod uhid");
        assert_commands(&fixture, &[], &[], "uhid", &["ocd doctor"]);
    }

    // udev_rule.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing.rules");
    let missing_text = missing.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_UDEV_RULE_PATH", missing_text.as_str())],
        "udev_rule",
        &[INSTALL_UDEV],
    );

    // firewall_helper and firewall_policy.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-helper");
    let missing_text = missing.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_FIREWALL_HELPER", missing_text.as_str())],
        "firewall_helper",
        &[INSTALL_FIREWALL],
    );
    assert_commands(
        &fixture,
        &[],
        &[("OCD_FIREWALL_HELPER", missing_text.as_str())],
        "firewall_ports",
        &[],
    );
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-policy");
    let missing_text = missing.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_POLKIT_POLICY_PATH", missing_text.as_str())],
        "firewall_policy",
        &[INSTALL_POLICY],
    );

    // firewall_ports: open command, status check, two consoles.
    let fixture = Fixture::new();
    fixture
        .env
        .fake_firewall_helper
        .set_stdout("console\t1\nbackend\tufw\nstate\tclosed\n");
    assert_commands(
        &fixture,
        &[],
        &[],
        "firewall_ports",
        &["ocd console firewall 1 open"],
    );
    let fixture = Fixture::new();
    fixture
        .env
        .fake_firewall_helper
        .set_stderr("oc-firewall: status requires root\n");
    fixture.env.fake_firewall_helper.set_exit(6);
    assert_commands(
        &fixture,
        &[],
        &[],
        "firewall_ports",
        &["ocd console firewall 1 status"],
    );
    let fixture = Fixture::new();
    fixture.write_config(&two_console_config(&fixture.profile_home, &fixture.library));
    fixture
        .env
        .fake_firewall_helper
        .set_stdout("console\t1\nbackend\tufw\nstate\tclosed\n");
    assert_commands(
        &fixture,
        &[],
        &[],
        "firewall_ports",
        &["ocd console firewall 1 open", "ocd console firewall 2 open"],
    );

    // discovery: no LAN (prose) and Avahi start command.
    let fixture = Fixture::new();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_LAN_INTERFACES", "none")],
        "discovery",
        &[],
    );
    let fixture = Fixture::new();
    let dead = fixture.env.dead_bus_address();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_AVAHI_BUS_ADDRESS", dead.as_str())],
        "discovery",
        &["sudo systemctl enable --now avahi-daemon"],
    );

    // nvenc: missing library listing and missing file target the effective spec.
    let fixture = Fixture::new();
    let cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&fixture.cdi_run_spec, cdi_spec(&cuda, None)).expect("write spec without nvenc");
    assert_commands(
        &fixture,
        &[],
        &[],
        "nvenc",
        &[&format!(
            "sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display()
        )],
    );
    let fixture = Fixture::new();
    fs::remove_file(&fixture.encode_lib).expect("remove encode lib");
    assert_commands(
        &fixture,
        &[],
        &[],
        "nvenc",
        &[&format!(
            "sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display()
        )],
    );

    // disk_space: prose only.
    let fixture = Fixture::new();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_IMPORT_AVAILABLE_BYTES", "1073741824")],
        "disk_space",
        &[],
    );

    // service: install command, enable command, is-active check.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing.service");
    let missing_text = missing.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_SYSTEMD_UNIT_PATH", missing_text.as_str())],
        "service",
        &["install -Dm644 packaging/systemd/ocd.service ~/.config/systemd/user/ocd.service && systemctl --user daemon-reload && systemctl --user enable --now ocd.service"],
    );
    let fixture = Fixture::new();
    fs::write(fixture.systemctl_control.join("stdout"), "inactive\n").expect("inactive stdout");
    fs::write(fixture.systemctl_control.join("exit"), "3\n").expect("exit 3");
    assert_commands(
        &fixture,
        &[],
        &[],
        "service",
        &["systemctl --user enable --now ocd.service"],
    );
    let fixture = Fixture::new();
    fs::write(fixture.systemctl_control.join("stdout"), "").expect("empty stdout");
    fs::write(
        fixture.systemctl_control.join("stderr"),
        "Failed to connect to bus\n",
    )
    .expect("bus stderr");
    fs::write(fixture.systemctl_control.join("exit"), "1\n").expect("exit 1");
    assert_commands(
        &fixture,
        &[],
        &[],
        "service",
        &["systemctl --user is-active ocd.service"],
    );

    // daemon: wedged probe check command.
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.env.runtime_dir()).expect("create runtime dir");
    let listener = UnixListener::bind(fixture.env.admin_socket()).expect("bind daemon socket");
    let (done_tx, done_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept doctor probe");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let _ = done_rx.recv();
    });
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_DOCTOR_TIMEOUT_MS", "150")],
        "daemon",
        &["ocd status"],
    );
    let _ = done_tx.send(());
    handle.join().expect("join daemon server");
}

fn assert_json_matches_human(fixture: &Fixture, unset: &[&str], extra: &[(&str, &str)]) {
    let human = fixture.run_with(unset, extra);
    let json_out = fixture.run_json_with(unset, extra);
    assert_eq!(
        json_out.status.code(),
        human.status.code(),
        "json exit code differs"
    );
    assert_eq!(stderr(&json_out), stderr(&human), "json stderr differs");
    let value: serde_json::Value = serde_json::from_str(&stdout(&json_out))
        .unwrap_or_else(|err| panic!("doctor --json invalid JSON: {err}\n{}", stdout(&json_out)));
    assert_eq!(value["version"], 1);
    let checks = value["checks"].as_array().expect("checks array");
    let human_text = stdout(&human);
    let lines: Vec<&str> = human_text.lines().collect();
    assert_eq!(checks.len(), lines.len(), "json check count differs");
    for (check, line) in checks.iter().zip(lines.iter()) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(check["status"], fields[0]);
        assert_eq!(check["id"], fields[1]);
        assert_eq!(check["found"], fields[2]);
        if fields.len() == 4 {
            assert_eq!(check["fix"], fields[3]);
        } else {
            assert!(check["fix"].is_null(), "ok check fix must be null: {check}");
        }
        let commands = check["commands"].as_array().expect("commands array");
        assert!(commands.iter().all(|item| item.is_string()));
        if fields[0] == "ok" {
            assert!(
                commands.is_empty(),
                "ok check must have no commands: {check}"
            );
        }
    }
}

#[test]
fn doctor_json_matches_human_lines_exit_code_and_stderr() {
    let fixture = Fixture::new();
    assert_json_matches_human(&fixture, &[], &[]);

    let fixture = Fixture::new();
    fixture.write_config("[library]\nsteamapps = \"relative/path\"\n");
    assert_json_matches_human(&fixture, &[], &[]);

    let fixture = Fixture::new();
    assert_json_matches_human(&fixture, &[], &[("OCD_LIB32_BINDS", "")]);
}

#[test]
fn doctor_json_quotes_paths_with_spaces_and_quotes_for_bash_and_fish() {
    let fixture = Fixture::new();
    let dir = fixture.env.temp.path().join("cdi etc");
    fs::create_dir_all(&dir).expect("create dir with space");
    let stale = dir.join("nvi'sold.yaml");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(&stale, cdi_spec(&old_cuda, Some(&old_encode))).expect("write stale spec");
    let dir_text = dir.display().to_string();
    assert_commands(
        &fixture,
        &[],
        &[("OCD_TEST_CDI_ETC_DIR", dir_text.as_str())],
        "stale_cdi",
        &[&format!(
            "sudo rm '{}'",
            stale.display().to_string().replace('\'', "'\\''")
        )],
    );
}

fn json_check(
    fixture: &Fixture,
    unset: &[&str],
    extra: &[(&str, &str)],
    id: &str,
) -> serde_json::Value {
    let out = fixture.run_json_with(unset, extra);
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap_or_else(|err| {
        panic!(
            "invalid doctor --json for {id}: {err}\nstdout:\n{}\nstderr:\n{}",
            stdout(&out),
            stderr(&out)
        )
    });
    value["checks"]
        .as_array()
        .expect("checks array")
        .iter()
        .find(|check| check["id"] == id)
        .unwrap_or_else(|| panic!("missing check {id}"))
        .clone()
}

fn json_action(
    fixture: &Fixture,
    unset: &[&str],
    extra: &[(&str, &str)],
    id: &str,
) -> serde_json::Value {
    let check = json_check(fixture, unset, extra, id);
    check
        .get("action")
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

#[test]
fn doctor_json_exposes_structured_actions_only_for_supported_fixes() {
    // Healthy host: only the stopped fake daemon carries an action; ok checks do not.
    let fixture = Fixture::new();
    let out = fixture.run_json_with(&[], &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("json");
    for check in value["checks"].as_array().expect("checks") {
        if check["status"] == "ok" {
            assert!(
                check.get("action").is_none(),
                "ok check must not carry an action: {check}"
            );
        }
    }
    assert_eq!(
        json_action(&fixture, &[], &[], "daemon"),
        serde_json::json!({"id": "service_start"})
    );
    assert_eq!(
        json_commands(&fixture, &[], &[], "daemon"),
        vec!["systemctl --user start ocd.service"]
    );

    // Invalid config: skipped checks have no action.
    let fixture = Fixture::new();
    fixture.write_config("[library]\nsteamapps = \"relative/path\"\n");
    for id in [
        "config",
        "profiles",
        "library",
        "firewall_ports",
        "discovery",
        "disk_space",
    ] {
        assert!(
            json_action(&fixture, &[], &[], id).is_null(),
            "{id} must not carry an action"
        );
    }

    // Firewall: root needed -> check action with every console; closed -> open action.
    let fixture = Fixture::new();
    fixture.write_config(&two_console_config(&fixture.profile_home, &fixture.library));
    fixture
        .env
        .fake_firewall_helper
        .set_stderr("oc-firewall: status requires root\n");
    fixture.env.fake_firewall_helper.set_exit(6);
    assert_eq!(
        json_action(&fixture, &[], &[], "firewall_ports"),
        serde_json::json!({"id": "firewall_check", "consoles": [1, 2]})
    );
    assert_commands(
        &fixture,
        &[],
        &[],
        "firewall_ports",
        &[
            "ocd console firewall 1 status",
            "ocd console firewall 2 status",
        ],
    );

    let fixture = Fixture::new();
    fixture.write_config(&two_console_config(&fixture.profile_home, &fixture.library));
    fixture
        .env
        .fake_firewall_helper
        .set_stdout("console\t1\nbackend\tufw\nstate\tclosed\n");
    assert_eq!(
        json_action(&fixture, &[], &[], "firewall_ports"),
        serde_json::json!({"id": "firewall_open", "consoles": [1, 2]})
    );

    // NVIDIA driver fix -> modprobe action; command unchanged.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("no-nvidia-version");
    let missing_text = missing.display().to_string();
    let extra = [("OCD_TEST_NVIDIA_VERSION_FILE", missing_text.as_str())];
    assert_eq!(
        json_action(&fixture, &[], &extra, "nvidia_driver"),
        serde_json::json!({"id": "modprobe_nvidia"})
    );
    assert_commands(
        &fixture,
        &[],
        &extra,
        "nvidia_driver",
        &["sudo modprobe nvidia"],
    );

    // uhid missing module -> modprobe action; installing a rule file keeps its command only.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-uhid");
    let missing_text = missing.display().to_string();
    assert_eq!(
        json_action(
            &fixture,
            &[],
            &[("OCD_UHID", missing_text.as_str())],
            "uhid"
        ),
        serde_json::json!({"id": "modprobe_uhid"})
    );
    let fixture = Fixture::new();
    fs::set_permissions(&fixture.uhid, fs::Permissions::from_mode(0o000)).expect("chmod uhid");
    if fs::read_to_string(&fixture.uhid).is_err() {
        assert!(
            json_action(&fixture, &[], &[], "uhid").is_null(),
            "installing the uhid rule keeps its command, not an action"
        );
        assert_commands(&fixture, &[], &[], "uhid", &[INSTALL_UHID]);
    }

    // CDI: missing spec action has no path in the JSON; the shell maps the id
    // to the fixed literal /etc/cdi/nvidia.yaml. A stale effective spec or
    // nvenc spec outside the fixed literal names keeps only its command.
    let fixture = Fixture::new();
    let empty_etc = fixture.env.temp.path().join("empty-action-cdi-etc");
    let empty_run = fixture.env.temp.path().join("empty-action-cdi-run");
    fs::create_dir_all(&empty_etc).expect("create empty etc");
    fs::create_dir_all(&empty_run).expect("create empty run");
    let etc_text = empty_etc.display().to_string();
    let run_text = empty_run.display().to_string();
    let extra = [
        ("OCD_TEST_CDI_ETC_DIR", etc_text.as_str()),
        ("OCD_TEST_CDI_RUN_DIR", run_text.as_str()),
    ];
    assert_eq!(
        json_action(&fixture, &[], &extra, "cdi"),
        serde_json::json!({"id": "cdi_generate_etc_yaml"})
    );
    assert_commands(&fixture, &[], &extra, "cdi", &[GENERATE_CDI]);

    let fixture = Fixture::new();
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(
        &fixture.cdi_run_spec,
        cdi_spec(&old_cuda, Some(&old_encode)),
    )
    .expect("write old cdi spec");
    assert!(
        json_action(&fixture, &[], &[], "cdi").is_null(),
        "a temp spec path must not produce a button"
    );
    assert_commands(
        &fixture,
        &[],
        &[],
        "cdi",
        &[&format!(
            "sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display()
        )],
    );

    let fixture = Fixture::new();
    let cuda = fixture.env.temp.path().join("libcuda.so.620.85.02");
    fs::write(&fixture.cdi_run_spec, cdi_spec(&cuda, None)).expect("write spec without nvenc");
    assert!(
        json_action(&fixture, &[], &[], "nvenc").is_null(),
        "nvenc outside the fixed literal names must not produce a button"
    );
    assert_commands(
        &fixture,
        &[],
        &[],
        "nvenc",
        &[&format!(
            "sudo nvidia-ctk cdi generate --output={}",
            fixture.cdi_run_spec.display()
        )],
    );
    let fixture = Fixture::new();
    fs::remove_file(&fixture.encode_lib).expect("remove encode lib");
    assert!(
        json_action(&fixture, &[], &[], "nvenc").is_null(),
        "a missing encode file must not offer a button that cannot fix it"
    );

    // Discovery: Avahi not running -> action; no LAN only keeps prose.
    let fixture = Fixture::new();
    let dead = fixture.env.dead_bus_address();
    assert_eq!(
        json_action(
            &fixture,
            &[],
            &[("OCD_TEST_AVAHI_BUS_ADDRESS", dead.as_str())],
            "discovery"
        ),
        serde_json::json!({"id": "avahi_start"})
    );
    let fixture = Fixture::new();
    assert!(json_action(
        &fixture,
        &[],
        &[("OCD_TEST_LAN_INTERFACES", "none")],
        "discovery"
    )
    .is_null());

    // Service: installed but inactive -> enable action; missing unit has no
    // action on either service or daemon.
    let fixture = Fixture::new();
    fs::write(fixture.systemctl_control.join("stdout"), "inactive\n").expect("inactive stdout");
    fs::write(fixture.systemctl_control.join("exit"), "3\n").expect("exit 3");
    assert_eq!(
        json_action(&fixture, &[], &[], "service"),
        serde_json::json!({"id": "service_enable"})
    );
    assert_commands(
        &fixture,
        &[],
        &[],
        "service",
        &["systemctl --user enable --now ocd.service"],
    );

    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-action.service");
    let missing_text = missing.display().to_string();
    let extra = [("OCD_TEST_SYSTEMD_UNIT_PATH", missing_text.as_str())];
    assert!(json_action(&fixture, &[], &extra, "service").is_null());
    assert!(
        json_action(&fixture, &[], &extra, "daemon").is_null(),
        "daemon must not offer to start a user unit that is not installed"
    );

    // Fixes that install files or packages (and stale-file removal) keep only commands.
    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-action-helper");
    let missing_text = missing.display().to_string();
    assert!(json_action(
        &fixture,
        &[],
        &[("OCD_FIREWALL_HELPER", missing_text.as_str())],
        "firewall_helper"
    )
    .is_null());
    assert!(json_action(
        &fixture,
        &[],
        &[("OCD_FIREWALL_HELPER", missing_text.as_str())],
        "firewall_ports"
    )
    .is_null());

    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-action-policy");
    let missing_text = missing.display().to_string();
    assert!(json_action(
        &fixture,
        &[],
        &[("OCD_TEST_POLKIT_POLICY_PATH", missing_text.as_str())],
        "firewall_policy"
    )
    .is_null());

    let fixture = Fixture::new();
    let missing = fixture.env.temp.path().join("missing-action.rules");
    let missing_text = missing.display().to_string();
    assert!(json_action(
        &fixture,
        &[],
        &[("OCD_TEST_UDEV_RULE_PATH", missing_text.as_str())],
        "udev_rule"
    )
    .is_null());

    let fixture = Fixture::new();
    assert!(json_action(&fixture, &[], &[("OCD_LIB32_BINDS", "")], "lib32").is_null());

    let fixture = Fixture::new();
    let stale = fixture.cdi_etc.join("nvidia.yaml");
    let old_cuda = fixture.env.temp.path().join("libcuda.so.620.70.06");
    let old_encode = fixture
        .env
        .temp
        .path()
        .join("libnvidia-encode.so.620.70.06");
    fs::write(&stale, cdi_spec(&old_cuda, Some(&old_encode))).expect("write stale spec");
    assert!(json_action(&fixture, &[], &[], "stale_cdi").is_null());
}
