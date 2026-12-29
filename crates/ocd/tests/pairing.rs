//! Behavioural tests for pairing Moonlight devices through the admin API and
//! CLI, against a fake Sunshine HTTPS server.

mod common;

use common::{stderr, stdout, FakePodman, TestEnv};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PASSWORD: &str = "sunshine-pw-t10-secret-do-not-leak";
const STATE_UNIQUEID: &str = "state-uniqueid-t10-secret";
const REQUEST_ONE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REQUEST_TWO: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const NEW_UUID: &str = "11111111-2222-3333-4444-555555555555";
const SECOND_NEW_UUID: &str = "22222222-2222-3333-4444-555555555555";
const OLD_UUID: &str = "aaaaaaaa-1111-2222-3333-444444444444";
const TABLET_UUID: &str = "bbbbbbbb-1111-2222-3333-444444444444";

fn wait_until<F: FnMut() -> bool>(what: &str, mut condition: F) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

/// Reserves a unique loopback port for a fake Sunshine in this test process
/// and never hands it out again, so a killed fixture's port cannot be reused
/// by a sibling fixture's fake while an impostor is starting on it.
fn reserve_fake_port() -> u16 {
    static RESERVED: std::sync::OnceLock<Mutex<BTreeSet<u16>>> = std::sync::OnceLock::new();
    let reserved = RESERVED.get_or_init(|| Mutex::new(BTreeSet::new()));
    loop {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut used = reserved
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if used.insert(port) {
            return port;
        }
    }
}

struct Response {
    status: u16,
    body: String,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|err| panic!("invalid JSON response: {err}: {}", self.body))
    }

    fn error_code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    fn error_message(&self) -> String {
        self.json()["error"]["message"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }
}

fn try_admin_request(
    socket: &Path,
    method: &str,
    target: &str,
    body: Option<&str>,
    timeout: Duration,
) -> std::io::Result<Response> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    let payload = body.unwrap_or("");
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("http response");
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    Ok(Response {
        status,
        body: resp_body.to_string(),
    })
}

fn admin_request(
    socket: &Path,
    method: &str,
    target: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Response {
    try_admin_request(socket, method, target, body, timeout)
        .unwrap_or_else(|err| panic!("admin request {method} {target}: {err}"))
}

fn run_openssl(world: &TestEnv, args: &[&str]) {
    let out = world
        .command("openssl")
        .args(args)
        .output()
        .expect("run openssl for generated test certificates");
    assert!(
        out.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn generate_cert(world: &TestEnv, dir: &Path, name: &str, cn: &str) -> PathBuf {
    let cert = dir.join(format!("{name}-cert"));
    let secret = dir.join(format!("{name}-secret"));
    run_openssl(
        world,
        &[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            secret.to_str().unwrap(),
            "-out",
            cert.to_str().unwrap(),
            "-days",
            "1",
            "-subj",
            &format!("/CN={cn}"),
        ],
    );
    cert
}

fn openssl_output(world: &TestEnv, args: &[&str]) -> Output {
    world
        .command("openssl")
        .args(args)
        .output()
        .expect("run openssl")
}

fn generate_sunshine_shaped_cert(
    world: &TestEnv,
    dir: &Path,
    name: &str,
    expired: bool,
) -> (PathBuf, PathBuf) {
    let cert = dir.join(format!("{name}-cert"));
    let secret = dir.join(format!("{name}-secret"));
    let config = dir.join(format!("{name}-req.cnf"));
    fs::write(
        &config,
        "[req]\ndistinguished_name = dn\nprompt = no\nx509_extensions = no_ext\n[dn]\nCN = Sunshine\n[no_ext]\n",
    )
    .unwrap();
    // Sunshine v2026.914.233613 gen_creds: RSA 2048, X.509 v3, no extensions,
    // 159-bit positive serial, SHA-256 self-signature, CN = Sunshine.
    let serial = format!("0x5a{}", "5a".repeat(19));
    let mut args: Vec<&str> = vec![
        "req",
        "-x509",
        "-sha256",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        secret.to_str().unwrap(),
        "-out",
        cert.to_str().unwrap(),
        "-config",
        config.to_str().unwrap(),
        "-extensions",
        "no_ext",
        "-set_serial",
        &serial,
    ];
    if expired {
        args.extend([
            "-not_before",
            "20200101000000Z",
            "-not_after",
            "20200102000000Z",
        ]);
    } else {
        args.extend(["-days", "7300"]);
    }
    run_openssl(world, &args);
    (cert, secret)
}

fn assert_sunshine_cert_shape(world: &TestEnv, cert: &Path) {
    let text = String::from_utf8_lossy(
        &openssl_output(
            world,
            &["x509", "-noout", "-text", "-in", cert.to_str().unwrap()],
        )
        .stdout,
    )
    .into_owned();
    assert!(text.contains("Version: 3 (0x2)"), "not X.509 v3:\n{text}");
    assert!(
        !text.contains("X509v3"),
        "unexpected X.509 extensions:\n{text}"
    );
    assert!(
        text.contains("Public Key Algorithm: rsaEncryption"),
        "not RSA:\n{text}"
    );
    assert!(
        text.contains("Public-Key: (2048 bit)"),
        "not RSA 2048:\n{text}"
    );
    let serial_output = openssl_output(
        world,
        &["x509", "-noout", "-serial", "-in", cert.to_str().unwrap()],
    );
    let serial = String::from_utf8_lossy(&serial_output.stdout);
    let expected = format!(
        "serial={}\n",
        format!("5a{}", "5a".repeat(19)).to_uppercase()
    );
    assert_eq!(serial, expected, "unexpected serial");
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Certs {
    server_cert: PathBuf,
    server_secret: PathBuf,
    client_a_cert: PathBuf,
    client_b_cert: PathBuf,
}

struct SecondSunshine {
    control: PathBuf,
    state_path: PathBuf,
    child: Child,
}

struct Fixture {
    world: TestEnv,
    fake: FakePodman,
    child: Option<Child>,
    sunshine: Option<Child>,
    control: PathBuf,
    data_dir: PathBuf,
    state_path: PathBuf,
    password_path: PathBuf,
    cacert_path: PathBuf,
    port: u16,
    second: Option<SecondSunshine>,
    certs: Certs,
    stderr_path: PathBuf,
    panic_marker: PathBuf,
}

fn fixture_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-sunshine.py")
}

fn spawn_fake_sunshine(
    world: &TestEnv,
    control: &Path,
    state_path: &Path,
    password_path: &Path,
    certs: &Certs,
    port: u16,
) -> Child {
    let sunshine_stderr = fs::File::create(control.join("sunshine-stderr.log")).unwrap();
    world
        .command("/usr/bin/python3")
        .arg(fixture_script())
        .arg("--control")
        .arg(control)
        .arg("--state")
        .arg(state_path)
        .arg("--password")
        .arg(password_path)
        .arg("--cert")
        .arg(&certs.server_cert)
        .arg("--secret")
        .arg(&certs.server_secret)
        .arg("--port")
        .arg(port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(sunshine_stderr))
        .spawn()
        .expect("spawn fake sunshine")
}

impl Fixture {
    fn new(extra_env: &[(&str, &str)]) -> Self {
        let world = TestEnv::new();
        let fake = FakePodman::new(world.temp.path());
        let hostdev = world.temp.path().join("hostdev");
        fs::create_dir_all(hostdev.join("input")).unwrap();
        let uhid = world.temp.path().join("uhid");
        fs::write(&uhid, "").unwrap();
        let passwd = world.temp.path().join("passwd");
        fs::write(&passwd, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
        let group = world.temp.path().join("group");
        let mut groups = String::new();
        for index in 1..=8 {
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 104010 + index));
        }
        fs::write(&group, groups).unwrap();
        let subgid = world.temp.path().join("subgid");
        fs::write(&subgid, "tester:100000:65536\n").unwrap();
        let library = world.temp.path().join("steamapps");
        fs::create_dir_all(&library).unwrap();
        let home_a = world.profile_home("a");
        let home_b = world.profile_home("b");

        let certs_dir = world.temp.path().join("certs");
        fs::create_dir_all(&certs_dir).unwrap();
        let server_cert = generate_cert(&world, &certs_dir, "server", "127.0.0.1");
        let server_secret = certs_dir.join("server-secret");
        let client_a_cert = generate_cert(&world, &certs_dir, "client-a", "test-client-a");
        let client_b_cert = generate_cert(&world, &certs_dir, "client-b", "test-client-b");
        let certs = Certs {
            server_cert,
            server_secret,
            client_a_cert,
            client_b_cert,
        };

        let data_dir = world.xdg_data_home.join("open-console");
        let session_dir = data_dir.join("consoles/1/session");
        let sunshine_config_dir = session_dir.join(".config/sunshine");
        fs::create_dir_all(&sunshine_config_dir).unwrap();
        let password_path = session_dir.join("sunshine-web-password");
        fs::write(&password_path, PASSWORD).unwrap();
        fs::set_permissions(&password_path, fs::Permissions::from_mode(0o600)).unwrap();
        let state_path = sunshine_config_dir.join("sunshine_state.json");
        fs::write(
            &state_path,
            json!({"root":{"uniqueid":STATE_UNIQUEID,"named_devices":[]}}).to_string(),
        )
        .unwrap();
        let credentials_dir = sunshine_config_dir.join("credentials");
        fs::create_dir_all(&credentials_dir).unwrap();
        let cacert_path = credentials_dir.join("cacert.pem");
        fs::copy(&certs.server_cert, &cacert_path).unwrap();
        fs::set_permissions(&cacert_path, fs::Permissions::from_mode(0o600)).unwrap();

        let control = world.temp.path().join("sunshine-control");
        fs::create_dir_all(&control).unwrap();
        fs::write(control.join("pending.json"), "[]").unwrap();
        let port = reserve_fake_port();
        let sunshine =
            spawn_fake_sunshine(&world, &control, &state_path, &password_path, &certs, port);
        wait_until("fake sunshine port", || control.join("port").exists());
        let reported: u16 = fs::read_to_string(control.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(reported, port);
        assert!(port > 20 && port < 65514, "unexpected fake port {port}");
        let base = port - 1;

        fs::create_dir_all(world.config_dir()).unwrap();
        fs::write(
            world.config_path(),
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\
                 [[profiles]]\nid = \"b\"\nname = \"Profile B\"\nhome = \"{}\"\n\
                 [[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = {base}\n\
                 [library]\nsteamapps = \"{}\"\n",
                home_a.display(),
                home_b.display(),
                library.display()
            ),
        )
        .unwrap();

        let stderr_path = world.temp.path().join("daemon-stderr.log");
        let panic_marker = world.temp.path().join("pairing-panic-marker");
        let stderr_file = fs::File::create(&stderr_path).unwrap();
        let mut cmd = world.ocd_command(&["serve"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file))
            .env("OCD_PODMAN", &fake.script)
            .env("OCD_HOST_DEV", &hostdev)
            .env("OCD_UHID", &uhid)
            .env("OCD_GPU_DEVICE", "")
            .env("OCD_GROUP_FILE", &group)
            .env("OCD_SUBGID_FILE", &subgid)
            .env("OCD_PASSWD_FILE", &passwd)
            .env("OCD_USER", "tester")
            .env("OCD_LIB32_BINDS", "")
            .env("OCD_INSTANCE_ID", "inst-test")
            .env("OCD_PORT_PROBE", "free")
            .env("OCD_RECHECK_INTERVAL_MS", "600000")
            .env("OCD_REBUILD_BACKOFF_MS", "20")
            .env("OCD_EVENTS_BACKOFF_MS", "20")
            .env("OCD_PAIRING_CONFIRM_TIMEOUT_MS", "1000")
            .env("OCD_TEST_PAIRING_PANIC_MARKER", &panic_marker);
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().expect("spawn ocd serve");
        let fixture = Self {
            world,
            fake,
            child: Some(child),
            sunshine: Some(sunshine),
            control,
            data_dir,
            state_path,
            password_path,
            cacert_path,
            port,
            second: None,
            certs,
            stderr_path,
            panic_marker,
        };
        wait_until("admin socket", || fixture.world.admin_socket().exists());
        fixture.wait_ready();
        fixture
    }

    fn wait_ready(&self) {
        wait_until("daemon ready", || {
            match try_admin_request(
                &self.world.admin_socket(),
                "GET",
                "/status",
                None,
                Duration::from_secs(2),
            ) {
                Ok(response) if response.status == 200 => response
                    .json()
                    .get("ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                _ => false,
            }
        });
    }

    fn admin(&self, method: &str, target: &str, body: Option<&str>) -> Response {
        admin_request(
            &self.world.admin_socket(),
            method,
            target,
            body,
            Duration::from_secs(5),
        )
    }

    fn start_console(&self) {
        self.start_console_index(1);
    }

    fn start_console_index(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/start"), None);
        assert_eq!(
            response.status, 200,
            "start console {console}: {}",
            response.body
        );
    }

    fn enable_second_console(&mut self) {
        assert!(self.second.is_none(), "second console already enabled");
        let session_dir = self.data_dir.join("consoles/2/session");
        let sunshine_config_dir = session_dir.join(".config/sunshine");
        fs::create_dir_all(&sunshine_config_dir).unwrap();
        let password_path = session_dir.join("sunshine-web-password");
        fs::write(&password_path, PASSWORD).unwrap();
        fs::set_permissions(&password_path, fs::Permissions::from_mode(0o600)).unwrap();
        let state_path = sunshine_config_dir.join("sunshine_state.json");
        fs::write(
            &state_path,
            json!({"root":{"uniqueid":STATE_UNIQUEID,"named_devices":[]}}).to_string(),
        )
        .unwrap();
        let credentials_dir = sunshine_config_dir.join("credentials");
        fs::create_dir_all(&credentials_dir).unwrap();
        let cacert_path = credentials_dir.join("cacert.pem");
        fs::copy(&self.certs.server_cert, &cacert_path).unwrap();
        fs::set_permissions(&cacert_path, fs::Permissions::from_mode(0o600)).unwrap();
        let control = self.world.temp.path().join("sunshine-control-2");
        fs::create_dir_all(&control).unwrap();
        fs::write(control.join("pending.json"), "[]").unwrap();
        let port = loop {
            let candidate = reserve_fake_port();
            let overlaps = candidate <= 20
                || candidate >= 65514
                || (candidate.saturating_add(26) >= self.port
                    && candidate.saturating_sub(26) <= self.port);
            if !overlaps {
                break candidate;
            }
        };
        let _ = fs::remove_file(control.join("port"));
        let child = spawn_fake_sunshine(
            &self.world,
            &control,
            &state_path,
            &password_path,
            &self.certs,
            port,
        );
        wait_until("fake sunshine 2 port", || control.join("port").exists());
        let reported: u16 = fs::read_to_string(control.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(reported, port);
        let base = port - 1;
        let config = fs::read_to_string(self.world.config_path()).unwrap();
        let insert = format!("[[consoles]]\nindex = 2\nname = \"Sala\"\nport = {base}\n");
        let updated = config.replacen("[library]", &format!("{insert}[library]"), 1);
        assert_ne!(updated, config, "config has no [library] section");
        fs::write(self.world.config_path(), updated).unwrap();
        let response = self.admin("POST", "/config/reload", None);
        assert_eq!(response.status, 200, "reload: {}", response.body);
        self.start_console_index(2);
        self.second = Some(SecondSunshine {
            control,
            state_path,
            child,
        });
    }

    fn second(&self) -> &SecondSunshine {
        self.second.as_ref().expect("second console not enabled")
    }

    fn pending2(&self, entries: Vec<Value>) {
        fs::write(
            self.second().control.join("pending.json"),
            serde_json::to_string(&entries).unwrap(),
        )
        .unwrap();
    }

    fn state_devices2(&self) -> Vec<Value> {
        let value: Value =
            serde_json::from_str(&fs::read_to_string(&self.second().state_path).unwrap()).unwrap();
        value["root"]["named_devices"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn restart_sunshine(&mut self) {
        assert!(self.sunshine.is_none(), "sunshine is still running");
        let _ = fs::remove_file(self.control.join("port"));
        let child = spawn_fake_sunshine(
            &self.world,
            &self.control,
            &self.state_path,
            &self.password_path,
            &self.certs,
            self.port,
        );
        self.sunshine = Some(child);
        wait_until("fake sunshine port after restart", || {
            self.control.join("port").exists()
        });
        let port: u16 = fs::read_to_string(self.control.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(port, self.port);
    }

    fn pending(&self, entries: Vec<Value>) {
        fs::write(
            self.control.join("pending.json"),
            serde_json::to_string(&entries).unwrap(),
        )
        .unwrap();
    }

    fn set_state_devices(&self, devices: Vec<Value>) {
        fs::write(
            &self.state_path,
            json!({"root":{"uniqueid":STATE_UNIQUEID,"named_devices":devices}}).to_string(),
        )
        .unwrap();
    }

    fn state_devices(&self) -> Vec<Value> {
        let value: Value =
            serde_json::from_str(&fs::read_to_string(&self.state_path).unwrap()).unwrap();
        value["root"]["named_devices"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn set_control(&self, name: &str) {
        fs::write(self.control.join(name), "1").unwrap();
    }

    fn clear_control(&self, name: &str) {
        let _ = fs::remove_file(self.control.join(name));
    }

    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.control.join("requests.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn pinned_requests(&self) -> Vec<Value> {
        self.requests()
            .into_iter()
            .filter(|entry| entry["path"] == "/api/pin" && entry["method"] == "POST")
            .collect()
    }

    fn wait_pin_started(&self) {
        wait_until("pin POST started", || {
            self.control.join("pin.started").exists()
        });
    }

    fn client_cert_pem(&self, which: &Path) -> String {
        fs::read_to_string(which).unwrap()
    }

    fn install_custom_sunshine_cert(&mut self, cert: &Path, secret: &Path) {
        self.kill_sunshine();
        fs::copy(cert, &self.cacert_path).unwrap();
        fs::set_permissions(&self.cacert_path, fs::Permissions::from_mode(0o600)).unwrap();
        let _ = fs::remove_file(self.control.join("port"));
        let custom = Certs {
            server_cert: cert.to_path_buf(),
            server_secret: secret.to_path_buf(),
            client_a_cert: self.certs.client_a_cert.clone(),
            client_b_cert: self.certs.client_b_cert.clone(),
        };
        let child = spawn_fake_sunshine(
            &self.world,
            &self.control,
            &self.state_path,
            &self.password_path,
            &custom,
            self.port,
        );
        self.sunshine = Some(child);
        wait_until("custom sunshine port", || {
            self.control.join("port").exists()
        });
        let port: u16 = fs::read_to_string(self.control.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(port, self.port);
    }

    fn kill_sunshine(&mut self) {
        if let Some(mut child) = self.sunshine.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn daemon_pid(&self) -> u32 {
        self.child.as_ref().expect("daemon").id()
    }

    fn secret_blob(&self) -> Vec<String> {
        vec![
            PASSWORD.to_string(),
            STATE_UNIQUEID.to_string(),
            "BEGIN CERTIFICATE".to_string(),
            "PRIVATE KEY".to_string(),
        ]
    }

    fn assert_no_secrets(&self, label: &str, text: &str) {
        for secret in self.secret_blob() {
            assert!(
                !text.contains(&secret),
                "{label} leaked secret marker {secret:?}: {text}"
            );
        }
        assert!(
            !text.contains("sunshine_state"),
            "{label} leaked Sunshine state path/name: {text}"
        );
        assert!(
            !text.contains("sunshine-web-password"),
            "{label} leaked password file name: {text}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
                libc::kill(pid as i32, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.kill_sunshine();
        if let Some(mut second) = self.second.take() {
            let _ = second.child.kill();
            let _ = second.child.wait();
        }
    }
}

fn pending_entry(id: &str, name: &str, address: &str, pin: &str, cert: &Path) -> Value {
    json!({
        "id": id,
        "name": name,
        "address": address,
        "expected_pin": pin,
        "new_uuid": NEW_UUID,
        "client_cert_file": cert,
    })
}

fn ok_output(out: &Output) -> String {
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(out),
        stderr(out)
    );
    assert!(out.stderr.is_empty(), "stderr: {}", stderr(out));
    stdout(out)
}

#[test]
fn cli_usage_and_help_are_explicit_without_echoing_the_pin() {
    let env = TestEnv::new();
    let help = env.ocd(&["help"]);
    assert_eq!(help.status.code(), Some(0));
    let text = stdout(&help);
    for needle in [
        "console pair <n> <pin> [--name <name>] [--request <id>] [--replace]",
        "console pair <n> --list",
        "console devices <n>",
        "console unpair <n> <device id>",
        "console unpair <n> --all",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }

    let out = env.ocd(&["console", "pair", "1", "12"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.starts_with("ocd: PIN must contain exactly 4 numeric digits\nusage: ocd"),
        "{err}"
    );
    assert!(!err.contains("'12'"));

    let out = env.ocd(&["console", "pair", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains(
            "usage: ocd console pair <n> <pin> [--name <name>] [--request <id>] [--replace]"
        ),
        "{}",
        stderr(&out)
    );

    let out = env.ocd(&["console", "pair", "1", "1234", "--name", ""]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("client name must contain between 1 and 128 bytes"),
        "{}",
        stderr(&out)
    );

    let out = env.ocd(&["console", "pair", "1", "1234", "--request", "xyz"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("pairing request id must contain exactly 32 hexadecimal characters"),
        "{}",
        stderr(&out)
    );

    for args in [
        &["console", "pair", "1", "1234", "--replace=maybe"][..],
        &["console", "pair", "1", "1234", "--replace", "--replace"][..],
        &["console", "pair", "1", "--list", "--replace"][..],
    ] {
        let out = env.ocd(args);
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        assert!(out.stdout.is_empty(), "args: {args:?}");
        assert!(
            !stderr(&out).contains("1234"),
            "args: {args:?}: {}",
            stderr(&out)
        );
    }
    let out = env.ocd(&["console", "pair", "1", "1234", "--replace=maybe"]);
    assert!(
        stderr(&out).contains("unknown option '--replace=maybe'"),
        "{}",
        stderr(&out)
    );
    let out = env.ocd(&["console", "pair", "1", "1234", "--replace", "--replace"]);
    assert!(
        stderr(&out).contains("option '--replace' given twice"),
        "{}",
        stderr(&out)
    );
    let out = env.ocd(&["console", "pair", "1", "--list", "--replace"]);
    assert!(
        stderr(&out).contains("usage: ocd console pair <n> --list"),
        "{}",
        stderr(&out)
    );

    let out = env.ocd(&["console", "unpair", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("usage: ocd console unpair <n> <device id>"),
        "{}",
        stderr(&out)
    );

    let out = env.ocd(&["console", "unpair", "1", "abc", "--all"]);
    assert_eq!(out.status.code(), Some(2));

    let out = env.ocd(&["console", "unpair", "1", "../bad"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("device id must contain 1 to 64 ASCII letters"),
        "{}",
        stderr(&out)
    );

    for args in [
        &["console", "pair", "1", "1234"][..],
        &["console", "pair", "1", "1234", "--replace"][..],
        &["console", "pair", "1", "--list"][..],
        &["console", "devices", "1"][..],
        &["console", "unpair", "1", "abc"][..],
        &["console", "unpair", "1", "--all"][..],
    ] {
        let out = env.ocd(args);
        assert_eq!(out.status.code(), Some(1), "args: {args:?}");
        assert!(out.stdout.is_empty());
        assert!(
            stderr(&out).contains("no daemon"),
            "args: {args:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn pairing_lists_requests_devices_pairs_and_unpairs_through_cli_and_api() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    let cert_a = fixture.client_cert_pem(&fixture.certs.client_a_cert);

    // No waiting request: list says so, pair refuses without posting.
    let response = fixture.admin("GET", "/consoles/1/pairing/requests", None);
    assert_eq!(response.status, 200);
    assert_eq!(response.json(), json!({"console":1,"requests":[]}));
    assert_eq!(
        ok_output(&fixture.world.ocd(&["console", "pair", "1", "--list"])),
        "no pairing requests waiting for console 1; ask Moonlight for a PIN first\n"
    );
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 409);
    assert_eq!(response.error_code(), "no_pairing_request");
    assert!(response.error_message().contains("Moonlight for a PIN"));
    assert!(fixture
        .requests()
        .iter()
        .all(|entry| entry["path"] != "/api/pin" || entry["method"] != "POST"));

    // One waiting request, listed by API and CLI.
    let entry = json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "delay_ms": 120,
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    });
    fixture.pending(vec![entry]);
    let response = fixture.admin("GET", "/consoles/1/pairing/requests", None);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json(),
        json!({"console":1,"requests":[
            {"id":REQUEST_ONE,"name":"deck","address":"192.168.1.50"}
        ]})
    );
    assert_eq!(
        ok_output(&fixture.world.ocd(&["console", "pair", "1", "--list"])),
        format!("{REQUEST_ONE}\tdeck\t192.168.1.50\n")
    );
    assert_eq!(
        ok_output(&fixture.world.ocd(&["console", "devices", "1"])),
        "no paired devices on console 1\n"
    );

    // Pair with a valid PIN; the daemon waits for the delayed handshake and
    // confirms the new device.
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "4321", "--name", "phone"]);
    assert_eq!(ok_output(&out), "paired device 'phone' with console 1\n");
    fixture.assert_no_secrets("pair stdout", &stdout(&out));
    fixture.assert_no_secrets("pair stderr", &stderr(&out));
    let devices = fixture.state_devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["uuid"], NEW_UUID);
    assert_eq!(devices[0]["name"], "phone");
    assert_eq!(devices[0]["cert"].as_str().unwrap(), cert_a);

    let posted = fixture.pinned_requests();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["auth_ok"], true);
    assert_eq!(posted[0]["has_origin"], false);
    assert_eq!(posted[0]["has_referer"], false);
    assert_eq!(posted[0]["body"]["pairing_id"], REQUEST_ONE);
    assert_eq!(posted[0]["body"]["name"], "phone");
    assert_eq!(posted[0]["body"]["pin"], "<redacted>");

    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json(),
        json!({"console":1,"devices":[
            {"name":"phone","uuid":NEW_UUID,"enabled":true}
        ]})
    );
    assert_eq!(
        ok_output(&fixture.world.ocd(&["console", "devices", "1"])),
        format!("{NEW_UUID}\tphone\tenabled\n")
    );
    fixture.assert_no_secrets("devices API", &response.body);

    // A console with one paired device refuses a second one before posting
    // the PIN; only an explicit replace is accepted.
    let second_uuid = "22222222-2222-3333-4444-555555555555";
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "9999",
        "new_uuid": second_uuid,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let posted_before = fixture.pinned_requests().len();
    let out = fixture.world.ocd(&["console", "pair", "1", "9999"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.contains("already has a paired device"), "{err}");
    assert!(err.contains("phone"), "{err}");
    assert!(err.contains(NEW_UUID), "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(!err.contains("4321") && !err.contains("9999"), "{err}");
    assert_eq!(fixture.pinned_requests().len(), posted_before);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"9999"}"#));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "console_has_device");
    let message = response.error_message();
    assert!(message.contains("phone"), "{message}");
    assert!(message.contains(NEW_UUID), "{message}");
    assert!(message.contains("--replace"), "{message}");
    assert!(!response.body.contains("9999") && !response.body.contains("4321"));
    fixture.assert_no_secrets("console has device answer", &response.body);
    assert_eq!(fixture.state_devices().len(), 1);
    assert_eq!(fixture.pinned_requests().len(), posted_before);

    // Unpair the first device, then a second one pairs on the empty console.
    let out = fixture.world.ocd(&["console", "unpair", "1", NEW_UUID]);
    assert_eq!(
        ok_output(&out),
        format!("unpaired device '{NEW_UUID}' from console 1\n")
    );
    assert!(fixture.state_devices().is_empty());
    let out = fixture.world.ocd(&["console", "pair", "1", "9999"]);
    assert_eq!(ok_output(&out), "paired device 'tablet' with console 1\n");
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1);
    assert_eq!(state[0]["uuid"], second_uuid);

    let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{NEW_UUID}"), None);
    assert_eq!(response.status, 404);
    assert_eq!(response.error_code(), "device_not_found");

    let out = fixture.world.ocd(&["console", "unpair", "1", "--all"]);
    assert_eq!(ok_output(&out), "unpaired all devices from console 1\n");
    assert!(fixture.state_devices().is_empty());
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.json()["devices"], json!([]));

    // Admin-only: none of the pairing routes exist on the slot socket.
    for (method, path, body) in [
        ("GET", "/consoles/1/pairing/requests", None),
        ("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#)),
        ("GET", "/consoles/1/devices", None),
        ("DELETE", "/consoles/1/devices/anything", None),
        ("DELETE", "/consoles/1/devices", None),
    ] {
        let response = admin_request(
            &fixture.world.slot_socket(1),
            method,
            path,
            body,
            Duration::from_secs(5),
        );
        assert_eq!(response.status, 404, "{method} {path}: {}", response.body);
        assert_eq!(response.error_code(), "not_found", "{method} {path}");
    }

    // Stop console and check clear outcomes for not running and unknown.
    let response = fixture.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
    for (method, path, body) in [
        ("GET", "/consoles/1/devices", None),
        ("GET", "/consoles/1/pairing/requests", None),
        ("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#)),
    ] {
        let response = fixture.admin(method, path, body);
        assert_eq!(response.status, 409, "{method} {path}");
        assert_eq!(response.error_code(), "console_not_running");
        assert_eq!(response.error_message(), "console 1 is not running");
    }
    let out = fixture.world.ocd(&["console", "devices", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "ocd: console 1 is not running\n");
    let out = fixture.world.ocd(&["console", "pair", "1", "1234"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "ocd: console 1 is not running\n");
    let response = fixture.admin("GET", "/consoles/2/devices", None);
    assert_eq!(response.status, 404);
    assert_eq!(response.error_code(), "console_not_found");

    // Every daemon output, API answer, podman argv and stderr stayed clean.
    fixture.assert_no_secrets(
        "daemon stderr",
        &fs::read_to_string(&fixture.stderr_path).unwrap(),
    );
    let podman_log = fs::read_to_string(&fixture.fake.log).unwrap_or_default();
    fixture.assert_no_secrets("podman argv", &podman_log);
    let cmdline = fs::read(format!("/proc/{}/cmdline", fixture.daemon_pid())).unwrap();
    fixture.assert_no_secrets("daemon cmdline", &String::from_utf8_lossy(&cmdline));
    fixture.assert_no_secrets(
        "requests log",
        &fs::read_to_string(fixture.control.join("requests.log")).unwrap(),
    );
}

#[test]
fn pairing_refuses_to_guess_between_multiple_requests_and_honours_request_id() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.pending(vec![
        pending_entry(
            REQUEST_ONE,
            "roth",
            "10.0.0.2",
            "1111",
            &fixture.certs.client_a_cert,
        ),
        pending_entry(
            REQUEST_TWO,
            "deck",
            "10.0.0.3",
            "2222",
            &fixture.certs.client_b_cert,
        ),
    ]);

    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"2222"}"#));
    assert_eq!(response.status, 409);
    assert_eq!(response.error_code(), "multiple_pairing_requests");
    let message = response.error_message();
    assert!(message.contains("2 pairing requests"), "{message}");
    assert!(message.contains("roth"), "{message}");
    assert!(message.contains("10.0.0.2"), "{message}");
    assert!(message.contains("deck"), "{message}");
    assert!(message.contains("10.0.0.3"), "{message}");
    assert!(message.contains(REQUEST_ONE), "{message}");
    assert!(message.contains(REQUEST_TWO), "{message}");
    assert!(message.contains("--request"), "{message}");
    assert!(fixture.pinned_requests().is_empty());

    let out = fixture.world.ocd(&["console", "pair", "1", "2222"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.starts_with("ocd: 2 pairing requests are waiting for console 1:"),
        "{err}"
    );
    assert!(err.contains("roth") && err.contains("deck"), "{err}");
    assert!(err.contains("--request"), "{err}");
    assert!(fixture.pinned_requests().is_empty());

    // An unknown request id (expired) never posts either.
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"2222","request":"cccccccccccccccccccccccccccccccc"}"#),
    );
    assert_eq!(response.status, 404);
    assert_eq!(response.error_code(), "pairing_request_not_found");
    assert!(response
        .error_message()
        .contains("ask Moonlight for a new PIN"));
    assert!(fixture.pinned_requests().is_empty());

    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "2222", "--request", REQUEST_TWO]);
    assert_eq!(ok_output(&out), "paired device 'deck' with console 1\n");
    let posted = fixture.pinned_requests();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["body"]["pairing_id"], REQUEST_TWO);
    assert_eq!(posted[0]["body"]["name"], "deck");
    // The other waiting request is untouched.
    let pending = fixture.requests();
    assert!(pending
        .iter()
        .any(|entry| entry["method"] == "GET" && entry["path"] == "/api/pin"));
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1);
    assert_eq!(state[0]["uuid"], NEW_UUID);
}

#[test]
fn pairing_reports_wrong_pin_timeout_and_hanging_sunshine() {
    // Wrong PIN: status false, nothing stored, PIN never echoed.
    let mut fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "300")]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "new_uuid": NEW_UUID,
    })]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 409);
    assert_eq!(response.error_code(), "pin_rejected");
    assert!(!response.body.contains("1234"));
    assert!(!response.body.contains("4321"));
    assert!(fixture.state_devices().is_empty());
    fixture.assert_no_secrets("wrong pin answer", &response.body);

    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "new_uuid": NEW_UUID,
    })]);
    let out = fixture.world.ocd(&["console", "pair", "1", "1234"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.contains("PIN was rejected or the pairing request expired"),
        "{err}"
    );
    assert!(err.contains("ask Moonlight for a new PIN"), "{err}");
    assert!(!err.contains("1234") && !err.contains("4321"), "{err}");
    // The wrong PIN consumed the pending request.
    fixture.pending(vec![]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"4321"}"#));
    assert_eq!(response.status, 409);
    assert_eq!(response.error_code(), "no_pairing_request");

    // Hanging POST /api/pin: client-side pairing timeout, not success.
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "hang": true,
        "new_uuid": NEW_UUID,
    })]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"4321"}"#));
    assert_eq!(response.status, 504);
    assert_eq!(response.error_code(), "pairing_timeout");
    let body = response.json();
    assert_eq!(body["confirmed"], false);
    assert!(body["paired"].is_null());
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(body["unverified"], json!([]));
    let message = response.error_message();
    assert!(message.contains("timed out"), "{message}");
    assert!(message.contains("may have been recorded late"), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("PIN may be wrong"), "{message}");
    assert!(fixture.state_devices().is_empty());

    let out = fixture.world.ocd(&["console", "pair", "1", "4321"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.contains("timed out"), "{err}");
    assert!(err.contains("may have been recorded late"), "{err}");
    assert!(err.contains("ocd console devices 1"), "{err}");
    assert!(!err.contains("4321"), "{err}");

    // Mapping error codes for malformed API input.
    for (body, code, needle) in [
        (r#"{"pin":"12"}"#, "invalid_pin", "4 numeric digits"),
        (
            r#"{"pin":"1234","name":""}"#,
            "invalid_client_name",
            "1 and 128 bytes",
        ),
        (
            r#"{"pin":"1234","request":"xyz"}"#,
            "invalid_pairing_request",
            "32 hexadecimal",
        ),
        (
            r#"{"pin":"1234","replace":"yes"}"#,
            "invalid_replace",
            "replace must be true or false",
        ),
        (
            r#"{"pin":"1234","replace":1}"#,
            "invalid_replace",
            "replace must be true or false",
        ),
        (
            r#"{"pin":"1234","replace":null}"#,
            "invalid_replace",
            "replace must be true or false",
        ),
    ] {
        let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(body));
        assert_eq!(response.status, 400, "{body}");
        assert_eq!(response.error_code(), code, "{body}");
        assert!(
            response.error_message().contains(needle),
            "{}",
            response.body
        );
        assert!(
            !response.body.contains("1234"),
            "invalid replace echoed pin: {}",
            response.body
        );
    }
    let response = fixture.admin("DELETE", "/consoles/1/devices/bad!id", None);
    assert_eq!(response.status, 400);
    assert_eq!(response.error_code(), "invalid_device_id");

    // Not answering: kill Sunshine while the console still shows running.
    fixture.clear_control("hang_pin");
    fixture.kill_sunshine();
    for (method, path, body) in [
        ("GET", "/consoles/1/pairing/requests", None),
        ("GET", "/consoles/1/devices", None),
        ("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"4321"}"#)),
    ] {
        let response = fixture.admin(method, path, body);
        assert_eq!(response.status, 502, "{method} {path}: {}", response.body);
        assert_eq!(response.error_code(), "sunshine_unavailable");
        assert!(response
            .error_message()
            .contains("Sunshine is not answering"));
        fixture.assert_no_secrets("unavailable answer", &response.body);
    }
    let out = fixture.world.ocd(&["console", "devices", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("console 1 Sunshine is not answering"));
}

#[test]
fn pairing_reports_hanging_reads_and_missing_password_cleanly() {
    let fixture = Fixture::new(&[
        ("OCD_PAIRING_REQUEST_TIMEOUT_MS", "150"),
        ("OCD_PAIRING_TIMEOUT_MS", "300"),
    ]);
    fixture.start_console();
    fixture.set_control("hang_get");
    let started = Instant::now();
    let response = fixture.admin("GET", "/consoles/1/pairing/requests", None);
    assert_eq!(response.status, 502);
    assert_eq!(response.error_code(), "sunshine_unavailable");
    assert!(response
        .error_message()
        .contains("Sunshine is not answering"));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "hanging GET took {:?}",
        started.elapsed()
    );
    fixture.assert_no_secrets("hanging answer", &response.body);

    // Missing password file: clear credentials error, no path or content.
    let password_path = fixture
        .data_dir
        .join("consoles/1/session/sunshine-web-password");
    fs::remove_file(&password_path).unwrap();
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 503);
    assert_eq!(response.error_code(), "sunshine_credentials_unavailable");
    assert!(response
        .error_message()
        .contains("Sunshine password is not available"));
    assert!(!response.body.contains("sunshine-web-password"));
    assert!(!response.body.contains(PASSWORD));

    // Wrong password (401 from Sunshine): auth error without echoing it.
    fs::write(fixture.control.join("password"), PASSWORD).unwrap();
    fs::write(&password_path, "wrong-password-t10").unwrap();
    fs::set_permissions(&password_path, fs::Permissions::from_mode(0o600)).unwrap();
    fixture.clear_control("hang_get");
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 502);
    assert_eq!(response.error_code(), "sunshine_auth_failed");
    assert!(response
        .error_message()
        .contains("rejected the daemon credentials"));
    assert!(!response.body.contains(PASSWORD));
    assert!(!response.body.contains("wrong-password-t10"));
    fixture.assert_no_secrets("auth answer", &response.body);
}

#[test]
fn pairing_requires_a_new_device_record_not_only_the_answer() {
    let fixture = Fixture::new(&[("OCD_PAIRING_CONFIRM_TIMEOUT_MS", "150")]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "answer_without_device": true,
        "new_uuid": NEW_UUID,
    })]);

    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 502);
    assert_eq!(response.error_code(), "pairing_not_confirmed");
    let body = response.json();
    assert_eq!(body["confirmed"], false);
    assert!(body["paired"].is_null());
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(body["unverified"], json!([]));
    assert!(response
        .error_message()
        .contains("did not record a new paired device"));
    assert!(response.error_message().contains("ocd console devices 1"));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "confirmation wait took {:?}",
        started.elapsed()
    );
    assert_eq!(fixture.pinned_requests().len(), 1);
    assert!(fixture.state_devices().is_empty());

    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "answer_without_device": true,
        "new_uuid": NEW_UUID,
    })]);
    let out = fixture.world.ocd(&["console", "pair", "1", "1234"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        stderr(&out).contains("pairing was not confirmed"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn replace_pairs_a_previously_paired_device_and_removes_old_records() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    let cert_a = fixture.client_cert_pem(&fixture.certs.client_a_cert);
    let cert_b = fixture.client_cert_pem(&fixture.certs.client_b_cert);
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":cert_a,"uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":cert_b,"uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "phone",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);

    // Same client re-pairing cannot be proven before the PIN, so it needs --replace.
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "1234", "--name", "phone"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.contains("already has 2 paired devices"), "{err}");
    assert!(err.contains("phone") && err.contains("tablet"), "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(fixture.pinned_requests().is_empty());

    let out = fixture.world.ocd(&[
        "console",
        "pair",
        "1",
        "1234",
        "--name",
        "phone",
        "--replace",
    ]);
    assert_eq!(
        ok_output(&out),
        "paired device 'phone' with console 1\n\
         replaced 2 old devices: 'phone' (aaaaaaaa-1111-2222-3333-444444444444), 'tablet' (bbbbbbbb-1111-2222-3333-444444444444)\n"
    );
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);
    assert_eq!(state[0]["name"], "phone");
    assert_eq!(state[0]["cert"].as_str().unwrap(), cert_a);

    let unpairs: Vec<Value> = fixture
        .requests()
        .into_iter()
        .filter(|entry| entry["path"] == "/api/clients/unpair")
        .collect();
    assert_eq!(unpairs.len(), 2, "unpair requests: {unpairs:?}");
    assert_eq!(unpairs[0]["body"], json!({"uuid": OLD_UUID}));
    assert_eq!(unpairs[0]["auth_ok"], true);
    assert_eq!(unpairs[0]["has_origin"], false);
    assert_eq!(unpairs[1]["body"], json!({"uuid": TABLET_UUID}));

    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200);
    let devices = response.json()["devices"].as_array().cloned().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices.iter().any(|device| device["uuid"] == NEW_UUID));
    fixture.assert_no_secrets("replace devices", &response.body);

    // Also through the API response shape: replaced lists all old records,
    // previously_paired notes the same-certificate duplicate, remaining is empty.
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":cert_a,"uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":cert_b,"uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    let new_uuid_2 = "33333333-2222-3333-4444-555555555555";
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "phone",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": new_uuid_2,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","name":"phone2","replace":true}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["paired"]["uuid"], new_uuid_2);
    assert_eq!(body["paired"]["name"], "phone2");
    assert_eq!(body["paired"]["enabled"], true);
    assert_eq!(body["previously_paired"], true);
    assert_eq!(
        body["replaced"],
        json!([
            {"name":"phone","uuid":OLD_UUID},
            {"name":"tablet","uuid":TABLET_UUID}
        ])
    );
    assert_eq!(body["remaining"], json!([]));
    fixture.assert_no_secrets("replace answer", &response.body);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], new_uuid_2);

    // If an old record cannot be removed after pairing, the answer says the
    // new device is paired and lists the old records that remain.
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":cert_a,"uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":cert_b,"uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    fixture.set_control("unpair_fail");
    let new_uuid_3 = "44444444-2222-3333-4444-555555555555";
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "phone",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": new_uuid_3,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "1234", "--replace"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.contains("paired device 'phone' with console 1"),
        "{err}"
    );
    assert!(err.contains("could not remove 2 old devices"), "{err}");
    assert!(err.contains(OLD_UUID) && err.contains(TABLET_UUID), "{err}");
    assert!(err.contains("ocd console unpair 1"), "{err}");
    assert!(!err.contains("1234"), "{err}");
    fixture.assert_no_secrets("replace failure answer", &err);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 3, "state: {state:?}");
    assert!(state.iter().any(|device| device["uuid"] == new_uuid_3));
    assert!(state.iter().any(|device| device["uuid"] == OLD_UUID));
    assert!(state.iter().any(|device| device["uuid"] == TABLET_UUID));

    // The old records can be retried with the existing unpair routes.
    fixture.clear_control("unpair_fail");
    for uuid in [OLD_UUID, TABLET_UUID] {
        let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{uuid}"), None);
        assert_eq!(response.status, 200, "{}", response.body);
    }
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], new_uuid_3);
}

#[test]
fn pairing_does_not_block_other_daemon_work_and_console_stop_is_clean() {
    let mut fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "delay_ms": 1200,
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let socket = fixture.world.admin_socket();
    let pair_handle = std::thread::spawn(move || {
        admin_request(
            &socket,
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"1234"}"#),
            Duration::from_secs(10),
        )
    });
    fixture.wait_pin_started();

    // Other admin routes and the CLI stay responsive while pairing waits.
    let started = Instant::now();
    let status = fixture.admin("GET", "/status", None);
    assert_eq!(status.status, 200);
    let consoles = fixture.admin("GET", "/consoles", None);
    assert_eq!(consoles.status, 200);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "other routes took {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let out = fixture.world.ocd(&["status"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "CLI status took {:?}",
        started.elapsed()
    );

    // Stopping the console mid-pairing is not blocked and stays clean when
    // Sunshine goes away with it.
    let started = Instant::now();
    let stop = fixture.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stop.status, 200, "{}", stop.body);
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "stop waited for pairing: {:?}",
        started.elapsed()
    );
    fixture.kill_sunshine();
    let paired = pair_handle.join().expect("pair thread");
    assert_eq!(paired.status, 409, "{}", paired.body);
    assert_eq!(paired.error_code(), "console_not_running");

    let status = fixture.admin("GET", "/status", None);
    assert_eq!(status.status, 200);
    assert_eq!(status.json()["ready"], true);
}

#[test]
fn pairing_and_unpairing_are_exclusive_per_console_and_other_consoles_work() {
    let mut fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    fixture.start_console();
    fixture.enable_second_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "delay_ms": 1000,
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let socket = fixture.world.admin_socket();
    let c1_pair = std::thread::spawn(move || {
        admin_request(
            &socket,
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"1234"}"#),
            Duration::from_secs(10),
        )
    });
    fixture.wait_pin_started();

    // A second pairing on console 1 is refused immediately, never queued.
    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "busy pair waited {:?}",
        started.elapsed()
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_busy");
    assert_eq!(
        response.error_message(),
        "console 1 already has a pairing or unpairing in progress"
    );

    // Unpairing (one or all) on the same console is refused just as fast.
    for path in [
        format!("/consoles/1/devices/{OLD_UUID}"),
        "/consoles/1/devices".to_string(),
    ] {
        let started = Instant::now();
        let response = fixture.admin("DELETE", &path, None);
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "busy unpair {path} waited {:?}",
            started.elapsed()
        );
        assert_eq!(response.status, 409, "{path}: {}", response.body);
        assert_eq!(response.error_code(), "pairing_busy");
        assert_eq!(
            response.error_message(),
            "console 1 already has a pairing or unpairing in progress"
        );
    }

    let started = Instant::now();
    let out = fixture.world.ocd(&["console", "pair", "1", "1234"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: console 1 already has a pairing or unpairing in progress\n"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        fixture.pinned_requests().len(),
        1,
        "refused pairing must not post to Sunshine"
    );

    // Read routes still work while the console pairing slot is held.
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);

    // Another console is unaffected: it pairs and confirms its own record.
    fixture.pending2(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/2/pairing/pin", Some(r#"{"pin":"5678"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], SECOND_NEW_UUID);
    assert!(started.elapsed() < Duration::from_secs(2));
    let state2 = fixture.state_devices2();
    assert_eq!(state2.len(), 1);
    assert_eq!(state2[0]["uuid"], SECOND_NEW_UUID);

    // The first pairing finishes normally and releases console 1's slot.
    let first = c1_pair.join().expect("first pair thread");
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.json()["paired"]["uuid"], NEW_UUID);
    let state1 = fixture.state_devices();
    assert_eq!(state1.len(), 1);
    assert_eq!(state1[0]["uuid"], NEW_UUID);
    let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{NEW_UUID}"), None);
    assert_eq!(response.status, 200, "{}", response.body);

    // Unpairing also holds the slot for console 1 only.
    let cert_a = fixture.client_cert_pem(&fixture.certs.client_a_cert);
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":cert_a,"uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fs::write(fixture.control.join("unpair_delay_ms"), "800").unwrap();
    fixture.clear_control("unpair.started");
    let socket = fixture.world.admin_socket();
    let unpair_handle = std::thread::spawn(move || {
        admin_request(
            &socket,
            "DELETE",
            &format!("/consoles/1/devices/{OLD_UUID}"),
            None,
            Duration::from_secs(10),
        )
    });
    wait_until("unpair started", || {
        fixture.control.join("unpair.started").exists()
    });
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "phone2",
        "address": "192.168.1.52",
        "expected_pin": "1234",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert!(started.elapsed() < Duration::from_millis(300));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_busy");
    assert_eq!(
        fixture.pinned_requests().len(),
        1,
        "refused pairing during unpair must not post"
    );
    let response = fixture.admin("DELETE", "/consoles/1/devices", None);
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_busy");
    // Console 2 still works while console 1 unpairs.
    let response = fixture.admin("DELETE", "/consoles/2/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(fixture.state_devices2().is_empty());

    let joined = unpair_handle.join().expect("unpair thread");
    assert_eq!(joined.status, 200, "{}", joined.body);
    fixture.clear_control("unpair_delay_ms");
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], SECOND_NEW_UUID);
}

#[test]
fn pairing_two_devices_in_turn_confirms_each_and_releases_after_errors() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();

    // Wrong PIN error releases the slot.
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pin_rejected");
    assert!(fixture.state_devices().is_empty());

    // Unpair not-found error also releases the slot.
    let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{OLD_UUID}"), None);
    assert_eq!(response.status, 404, "{}", response.body);
    assert_eq!(response.error_code(), "device_not_found");

    // First device.
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "phone",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["paired"]["name"], "phone");
    assert_eq!(body["previously_paired"], false);
    assert_eq!(body["replaced"], json!([]));

    // Second device in turn gets and confirms its own record, not the first.
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    // A second device is refused until it explicitly replaces the first.
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"5678"}"#));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "console_has_device");
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"5678","replace":true}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["paired"]["uuid"], SECOND_NEW_UUID);
    assert_eq!(body["paired"]["name"], "tablet");
    assert_eq!(body["previously_paired"], false);
    assert_eq!(body["replaced"], json!([{"name":"phone","uuid":NEW_UUID}]));
    assert_eq!(body["remaining"], json!([]));

    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], SECOND_NEW_UUID);
    assert_eq!(state[0]["name"], "tablet");
    let cert_b = fixture.client_cert_pem(&fixture.certs.client_b_cert);
    assert_eq!(state[0]["cert"].as_str().unwrap(), cert_b);

    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200);
    let devices = response.json()["devices"].as_array().cloned().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices.iter().any(|device| {
        device["uuid"] == SECOND_NEW_UUID && device["name"] == "tablet" && device["enabled"] == true
    }));

    // Success also released the slot: unpair all works afterwards.
    let response = fixture.admin("DELETE", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(fixture.state_devices().is_empty());
}

#[test]
fn pairing_slot_is_released_after_timeout() {
    let fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "200")]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "hang": true,
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 504, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_timeout");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout took {:?}",
        started.elapsed()
    );
    assert!(fixture.state_devices().is_empty());

    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"5678"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], SECOND_NEW_UUID);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1);
    assert_eq!(state[0]["uuid"], SECOND_NEW_UUID);
}

#[test]
fn pairing_slot_stays_held_after_client_disconnect_and_releases_when_done() {
    let fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "delay_ms": 700,
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let mut stream = UnixStream::connect(fixture.world.admin_socket()).unwrap();
    let body = r#"{"pin":"1234"}"#;
    let request = format!(
        "POST /consoles/1/pairing/pin HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    fixture.wait_pin_started();
    drop(stream);

    // After the client is gone the operation still runs and holds the slot.
    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "busy pair after disconnect waited {:?}",
        started.elapsed()
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_busy");

    // The disconnected operation completed and stored its device.
    wait_until("record from disconnected pair", || {
        let state = fixture.state_devices();
        state.len() == 1 && state[0]["uuid"] == NEW_UUID
    });

    // Once it ends, the slot is released for the next device.
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let deadline = Instant::now() + Duration::from_secs(3);
    let response = loop {
        let response = fixture.admin(
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"5678","replace":true}"#),
        );
        if response.status == 409
            && response.error_code() == "pairing_busy"
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        break response;
    };
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], SECOND_NEW_UUID);
    assert_eq!(
        response.json()["replaced"],
        json!([{"name":"deck","uuid":NEW_UUID}])
    );
}

#[test]
fn pairing_slot_is_released_after_console_stop_during_pairing() {
    let mut fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "delay_ms": 3000,
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let socket = fixture.world.admin_socket();
    let pair_handle = std::thread::spawn(move || {
        admin_request(
            &socket,
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"1234"}"#),
            Duration::from_secs(10),
        )
    });
    fixture.wait_pin_started();
    let stop = fixture.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stop.status, 200, "{}", stop.body);
    fixture.kill_sunshine();
    let first = pair_handle.join().expect("pair thread");
    assert_eq!(first.status, 409, "{}", first.body);
    assert_eq!(first.error_code(), "console_not_running");

    fixture.restart_sunshine();
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"5678"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], SECOND_NEW_UUID);
}

#[test]
fn pairing_slot_is_released_after_a_panic() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    fs::write(&fixture.panic_marker, "1").unwrap();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 500, "{}", response.body);
    assert_eq!(response.error_code(), "internal_error");
    assert!(!fixture.panic_marker.exists());
    assert!(fixture.state_devices().is_empty());

    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], NEW_UUID);

    // The same release guarantee holds for unpairing.
    fs::write(&fixture.panic_marker, "1").unwrap();
    let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{NEW_UUID}"), None);
    assert_eq!(response.status, 500, "{}", response.body);
    assert_eq!(response.error_code(), "internal_error");
    assert!(!fixture.panic_marker.exists());
    let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{NEW_UUID}"), None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(fixture.state_devices().is_empty());
    let status = fixture.admin("GET", "/status", None);
    assert_eq!(status.status, 200);
    assert_eq!(status.json()["ready"], true);
}

fn connections(listener: &std::net::TcpListener) -> usize {
    listener.set_nonblocking(true).unwrap();
    std::iter::from_fn(|| listener.accept().ok()).count()
}

#[test]
fn environment_proxy_is_never_used() {
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", proxy.local_addr().unwrap());
    let f = Fixture::new(&[
        ("HTTPS_PROXY", url.as_str()),
        ("OCD_PAIRING_REQUEST_TIMEOUT_MS", "500"),
    ]);
    f.start_console();
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(connections(&proxy), 0, "proxy was contacted");
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn exited_console_is_not_running_and_its_port_is_never_contacted() {
    let mut f = Fixture::new(&[("OCD_PAIRING_REQUEST_TIMEOUT_MS", "500")]);
    f.start_console();
    f.fake.set_container_status("open-console-1", "exited");
    f.admin("POST", "/consoles/1/recheck", None);
    f.kill_sunshine();
    let other = std::net::TcpListener::bind(("127.0.0.1", f.port)).unwrap();
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(connections(&other), 0, "port holder was contacted");
    assert_eq!(
        response.error_code(),
        "console_not_running",
        "{}",
        response.body
    );
}

#[test]
fn password_fifo_is_refused_without_blocking() {
    let f = Fixture::new(&[]);
    f.start_console();
    fs::remove_file(&f.password_path).unwrap();
    let path = std::ffi::CString::new(f.password_path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(
        response.error_code(),
        "sunshine_credentials_unavailable",
        "{}",
        response.body
    );
}

#[test]
fn malformed_pin_body_never_echoes_the_value() {
    let f = Fixture::new(&[]);
    f.start_console();
    for body in [r#"{"pin":7391}"#, r#""7391""#, "7391"] {
        let response = f.admin("POST", "/consoles/1/pairing/pin", Some(body));
        assert_eq!(response.status, 400);
        assert!(!response.body.contains("7391"), "{}", response.body);
    }
}

#[test]
fn pairing_pins_the_console_certificate_and_keeps_credentials_away_from_impostors() {
    let mut f = Fixture::new(&[("OCD_PAIRING_REQUEST_TIMEOUT_MS", "500")]);
    f.start_console();
    // Missing certificate: stable error, no connection at all.
    fs::remove_file(&f.cacert_path).unwrap();
    f.kill_sunshine();
    let port = f.port;
    let other = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(
        response.error_code(),
        "sunshine_certificate_unavailable",
        "{}",
        response.body
    );
    assert_eq!(
        connections(&other),
        0,
        "port holder was contacted without a pinned certificate"
    );
    drop(other);

    // Certificate present but the port is held by a listener with another
    // certificate: handshake must fail before any HTTP request/credential.
    let certs_dir = f.world.temp.path().join("certs");
    let wrong_cert = generate_cert(&f.world, &certs_dir, "impostor", "127.0.0.1");
    let wrong_secret = certs_dir.join("impostor-secret");
    let wrong_certs = Certs {
        server_cert: wrong_cert,
        server_secret: wrong_secret,
        client_a_cert: f.certs.client_a_cert.clone(),
        client_b_cert: f.certs.client_b_cert.clone(),
    };
    let fake_script = fixture_script();
    let stderr = fs::File::create(f.control.join("impostor-stderr.log")).unwrap();
    let _ = fs::remove_file(f.control.join("port"));
    let _impostor = ChildGuard(
        f.world
            .command("/usr/bin/python3")
            .arg(&fake_script)
            .arg("--control")
            .arg(&f.control)
            .arg("--state")
            .arg(&f.state_path)
            .arg("--password")
            .arg(&f.password_path)
            .arg("--cert")
            .arg(&wrong_certs.server_cert)
            .arg("--secret")
            .arg(&wrong_certs.server_secret)
            .arg("--port")
            .arg(port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .spawn()
            .expect("spawn impostor sunshine"),
    );
    let _ = fs::remove_file(f.control.join("requests.log"));
    let cacert = fs::read(&f.certs.server_cert).unwrap();
    fs::write(&f.cacert_path, cacert).unwrap();
    // wait for the impostor to finish loading its certificate and listen
    wait_until("impostor sunshine port", || f.control.join("port").exists());
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(
        response.error_code(),
        "sunshine_certificate_mismatch",
        "{}",
        response.body
    );
    let requests = f.requests();
    assert!(requests.is_empty(), "impostor got requests: {requests:?}");
    f.assert_no_secrets("certificate mismatch answer", &response.body);
}

#[test]
fn pairing_refuses_symlinked_session_files_and_fifo_like_components() {
    let f = Fixture::new(&[]);
    f.start_console();
    let real_cert = fs::read(&f.cacert_path).unwrap();
    let credentials_dir = f.cacert_path.parent().unwrap().to_path_buf();
    // Directory component symlink: credentials -> outside directory.
    let outside_dir = f.world.temp.path().join("outside-credentials");
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(outside_dir.join("cacert.pem"), &real_cert).unwrap();
    fs::remove_dir_all(&credentials_dir).unwrap();
    std::os::unix::fs::symlink(&outside_dir, &credentials_dir).unwrap();
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(
        response.error_code(),
        "sunshine_certificate_unavailable",
        "{}",
        response.body
    );
    assert!(
        f.requests().is_empty(),
        "symlinked certificate path still contacted Sunshine"
    );

    // Restore the real certificate path, then test a symlinked password file.
    fs::remove_file(&credentials_dir).unwrap();
    fs::create_dir_all(&credentials_dir).unwrap();
    fs::write(&f.cacert_path, &real_cert).unwrap();
    fs::remove_file(&f.password_path).unwrap();
    let outside_pw = f.world.temp.path().join("outside-pw");
    fs::write(&outside_pw, PASSWORD).unwrap();
    std::os::unix::fs::symlink(&outside_pw, &f.password_path).unwrap();
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(
        response.error_code(),
        "sunshine_credentials_unavailable",
        "{}",
        response.body
    );
    assert!(
        f.requests().is_empty(),
        "symlinked password path still contacted Sunshine"
    );

    // FIFO password in a mutating pairing: non-blocking error and slot release.
    fs::remove_file(&f.password_path).unwrap();
    let path = std::ffi::CString::new(f.password_path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    f.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": f.certs.client_a_cert,
    })]);
    let started = Instant::now();
    let response = f.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "FIFO pairing blocked {:?}",
        started.elapsed()
    );
    assert_eq!(
        response.error_code(),
        "sunshine_credentials_unavailable",
        "{}",
        response.body
    );
    fs::remove_file(&f.password_path).unwrap();
    fs::write(&f.password_path, PASSWORD).unwrap();
    fs::set_permissions(&f.password_path, fs::Permissions::from_mode(0o600)).unwrap();
    let response = f.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], NEW_UUID);
}

#[test]
fn pairing_checks_console_identity_before_every_step() {
    let f = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    f.start_console();
    f.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "delay_ms": 1500,
        "new_uuid": NEW_UUID,
        "client_cert_file": f.certs.client_a_cert,
    })]);
    let socket = f.world.admin_socket();
    let pair_handle = std::thread::spawn(move || {
        admin_request(
            &socket,
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"1234"}"#),
            Duration::from_secs(10),
        )
    });
    f.wait_pin_started();
    // Replace the console (stop then start, same instance label and port)
    // while the PIN POST is in flight. The next step must not contact the port.
    let stop = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stop.status, 200, "{}", stop.body);
    f.start_console();
    let response = pair_handle.join().expect("pair thread");
    assert_eq!(
        response.error_code(),
        "console_not_running",
        "{}",
        response.body
    );
    let requests = f.requests();
    let paths: Vec<String> = requests
        .iter()
        .map(|entry| {
            format!(
                "{} {}",
                entry["method"].as_str().unwrap_or(""),
                entry["path"].as_str().unwrap_or("")
            )
        })
        .collect();
    assert_eq!(
        paths
            .iter()
            .filter(|entry| entry.as_str() == "GET /api/clients/list")
            .count(),
        1,
        "a step after replacement contacted the port: {paths:?}"
    );
}

#[test]
fn pairing_and_listing_work_with_a_sunshine_shaped_certificate() {
    let mut f = Fixture::new(&[]);
    f.start_console();
    let dir = f.world.temp.path().join("sunshine-shaped-cert");
    fs::create_dir_all(&dir).unwrap();
    let (cert, secret) = generate_sunshine_shaped_cert(&f.world, &dir, "sunshine", false);
    assert_sunshine_cert_shape(&f.world, &cert);
    f.install_custom_sunshine_cert(&cert, &secret);

    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"], json!([]));

    f.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": f.certs.client_a_cert,
    })]);
    let response = f.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], NEW_UUID);
}

#[test]
fn pairing_and_listing_work_with_an_expired_pinned_certificate() {
    let mut f = Fixture::new(&[]);
    f.start_console();
    let dir = f.world.temp.path().join("sunshine-expired-cert");
    fs::create_dir_all(&dir).unwrap();
    let (cert, secret) = generate_sunshine_shaped_cert(&f.world, &dir, "expired", true);
    let check = openssl_output(
        &f.world,
        &[
            "x509",
            "-checkend",
            "0",
            "-noout",
            "-in",
            cert.to_str().unwrap(),
        ],
    );
    assert!(
        !check.status.success(),
        "generated certificate is not expired"
    );
    f.install_custom_sunshine_cert(&cert, &secret);

    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"], json!([]));

    f.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": NEW_UUID,
        "client_cert_file": f.certs.client_b_cert,
    })]);
    let response = f.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"5678"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], NEW_UUID);
}

#[test]
fn one_console_one_device_refuses_a_second_device_naming_every_holder() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"cert-a","uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":"cert-b","uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-deck",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);

    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"4321"}"#));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "console_has_device");
    let message = response.error_message();
    assert!(message.contains("2 paired devices"), "{message}");
    assert!(
        message.contains("phone") && message.contains(OLD_UUID),
        "{message}"
    );
    assert!(
        message.contains("tablet") && message.contains(TABLET_UUID),
        "{message}"
    );
    assert!(
        message.contains("--replace") && message.contains("replace"),
        "{message}"
    );
    assert!(!message.contains("4321"), "{message}");
    assert!(fixture.pinned_requests().is_empty());
    fixture.assert_no_secrets("refusal answer", &response.body);

    let out = fixture.world.ocd(&["console", "pair", "1", "4321"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.starts_with("ocd: console 1 already has 2 paired devices:"),
        "{err}"
    );
    assert!(err.contains("phone") && err.contains("tablet"), "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(!err.contains("4321"), "{err}");
    assert!(fixture.pinned_requests().is_empty());

    // Every existing device stays paired and usable.
    let state = fixture.state_devices();
    assert_eq!(state.len(), 2, "state: {state:?}");
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"].as_array().unwrap().len(), 2);
    let out = fixture.world.ocd(&["console", "devices", "1"]);
    let text = ok_output(&out);
    assert!(text.contains(OLD_UUID) && text.contains("phone"), "{text}");
    assert!(
        text.contains(TABLET_UUID) && text.contains("tablet"),
        "{text}"
    );
}

#[test]
fn replace_pairs_new_device_and_removes_all_previous_devices_after_confirmation() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert-1","uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":"old-cert-2","uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-phone",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["paired"]["name"], "new-phone");
    assert_eq!(body["previously_paired"], false);
    assert_eq!(
        body["replaced"],
        json!([
            {"name":"phone","uuid":OLD_UUID},
            {"name":"tablet","uuid":TABLET_UUID}
        ])
    );
    assert_eq!(body["remaining"], json!([]));
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);
    let unpairs: Vec<Value> = fixture
        .requests()
        .into_iter()
        .filter(|entry| entry["path"] == "/api/clients/unpair")
        .collect();
    assert_eq!(unpairs.len(), 2, "unpair requests: {unpairs:?}");
    assert_eq!(unpairs[0]["body"], json!({"uuid": OLD_UUID}));
    assert_eq!(unpairs[1]["body"], json!({"uuid": TABLET_UUID}));

    // replace on an empty console just pairs.
    let response = fixture.admin("DELETE", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "5678",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"5678","replace":true}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["paired"]["uuid"], SECOND_NEW_UUID);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], SECOND_NEW_UUID);

    // Wrong PIN with replace leaves the old device paired and working.
    let unpairs_before = fixture
        .requests()
        .into_iter()
        .filter(|entry| entry["path"] == "/api/clients/unpair")
        .count();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-deck",
        "address": "192.168.1.50",
        "expected_pin": "9999",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pin_rejected");
    assert!(!response.body.contains("1234") && !response.body.contains("9999"));
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], SECOND_NEW_UUID);
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"][0]["uuid"], SECOND_NEW_UUID);
    assert_eq!(
        fixture
            .requests()
            .into_iter()
            .filter(|entry| entry["path"] == "/api/clients/unpair")
            .count(),
        unpairs_before,
        "a failed replacement must not unpair the old device"
    );

    // No waiting request with replace leaves the old device paired.
    fixture.pending(vec![]);
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "no_pairing_request");
    assert!(!response.body.contains("1234"));
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], SECOND_NEW_UUID);
    assert_eq!(
        fixture
            .requests()
            .into_iter()
            .filter(|entry| entry["path"] == "/api/clients/unpair")
            .count(),
        unpairs_before,
        "a missing request must not unpair the old device"
    );
}

#[test]
fn replace_reports_remaining_old_devices_when_removal_fails_after_pairing() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert-1","uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":"old-cert-2","uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    fixture.set_control("unpair_fail");

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["paired"]["name"], "new-deck");
    assert_eq!(body["previously_paired"], false);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(
        body["remaining"],
        json!([
            {"name":"phone","uuid":OLD_UUID},
            {"name":"tablet","uuid":TABLET_UUID}
        ])
    );
    fixture.assert_no_secrets("partial replace answer", &response.body);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 3, "state: {state:?}");
    assert!(state.iter().any(|device| device["uuid"] == NEW_UUID));
    assert!(state.iter().any(|device| device["uuid"] == OLD_UUID));
    assert!(state.iter().any(|device| device["uuid"] == TABLET_UUID));
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"].as_array().unwrap().len(), 3);

    fixture.clear_control("unpair_fail");
    for uuid in [OLD_UUID, TABLET_UUID] {
        let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{uuid}"), None);
        assert_eq!(response.status, 200, "{}", response.body);
    }
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);
}

#[test]
fn device_list_unreadable_fails_closed_before_pairing() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    fixture.set_control("conflicting_content_length");

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_bad_response");
    assert!(fixture.pinned_requests().is_empty());
    fixture.assert_no_secrets("unreadable list answer", &response.body);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], OLD_UUID);

    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "1234", "--replace"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        stderr(&out).contains("Sunshine returned an unexpected response"),
        "{}",
        stderr(&out)
    );
    assert!(fixture.pinned_requests().is_empty());

    fixture.clear_control("conflicting_content_length");
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"].as_array().unwrap().len(), 1);
}

#[test]
fn two_concurrent_pairings_hold_the_console_lock_through_replacement() {
    let fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "tablet",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    fs::write(fixture.control.join("unpair_delay_ms"), "800").unwrap();
    let socket = fixture.world.admin_socket();
    let first = std::thread::spawn(move || {
        admin_request(
            &socket,
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"1234","replace":true}"#),
            Duration::from_secs(10),
        )
    });
    wait_until("replacement removal started", || {
        fixture.control.join("unpair.started").exists()
    });

    // The lock stays held while old devices are removed: a second pairing is
    // refused immediately and never posts a PIN.
    let started = Instant::now();
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "busy replacement waited {:?}",
        started.elapsed()
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_busy");
    assert_eq!(
        response.error_message(),
        "console 1 already has a pairing or unpairing in progress"
    );
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);

    let first = first.join().expect("first pairing thread");
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.json()["paired"]["uuid"], NEW_UUID);
    assert_eq!(
        first.json()["replaced"],
        json!([{"name":"phone","uuid":OLD_UUID}])
    );
    assert_eq!(fixture.pinned_requests().len(), 1);
    fixture.clear_control("unpair_delay_ms");
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);
}

#[test]
fn cli_replace_reports_each_user_visible_outcome_with_exit_codes() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "phone",
        "address": "192.168.1.50",
        "expected_pin": "4321",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);

    // --replace on an empty console just pairs.
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "4321", "--replace"]);
    assert_eq!(ok_output(&out), "paired device 'phone' with console 1\n");

    // Without --replace a second device is refused, naming the holder.
    fixture.pending(vec![json!({
        "id": REQUEST_TWO,
        "name": "tablet",
        "address": "192.168.1.51",
        "expected_pin": "9999",
        "new_uuid": SECOND_NEW_UUID,
        "client_cert_file": fixture.certs.client_b_cert,
    })]);
    let out = fixture.world.ocd(&["console", "pair", "1", "9999"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.starts_with("ocd: console 1 already has a paired device 'phone'"),
        "{err}"
    );
    assert!(err.contains(NEW_UUID), "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(!err.contains("9999"));

    // --replace pairs the new device and lists what was replaced.
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "9999", "--replace"]);
    assert_eq!(
        ok_output(&out),
        format!(
            "paired device 'tablet' with console 1\n\
             replaced 1 old device: 'phone' ({NEW_UUID})\n"
        )
    );

    // Wrong PIN with --replace exits 1 and leaves the old device paired.
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-deck",
        "address": "192.168.1.50",
        "expected_pin": "1111",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "2222", "--replace"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.contains("PIN was rejected"), "{err}");
    assert!(err.contains("ask Moonlight for a new PIN"), "{err}");
    assert!(!err.contains("2222") && !err.contains("1111"), "{err}");
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], SECOND_NEW_UUID);

    // No waiting request with --replace exits 1 and leaves the old device.
    fixture.pending(vec![]);
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "2222", "--replace"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: no pairing request is waiting for console 1; ask Moonlight for a PIN first\n"
    );
    assert_eq!(fixture.state_devices().len(), 1);

    // Removal failure after pairing exits 1, says the new device is paired and
    // names the old device that remains with its retry command.
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "new-deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
        "client_cert_file": fixture.certs.client_a_cert,
    })]);
    fixture.set_control("unpair_fail");
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "1234", "--replace"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(
        err.contains("paired device 'new-deck' with console 1"),
        "{err}"
    );
    assert!(
        err.contains(&format!(
            "could not remove 1 old device: 'tablet' ({SECOND_NEW_UUID})"
        )),
        "{err}"
    );
    assert!(
        err.contains(&format!("ocd console unpair 1 {SECOND_NEW_UUID}")),
        "{err}"
    );
    assert!(!err.contains("1234"), "{err}");
    fixture.assert_no_secrets("cli replace failure", &err);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 2, "state: {state:?}");
    fixture.clear_control("unpair_fail");
}

#[test]
fn replace_with_unreadable_list_after_removal_reports_the_truth() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("list_fail_after_unpair");
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "1234", "--replace"]);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);
    let err = stderr(&out);
    assert!(!err.contains("could not be removed"), "{err}");
    assert!(!err.contains("same certificate"), "{err}");
    assert!(!err.contains("pair again"), "{err}");
    assert!(
        out.status.code() == Some(0) || err.contains("was paired"),
        "{err}"
    );
}

#[test]
fn replace_reports_unverified_old_devices_when_post_removal_list_is_unreadable() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("list_fail_after_unpair");

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_duplicate_cleanup_failed");
    let body = response.json();
    assert_eq!(body["confirmed"], true);
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(
        body["unverified"],
        json!([{"name":"phone","uuid":OLD_UUID}])
    );
    let message = response.error_message();
    assert!(message.contains("was paired"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("unverified"), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("could not be removed"), "{message}");
    assert!(!message.contains("same certificate"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], NEW_UUID);
}

#[test]
fn post_pin_unconfirmed_outcomes_state_what_is_known() {
    // The device list cannot be read while confirming the new device.
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("list_fail_after_pin");
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_unexpected_response");
    let body = response.json();
    assert_eq!(body["confirmed"], false);
    assert!(body["paired"].is_null());
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([{"name":"phone","uuid":OLD_UUID}]));
    assert_eq!(body["unverified"], json!([]));
    let message = response.error_message();
    assert!(message.contains("was accepted"), "{message}");
    assert!(message.contains("may have been recorded"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("unpair"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
    assert_eq!(fixture.state_devices().len(), 2);

    // The new device is confirmed, but Sunshine state cannot be read.
    let fixture = Fixture::new(&[("OCD_PAIRING_CONFIRM_TIMEOUT_MS", "120")]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "tablet",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "new_uuid": NEW_UUID,
    })]);
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_state_unavailable");
    let body = response.json();
    assert_eq!(body["confirmed"], true);
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([{"name":"phone","uuid":OLD_UUID}]));
    assert_eq!(body["unverified"], json!([]));
    let message = response.error_message();
    assert!(message.contains("was paired"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("unpair"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
}

#[test]
fn new_device_missing_after_removal_reports_the_truth() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fs::write(
        fixture.control.join("list_hide_uuid_after_unpair"),
        NEW_UUID,
    )
    .unwrap();

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_duplicate_cleanup_failed");
    let body = response.json();
    assert_eq!(body["confirmed"], false);
    assert!(body["paired"].is_null());
    assert_eq!(body["replaced"], json!([{"name":"phone","uuid":OLD_UUID}]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(body["unverified"], json!([]));
    let message = response.error_message();
    assert!(message.contains("was confirmed paired"), "{message}");
    assert!(message.contains("no longer"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("same certificate"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
}

#[test]
fn console_stopped_during_removal_reports_new_paired_and_unverified_old() {
    let fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "5000")]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fs::write(fixture.control.join("unpair_delay_ms"), "800").unwrap();
    let socket = fixture.world.admin_socket();
    let pair = std::thread::spawn(move || {
        admin_request(
            &socket,
            "POST",
            "/consoles/1/pairing/pin",
            Some(r#"{"pin":"1234","replace":true}"#),
            Duration::from_secs(10),
        )
    });
    wait_until("unpair started", || {
        fixture.control.join("unpair.started").exists()
    });
    let stop = fixture.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stop.status, 200, "{}", stop.body);
    let response = pair.join().expect("pair thread");
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.error_code(), "console_not_running");
    let body = response.json();
    assert_eq!(body["confirmed"], true);
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(
        body["unverified"],
        json!([{"name":"phone","uuid":OLD_UUID}])
    );
    let message = response.error_message();
    assert!(message.contains("was paired"), "{message}");
    assert!(message.contains("stopped"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
}

#[test]
fn operation_deadline_during_removal_reports_unverified_old_devices() {
    let fixture = Fixture::new(&[
        ("OCD_PAIRING_TIMEOUT_MS", "5000"),
        ("OCD_PAIRING_OPERATION_TIMEOUT_MS", "3000"),
    ]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fs::write(fixture.control.join("unpair_delay_ms"), "4000").unwrap();

    let started = Instant::now();
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "deadline removal took {:?}",
        started.elapsed()
    );
    assert_eq!(response.status, 504, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_timeout");
    let body = response.json();
    assert_eq!(body["confirmed"], true);
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(
        body["unverified"],
        json!([{"name":"phone","uuid":OLD_UUID}])
    );
    let message = response.error_message();
    assert!(message.contains("was paired"), "{message}");
    assert!(message.contains("deadline"), "{message}");
    assert!(message.contains("may still be removed"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
}

#[test]
fn devices_without_uuid_fail_closed_before_pairing() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"ghost","cert":"old-cert","enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);

    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_bad_response");
    assert!(fixture.pinned_requests().is_empty());
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert!(state[0].get("uuid").is_none(), "state: {state:?}");

    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_bad_response");
    assert!(
        response
            .error_message()
            .contains("ocd console unpair 1 --all"),
        "{}",
        response.body
    );

    let out = fixture.world.ocd(&["console", "pair", "1", "1234"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        stderr(&out).contains("ocd console unpair 1 --all"),
        "{}",
        stderr(&out)
    );
    assert!(fixture.pinned_requests().is_empty());
}

#[test]
fn malformed_device_record_keeps_single_unpair_working_and_names_recovery() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"ghost","cert":"old-cert","enabled":"true"}),
    ]);

    // Listing names the unreadable record and the way out instead of hiding it.
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_bad_response");
    let message = response.error_message();
    assert!(message.contains("readable uuid"), "{message}");
    assert!(message.contains("ocd console unpair 1 --all"), "{message}");
    let out = fixture.world.ocd(&["console", "devices", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        stderr(&out).contains("ocd console unpair 1 --all"),
        "{}",
        stderr(&out)
    );

    // A single valid device can still be unpaired while the bad record remains.
    let response = fixture.admin("DELETE", &format!("/consoles/1/devices/{OLD_UUID}"), None);
    assert_eq!(response.status, 200, "{}", response.body);
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert!(state[0].get("uuid").is_none(), "state: {state:?}");

    // Pairing fails closed and names the unreadable record and the recovery.
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "sunshine_bad_response");
    let message = response.error_message();
    assert!(message.contains("ocd can't read"), "{message}");
    assert!(message.contains("ocd console unpair 1 --all"), "{message}");
    assert!(fixture.pinned_requests().is_empty());

    // Unpair all clears the unreadable record, then pairing works again.
    let response = fixture.admin("DELETE", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(fixture.state_devices().is_empty());
    let response = fixture.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["devices"], json!([]));
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["paired"]["uuid"], NEW_UUID);
}

#[test]
fn removal_http_error_does_not_stop_removing_other_old_devices() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert-1","uuid":OLD_UUID,"enabled":"true"}),
        json!({"name":"tablet","cert":"old-cert-2","uuid":TABLET_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "new-deck",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("unpair_http_error_once");

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    assert_eq!(body["confirmed"], true);
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(
        body["replaced"],
        json!([{"name":"tablet","uuid":TABLET_UUID}])
    );
    assert_eq!(body["remaining"], json!([{"name":"phone","uuid":OLD_UUID}]));
    assert_eq!(body["unverified"], json!([]));
    let unpairs: Vec<Value> = fixture
        .requests()
        .into_iter()
        .filter(|entry| entry["path"] == "/api/clients/unpair")
        .collect();
    assert_eq!(unpairs.len(), 2, "unpair requests: {unpairs:?}");
    assert_eq!(unpairs[0]["body"], json!({"uuid": OLD_UUID}));
    assert_eq!(unpairs[1]["body"], json!({"uuid": TABLET_UUID}));
    let state = fixture.state_devices();
    assert_eq!(state.len(), 2, "state: {state:?}");
    let uuids: Vec<&str> = state
        .iter()
        .filter_map(|device| device["uuid"].as_str())
        .collect();
    assert!(uuids.contains(&OLD_UUID), "{uuids:?}");
    assert!(uuids.contains(&NEW_UUID), "{uuids:?}");
    assert!(!uuids.contains(&TABLET_UUID), "{uuids:?}");
}

#[test]
fn operation_deadline_during_confirmation_list_read_reports_pairing_timeout() {
    let fixture = Fixture::new(&[
        ("OCD_PAIRING_TIMEOUT_MS", "5000"),
        ("OCD_PAIRING_OPERATION_TIMEOUT_MS", "2500"),
    ]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("list_hang_after_pin");
    let started = Instant::now();
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "confirmation deadline took {:?}",
        started.elapsed()
    );
    assert_eq!(response.status, 504, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_timeout");
    let body = response.json();
    assert_eq!(body["confirmed"], false);
    assert!(body["paired"].is_null());
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([{"name":"phone","uuid":OLD_UUID}]));
    assert_eq!(body["unverified"], json!([]));
    let message = response.error_message();
    assert!(message.contains("was accepted"), "{message}");
    assert!(message.contains("deadline"), "{message}");
    assert!(message.contains("may have been recorded"), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("not answering"), "{message}");
}

#[test]
fn operation_deadline_between_confirmation_polls_reports_pairing_timeout() {
    let fixture = Fixture::new(&[
        ("OCD_PAIRING_OPERATION_TIMEOUT_MS", "1500"),
        ("OCD_PAIRING_CONFIRM_TIMEOUT_MS", "5000"),
    ]);
    fixture.start_console();
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "deck",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "answer_without_device": true,
        "new_uuid": NEW_UUID,
    })]);
    let started = Instant::now();
    let response = fixture.admin("POST", "/consoles/1/pairing/pin", Some(r#"{"pin":"1234"}"#));
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "confirmation deadline took {:?}",
        started.elapsed()
    );
    assert_eq!(response.status, 504, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_timeout");
    assert!(response.error_message().contains("deadline"));
}

#[test]
fn pin_timeout_with_replace_reports_old_devices_remain() {
    let fixture = Fixture::new(&[("OCD_PAIRING_TIMEOUT_MS", "200")]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![json!({
        "id": REQUEST_ONE,
        "name": "tablet",
        "address": "192.168.1.50",
        "expected_pin": "1234",
        "hang": true,
        "new_uuid": NEW_UUID,
    })]);

    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 504, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_timeout");
    let body = response.json();
    assert_eq!(body["confirmed"], false);
    assert!(body["paired"].is_null());
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([{"name":"phone","uuid":OLD_UUID}]));
    assert_eq!(body["unverified"], json!([]));
    let message = response.error_message();
    assert!(message.contains("timed out"), "{message}");
    assert!(message.contains("may have been recorded late"), "{message}");
    assert!(message.contains("phone"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    let state = fixture.state_devices();
    assert_eq!(state.len(), 1, "state: {state:?}");
    assert_eq!(state[0]["uuid"], OLD_UUID);
    assert_eq!(fixture.pinned_requests().len(), 1);
}

#[test]
fn cli_unverified_outcomes_print_facts_and_point_to_devices() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("list_fail_after_pin");
    let out = fixture
        .world
        .ocd(&["console", "pair", "1", "1234", "--replace"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.contains("was accepted"), "{err}");
    assert!(err.contains("may have been recorded"), "{err}");
    assert!(err.contains("phone") && err.contains(OLD_UUID), "{err}");
    assert!(err.contains("ocd console devices 1"), "{err}");
    assert!(!err.contains("1234"), "{err}");
    assert!(!err.contains("unpair"), "{err}");
    assert!(!err.contains("pair again"), "{err}");
}

#[test]
fn conflicting_content_length_headers_are_refused() {
    let f = Fixture::new(&[]);
    f.start_console();
    f.set_control("conflicting_content_length");
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(
        response.error_code(),
        "sunshine_bad_response",
        "{}",
        response.body
    );
    f.clear_control("conflicting_content_length");
    let response = f.admin("GET", "/consoles/1/devices", None);
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn partially_unreadable_list_after_removal_reports_old_unverified_not_replaced() {
    let fixture = Fixture::new(&[]);
    fixture.start_console();
    fixture.set_state_devices(vec![
        json!({"name":"phone","cert":"old-cert","uuid":OLD_UUID,"enabled":"true"}),
    ]);
    fixture.pending(vec![pending_entry(
        REQUEST_ONE,
        "tablet",
        "192.168.1.50",
        "1234",
        &fixture.certs.client_a_cert,
    )]);
    fixture.set_control("list_corrupt_after_unpair");
    let response = fixture.admin(
        "POST",
        "/consoles/1/pairing/pin",
        Some(r#"{"pin":"1234","replace":true}"#),
    );
    assert_eq!(response.status, 502, "{}", response.body);
    assert_eq!(response.error_code(), "pairing_duplicate_cleanup_failed");
    let body = response.json();
    assert_eq!(body["confirmed"], true);
    assert_eq!(body["paired"]["uuid"], NEW_UUID);
    assert_eq!(body["replaced"], json!([]));
    assert_eq!(body["remaining"], json!([]));
    assert_eq!(
        body["unverified"],
        json!([{"name":"phone","uuid":OLD_UUID}])
    );
    let message = response.error_message();
    assert!(message.contains("was paired"), "{message}");
    assert!(message.contains(OLD_UUID), "{message}");
    assert!(message.contains("unverified"), "{message}");
    assert!(message.contains("ocd console devices 1"), "{message}");
    assert!(!message.contains("could not be removed"), "{message}");
    assert!(!message.contains("same certificate"), "{message}");
    assert!(!message.contains("pair again"), "{message}");
}

fn serve_one_admin_answer(env: &TestEnv, status: &str, body: &str) -> std::thread::JoinHandle<()> {
    use std::os::unix::net::UnixListener;
    fs::create_dir_all(env.runtime_dir()).expect("create runtime dir");
    let listener = UnixListener::bind(env.admin_socket()).expect("bind fake admin socket");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept admin request");
        let mut request = [0u8; 4096];
        let _ = stream.read(&mut request);
        stream
            .write_all(response.as_bytes())
            .expect("write fake admin response");
        stream.flush().expect("flush fake admin response");
    })
}

#[test]
fn cli_pair_reports_the_http_failure_when_the_body_is_not_json() {
    let env = TestEnv::new();
    let server = serve_one_admin_answer(&env, "502 Bad Gateway", "not json at all");
    let out = env.ocd(&["console", "pair", "1", "1234"]);
    server.join().expect("join fake admin server");
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: daemon returned HTTP 502: not json at all\n"
    );
}

#[test]
fn cli_pair_keeps_the_original_error_and_the_outcome_fields_on_json_errors() {
    let env = TestEnv::new();
    let body = json!({
        "error": {"code": "pairing_duplicate_cleanup_failed", "message": "original failure text"},
        "console": 1,
        "confirmed": true,
        "paired": {"name": "new-deck", "uuid": NEW_UUID},
        "previously_paired": false,
        "replaced": [{"name": "old-phone", "uuid": OLD_UUID}],
        "remaining": [{"name": "old-tablet", "uuid": TABLET_UUID}],
        "unverified": [{"name": "old-tv", "uuid": "cccccccc-1111-2222-3333-444444444444"}]
    })
    .to_string();
    let server = serve_one_admin_answer(&env, "502 Bad Gateway", &body);
    let out = env.ocd(&["console", "pair", "1", "1234"]);
    server.join().expect("join fake admin server");
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("original failure text"), "{err}");
    assert!(
        err.contains("paired device 'new-deck' with console 1"),
        "{err}"
    );
    assert!(err.contains(&format!("'old-phone' ({OLD_UUID})")), "{err}");
    assert!(
        err.contains(&format!("'old-tablet' ({TABLET_UUID})")),
        "{err}"
    );
    assert!(
        err.contains("'old-tv' (cccccccc-1111-2222-3333-444444444444)"),
        "{err}"
    );
    assert!(err.contains("ocd console devices 1"), "{err}");
    assert!(!err.contains("1234"), "{err}");
}

#[test]
fn cli_pair_accepts_a_success_answer_without_the_confirmed_field() {
    let env = TestEnv::new();
    let body = json!({
        "console": 1,
        "paired": {"name": "deck", "uuid": NEW_UUID, "enabled": true},
        "previously_paired": false,
        "replaced": [],
        "remaining": [],
        "unverified": []
    })
    .to_string();
    let server = serve_one_admin_answer(&env, "200 OK", &body);
    let out = env.ocd(&["console", "pair", "1", "1234"]);
    server.join().expect("join fake admin server");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "paired device 'deck' with console 1\n");
    assert!(stderr(&out).is_empty());
}

#[test]
fn cli_pair_refuses_a_success_status_without_a_named_paired_device() {
    let cases = [
        ("empty object", "{}".to_string()),
        ("empty body", String::new()),
        (
            "paired null with confirmed",
            json!({"console": 1, "confirmed": true, "paired": null}).to_string(),
        ),
        (
            "paired null without confirmed",
            json!({"console": 1, "paired": null}).to_string(),
        ),
        (
            "paired with empty strings",
            json!({
                "console": 1,
                "confirmed": true,
                "paired": {"name": "", "uuid": ""},
                "previously_paired": false,
                "replaced": [],
                "remaining": [],
                "unverified": []
            })
            .to_string(),
        ),
        (
            "paired with empty strings and no confirmed",
            json!({"console": 1, "paired": {"name": "", "uuid": ""}}).to_string(),
        ),
    ];
    for (label, body) in cases {
        let env = TestEnv::new();
        let server = serve_one_admin_answer(&env, "200 OK", &body);
        let out = env.ocd(&["console", "pair", "1", "1234"]);
        server.join().expect("join fake admin server");
        assert_eq!(out.status.code(), Some(1), "{label}");
        assert!(stdout(&out).is_empty(), "{label}: {}", stdout(&out));
        assert_eq!(
            stderr(&out),
            "ocd: the answer didn't say which device was paired; check with: ocd console devices 1\n",
            "{label}"
        );
    }
}

#[test]
fn cli_pair_reports_an_unconfirmed_answer_as_not_confirmed() {
    let env = TestEnv::new();
    let body = json!({
        "console": 1,
        "confirmed": false,
        "paired": null,
        "previously_paired": false,
        "replaced": [],
        "remaining": [],
        "unverified": []
    })
    .to_string();
    let server = serve_one_admin_answer(&env, "200 OK", &body);
    let out = env.ocd(&["console", "pair", "1", "1234"]);
    server.join().expect("join fake admin server");
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    assert_eq!(
        stderr(&out),
        "ocd: pairing for console 1 was not confirmed\n"
    );
}

#[test]
fn cli_pair_never_describes_an_error_without_confirmed_as_confirmed() {
    let env = TestEnv::new();
    let body = json!({
        "error": {
            "code": "pairing_duplicate_cleanup_failed",
            "message": "original failure text"
        },
        "console": 1,
        "paired": {"name": "new-deck", "uuid": NEW_UUID},
        "previously_paired": false,
        "replaced": [{"name": "old-phone", "uuid": OLD_UUID}],
        "remaining": [],
        "unverified": []
    })
    .to_string();
    let server = serve_one_admin_answer(&env, "502 Bad Gateway", &body);
    let out = env.ocd(&["console", "pair", "1", "1234"]);
    server.join().expect("join fake admin server");
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert_eq!(
        err,
        format!(
            "ocd: original failure text; the answer named device 'new-deck'; replaced 1 old device: 'old-phone' ({OLD_UUID})\n"
        )
    );
    assert!(!err.contains("paired device"), "{err}");
    assert!(!err.contains("1234"), "{err}");
}

#[test]
fn cli_pair_prints_only_the_original_error_without_outcome_fields() {
    let env = TestEnv::new();
    let body = json!({
        "error": {
            "code": "console_has_device",
            "message": "console 1 already has a paired device"
        }
    })
    .to_string();
    let server = serve_one_admin_answer(&env, "409 Conflict", &body);
    let out = env.ocd(&["console", "pair", "1", "1234"]);
    server.join().expect("join fake admin server");
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    assert_eq!(stderr(&out), "ocd: console 1 already has a paired device\n");
}
