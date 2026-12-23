mod common;

use common::{stderr, stdout, FakeAvahi, FakePodman, PrivateBus, TestEnv};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_CONSOLE_NAME: &str = "TV comedor";

fn wait_until<F: FnMut() -> bool>(what: &str, mut condition: F) {
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

fn wait_for_path(path: &Path) {
    wait_until(&format!("path {}", path.display()), || path.exists());
}

struct HttpResponse {
    status: u16,
    body: String,
}

impl HttpResponse {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|err| {
            panic!(
                "invalid JSON response ({}): {err}: {}",
                self.status, self.body
            )
        })
    }
}

fn unix_request(socket: &Path, method: &str, target: &str, body: Option<&str>) -> HttpResponse {
    let mut stream = UnixStream::connect(socket).expect("connect admin socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let payload = body.unwrap_or("");
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text.split_once("\r\n\r\n").expect("header end");
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    HttpResponse {
        status,
        body: resp_body.to_string(),
    }
}

fn child_pids_of(root: u32) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some(rest) = stat.rfind(')').map(|index| &stat[index + 2..]) else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let _state = fields.next();
        let Some(ppid) = fields.next().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        children.entry(ppid).or_default().push(pid);
    }
    let mut result = Vec::new();
    let mut stack = children.get(&root).cloned().unwrap_or_default();
    while let Some(pid) = stack.pop() {
        result.push(pid);
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    result
}

fn kill_tree(pid: u32) {
    let descendants = child_pids_of(pid);
    for child in descendants.into_iter().rev() {
        unsafe {
            libc::kill(child as i32, libc::SIGKILL);
        }
    }
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

struct DiscoveryDaemon {
    world: TestEnv,
    fake: FakePodman,
    child: Option<Child>,
    group: PathBuf,
    library: PathBuf,
    lan_file: PathBuf,
    bus_address: Option<String>,
    stderr_path: PathBuf,
}

impl DiscoveryDaemon {
    fn new(name: &str, enabled: bool) -> Self {
        Self::with_consoles(&[(1, name)], enabled)
    }

    fn with_consoles(consoles: &[(u32, &str)], enabled: bool) -> Self {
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
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 102010 + index));
        }
        fs::write(&group, groups).unwrap();
        let subgid = world.temp.path().join("subgid");
        fs::write(&subgid, "tester:100000:65536\n").unwrap();
        let library = world.temp.path().join("steamapps");
        fs::create_dir_all(&library).unwrap();
        let home_a = world.profile_home("a");
        fs::create_dir_all(world.config_dir()).unwrap();
        let discovery = if enabled {
            String::new()
        } else {
            "\n[discovery]\nenabled = false\n".to_string()
        };
        let mut config = format!(
            "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n",
            home_a.display()
        );
        for (index, name) in consoles {
            let port = 28989 + 100 * (*index as u16 - 1);
            config.push_str(&format!(
                "[[consoles]]\nindex = {index}\nname = \"{name}\"\nport = {port}\n"
            ));
        }
        config.push_str(&format!(
            "[library]\nsteamapps = \"{}\"\n{discovery}",
            library.display()
        ));
        fs::write(world.config_path(), config).unwrap();
        let lan_file = world.temp.path().join("lan-interfaces");
        fs::write(&lan_file, "7,9").unwrap();
        let stderr_path = world.temp.path().join("daemon-stderr.log");
        Self {
            world,
            fake,
            child: None,
            group,
            library,
            lan_file,
            bus_address: None,
            stderr_path,
        }
    }

    fn with_bus(mut self, bus: &PrivateBus) -> Self {
        self.bus_address = Some(bus.address.clone());
        self
    }

    fn command(&self) -> Command {
        let mut cmd = self.world.ocd_command(&[]);
        let stderr = fs::File::create(&self.stderr_path).expect("create stderr log");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr));
        let hostdev = self.world.temp.path().join("hostdev");
        let uhid = self.world.temp.path().join("uhid");
        let passwd = self.world.temp.path().join("passwd");
        let subgid = self.world.temp.path().join("subgid");
        cmd.env("OCD_PODMAN", &self.fake.script)
            .env("OCD_HOST_DEV", &hostdev)
            .env("OCD_UHID", &uhid)
            .env("OCD_GPU_DEVICE", "")
            .env("OCD_GROUP_FILE", &self.group)
            .env("OCD_SUBGID_FILE", &subgid)
            .env("OCD_PASSWD_FILE", &passwd)
            .env("OCD_USER", "tester")
            .env("OCD_LIB32_BINDS", "")
            .env("OCD_INSTANCE_ID", "inst-test")
            .env("OCD_PORT_PROBE", "free")
            .env("OCD_RECHECK_INTERVAL_MS", "50")
            .env("OCD_REBUILD_BACKOFF_MS", "20")
            .env("OCD_EVENTS_BACKOFF_MS", "20")
            .env("OCD_DISCOVERY_TICK_MS", "25")
            .env("OCD_DISCOVERY_BACKOFF_MS", "25")
            .env("OCD_DISCOVERY_DBUS_TIMEOUT_MS", "100")
            .env("OCD_TEST_LAN_INTERFACES_FILE", &self.lan_file);
        if let Some(address) = &self.bus_address {
            cmd.env("OCD_TEST_AVAHI_BUS_ADDRESS", address);
        }
        #[cfg(target_os = "linux")]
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
        cmd
    }

    fn start(&mut self) {
        let mut cmd = self.command();
        cmd.arg("serve");
        let child = cmd.spawn().expect("spawn serve");
        self.child = Some(child);
        wait_for_path(&self.world.admin_socket());
        self.wait_ready();
    }

    fn wait_ready(&self) {
        wait_until("daemon ready", || {
            match unix_request(&self.world.admin_socket(), "GET", "/status", None) {
                response if response.status == 200 => response
                    .json()
                    .get("ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                _ => false,
            }
        });
    }

    fn admin(&self, method: &str, target: &str, body: Option<&str>) -> HttpResponse {
        unix_request(&self.world.admin_socket(), method, target, body)
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.world.ocd(args)
    }

    fn start_console(&self) {
        self.start_console_at(1);
    }

    fn start_console_at(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/start"), None);
        assert_eq!(response.status, 200, "start console: {}", response.body);
    }

    fn stop_console_at(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/stop"), None);
        assert_eq!(response.status, 200, "stop console: {}", response.body);
    }

    fn set_lan(&self, spec: &str) {
        fs::write(&self.lan_file, spec).unwrap();
    }

    fn discovery(&self) -> Value {
        let status = self.admin("GET", "/status", None);
        assert_eq!(status.status, 200, "{}", status.body);
        status
            .json()
            .get("discovery")
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn wait_discovery<F: FnMut(&Value) -> bool>(&self, what: &str, mut predicate: F) {
        wait_until(what, || predicate(&self.discovery()));
    }

    fn stderr_text(&self) -> String {
        fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    fn emit_crash(&self) {
        let event = json!({
            "Name": "open-console-1",
            "Status": "died",
            "Type": "container",
            "Attributes": {"open-console.console": "1"}
        })
        .to_string();
        self.fake.remove_container("open-console-1");
        let path = self.fake.control.join("events.emit");
        let tmp = self.fake.control.join("events.emit.tmp");
        fs::write(&tmp, format!("{event}\n")).unwrap();
        fs::rename(&tmp, &path).unwrap();
    }

    fn terminate_gracefully(&mut self) -> Option<std::process::ExitStatus> {
        let child = self.child.as_mut()?;
        let pid = child.id();
        let descendants = child_pids_of(pid);
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        let status = child.wait().expect("wait daemon");
        self.child = None;
        for child_pid in descendants {
            unsafe {
                libc::kill(child_pid as i32, libc::SIGKILL);
            }
        }
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        Some(status)
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            kill_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for DiscoveryDaemon {
    fn drop(&mut self) {
        self.kill();
    }
}

fn expect_single_service(fake: &FakeAvahi, name: &str, port: u16) {
    let services = fake.services();
    assert_eq!(services.len(), 2, "services: {services:?}");
    let mut interfaces: Vec<i32> = services.iter().map(|service| service.interface).collect();
    interfaces.sort_unstable();
    assert_eq!(interfaces, vec![7, 9]);
    for service in &services {
        assert_eq!(service.name, name);
        assert_eq!(service.kind, "_nvstream._tcp");
        assert_eq!(service.protocol, 0);
        assert_eq!(service.flags, 0);
        assert_eq!(service.domain, "");
        assert_eq!(service.host, "");
        assert_eq!(service.port, port);
        assert!(service.txt.is_empty(), "unexpected TXT: {:?}", service.txt);
    }
}

#[test]
fn discovery_announces_on_lan_interfaces_and_withdraws_on_stop() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("console announced", || fake.services().len() == 2);
    expect_single_service(&fake, DEFAULT_CONSOLE_NAME, 28989);
    daemon.wait_discovery("discovery announced", |discovery| {
        discovery["enabled"] == true
            && discovery["state"] == "announced"
            && discovery["consoles"][0]["console"] == 1
            && discovery["consoles"][0]["name"] == DEFAULT_CONSOLE_NAME
            && discovery["consoles"][0]["port"] == 28989
            && discovery["consoles"][0]["state"] == "announced"
            && discovery["consoles"][0]["announced_name"] == DEFAULT_CONSOLE_NAME
    });
    let out = daemon.cli(&["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("discovery\tannounced"), "{text}");
    assert!(
        text.contains(&format!(
            "discovery_console\t1\t{DEFAULT_CONSOLE_NAME}\tannounced"
        )),
        "{text}"
    );

    let response = daemon.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
    wait_until("service withdrawn on stop", || fake.services().is_empty());
    daemon.wait_discovery("discovery idle after stop", |discovery| {
        discovery["state"] == "idle" && discovery["consoles"].as_array().is_some_and(Vec::is_empty)
    });
    assert!(fake.free_count() >= 1, "entry group was not freed");
}

#[test]
fn discovery_withdraws_when_the_console_crashes_and_after_removal() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("console announced", || fake.services().len() == 2);
    daemon.emit_crash();
    wait_until("service withdrawn after crash", || {
        fake.services().is_empty()
    });
    daemon.wait_discovery("console stopped after crash", |discovery| {
        discovery["state"] == "idle" && discovery["consoles"].as_array().is_some_and(Vec::is_empty)
    });

    let out = daemon.cli(&["console", "remove", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(fake.services().is_empty());
    daemon.wait_discovery("removed console absent", |discovery| {
        discovery["state"] == "idle" && discovery["consoles"].as_array().is_some_and(Vec::is_empty)
    });
}

#[test]
fn discovery_reannounces_a_running_console_after_daemon_restart() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("console announced", || fake.services().len() == 2);

    let status = daemon.terminate_gracefully().expect("exit status");
    assert_eq!(status.code(), Some(0));
    wait_until("service gone after daemon exit", || {
        fake.services().is_empty()
    });
    wait_until("admin socket removed", || {
        !daemon.world.admin_socket().exists()
    });

    daemon.fake.set("ps.out", "1\n");
    daemon.start();
    wait_until("console reannounced after restart", || {
        fake.services().len() == 2
    });
    expect_single_service(&fake, DEFAULT_CONSOLE_NAME, 28989);
    daemon.wait_discovery("announced after restart", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"][0]["announced_name"] == DEFAULT_CONSOLE_NAME
    });
}

#[test]
fn discovery_handles_missing_avahi_and_reannounces_when_it_appears() {
    let bus = PrivateBus::start();
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    daemon.wait_discovery("discovery unavailable without Avahi", |discovery| {
        discovery["state"] == "unavailable"
            && discovery["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("Avahi"))
    });
    // The console still works normally while discovery is unavailable.
    let consoles = daemon.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["running"], true);
    wait_until("one clear discovery log line", || {
        let text = daemon.stderr_text();
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| line.contains("discovery") && line.contains("Avahi"))
            .collect();
        lines.len() == 1
    });
    std::thread::sleep(Duration::from_millis(150));
    let text = daemon.stderr_text();
    let lines = text
        .lines()
        .filter(|line| line.contains("discovery") && line.contains("Avahi"))
        .count();
    assert_eq!(lines, 1, "missing-Avahi log line repeated:\n{text}");

    let fake = FakeAvahi::start(&bus);
    wait_until("console announced once Avahi appears", || {
        fake.services().len() == 2
    });
    expect_single_service(&fake, DEFAULT_CONSOLE_NAME, 28989);
    daemon.wait_discovery("announced once Avahi appears", |discovery| {
        discovery["state"] == "announced"
    });
}

#[test]
fn discovery_survives_an_avahi_restart() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("console announced", || fake.services().len() == 2);

    drop(fake);
    daemon.wait_discovery("discovery unavailable after Avahi stops", |discovery| {
        discovery["state"] == "unavailable"
            && discovery["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("Avahi"))
    });
    let consoles = daemon.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["running"], true);

    let restarted = FakeAvahi::start(&bus);
    wait_until("console reannounced after Avahi restart", || {
        restarted.services().len() == 2
    });
    expect_single_service(&restarted, DEFAULT_CONSOLE_NAME, 28989);
    daemon.wait_discovery("announced after Avahi restart", |discovery| {
        discovery["state"] == "announced"
    });
}

#[test]
fn discovery_handles_a_name_collision_without_touching_the_console_name() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    fake.collide_next_commit();
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("alternative service name announced", || {
        fake.services().len() == 2
    });
    expect_single_service(&fake, "TV comedor #2", 28989);
    assert_eq!(fake.alternative_calls(), vec!["TV comedor".to_string()]);
    assert!(fake.reset_count() >= 1, "entry group was not reset");
    daemon.wait_discovery("announced alternative name", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"][0]["announced_name"] == "TV comedor #2"
    });
    assert_eq!(
        daemon.admin("GET", "/consoles", None).json()["consoles"][0]["name"],
        DEFAULT_CONSOLE_NAME
    );
}

#[test]
fn discovery_truncates_long_names_and_keeps_odd_characters_valid() {
    let long_name = "Consola principal del salón de la casa — una televisión muy grande 1";
    assert!(long_name.len() > 63);
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(long_name, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("long name announced", || fake.services().len() == 2);
    let services = fake.services();
    for service in &services {
        assert!(!service.name.is_empty());
        assert!(
            service.name.len() <= 63,
            "service name too long: {} bytes",
            service.name.len()
        );
        assert!(service.name.starts_with("Consola principal del salón"));
    }
    let announced = services[0].name.clone();
    daemon.wait_discovery("long name announced", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"][0]["name"] == long_name
            && discovery["consoles"][0]["announced_name"] == announced
    });
}

#[test]
fn discovery_can_be_disabled_in_config() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, false).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    daemon.wait_discovery("discovery disabled", |discovery| {
        discovery["enabled"] == false && discovery["state"] == "disabled"
    });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(fake.groups_created(), 0);
    assert!(fake.services().is_empty());
    let out = daemon.cli(&["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("discovery\tdisabled"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn discovery_survives_a_missing_system_bus() {
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true);
    daemon.start();
    daemon.start_console();
    daemon.wait_discovery("discovery unavailable without system bus", |discovery| {
        discovery["state"] == "unavailable"
            && discovery["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty())
    });
    let consoles = daemon.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["running"], true);
    let response = daemon.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn discovery_omits_slot_api_and_preserves_existing_fields() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    wait_until("console announced", || fake.services().len() == 2);
    let status = daemon.admin("GET", "/status", None).json();
    assert_eq!(status["ready"], true);
    assert!(status.get("version").is_some());
    assert!(status.get("recheck_interval_ms").is_some());
    assert!(status.get("discovery").is_some());
    let slot = unix_request(&daemon.world.slot_socket(1), "GET", "/session", None);
    assert_eq!(slot.status, 200, "{}", slot.body);
    assert!(!slot.body.contains("discovery"), "{}", slot.body);
    assert!(!slot.body.contains("Avahi"), "{}", slot.body);
    assert!(daemon.library.is_dir());
}

#[test]
fn discovery_announces_two_consoles_with_the_same_name_and_stops_each_independently() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::with_consoles(&[(1, "TV"), (2, "TV")], true).with_bus(&bus);
    daemon.start();
    daemon.start_console_at(1);
    daemon.wait_discovery("console 1 announced as TV", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"][0]["console"] == 1
            && discovery["consoles"][0]["announced_name"] == "TV"
    });
    daemon.start_console_at(2);
    wait_until("both consoles announced", || fake.services().len() == 4);
    let services = fake.services();
    let mut names: Vec<(String, u16)> = services
        .iter()
        .map(|service| (service.name.clone(), service.port))
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(
        names,
        vec![("TV".to_string(), 28989), ("TV #2".to_string(), 29089)]
    );
    daemon.wait_discovery("both consoles announced with distinct names", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"].as_array().is_some_and(|entries| {
                entries.len() == 2
                    && entries[0]["console"] == 1
                    && entries[0]["announced_name"] == "TV"
                    && entries[1]["console"] == 2
                    && entries[1]["announced_name"] == "TV #2"
            })
    });
    let out = daemon.cli(&["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("discovery_console\t1\tTV\tannounced\tTV"),
        "{text}"
    );
    assert!(
        text.contains("discovery_console\t2\tTV\tannounced\tTV #2"),
        "{text}"
    );

    let freed_before = fake.free_count();
    daemon.stop_console_at(1);
    wait_until("console 1 service withdrawn", || {
        let services = fake.services();
        services.len() == 2
            && services
                .iter()
                .all(|service| service.name == "TV #2" && service.port == 29089)
    });
    assert!(
        fake.free_count() > freed_before,
        "stopped console group was not freed"
    );
    daemon.wait_discovery("console 1 no longer listed", |discovery| {
        discovery["consoles"].as_array().is_some_and(|entries| {
            entries.len() == 1
                && entries[0]["console"] == 2
                && entries[0]["announced_name"] == "TV #2"
        })
    });

    daemon.stop_console_at(2);
    wait_until("all services withdrawn", || fake.services().is_empty());
    daemon.wait_discovery("discovery idle", |discovery| discovery["state"] == "idle");
}

#[test]
fn discovery_bounds_retries_under_a_persistent_error_and_isolates_other_consoles() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    // One console uses 3 objects (group + two interfaces); console 2 can
    // create its group but not add a service while the limit stays at 4.
    fake.set_object_limit(4);
    let mut daemon = DiscoveryDaemon::with_consoles(&[(1, "TV"), (2, "TV")], true).with_bus(&bus);
    daemon.start();
    daemon.start_console_at(1);
    wait_until("first console announced", || fake.services().len() == 2);
    daemon.start_console_at(2);
    daemon.wait_discovery("console 2 reports an error", |discovery| {
        discovery["consoles"].as_array().is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry["console"] == 2 && entry["state"] == "error")
        })
    });
    let calls_at_error = fake.entry_group_calls();
    let freed_at_error = fake.free_count();
    std::thread::sleep(Duration::from_millis(350));
    let retry_delta = fake.entry_group_calls() - calls_at_error;
    assert!(
        retry_delta <= 8,
        "persistent error retried without bounded backoff: {retry_delta} calls in 350 ms"
    );
    assert!(
        fake.free_count() > freed_at_error,
        "failed console groups were dropped without Free"
    );
    assert_eq!(
        fake.active_groups(),
        1,
        "failed retries leaked entry groups"
    );
    let services = fake.services();
    assert_eq!(
        services.len(),
        2,
        "other console was affected: {services:?}"
    );
    assert!(services
        .iter()
        .all(|service| service.name == "TV" && service.port == 28989));
    daemon.wait_discovery("mixed discovery state is truthful", |discovery| {
        discovery["state"] == "partial"
            && discovery["consoles"].as_array().is_some_and(|entries| {
                entries.len() == 2
                    && entries[0]["state"] == "announced"
                    && entries[1]["state"] == "error"
            })
    });

    fake.set_object_limit(64);
    wait_until("console 2 announced after the error clears", || {
        fake.services().len() == 4
    });
    daemon.wait_discovery("both consoles announced after recovery", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"].as_array().is_some_and(|entries| {
                entries.len() == 2
                    && entries[0]["announced_name"] == "TV"
                    && entries[1]["announced_name"] == "TV #2"
            })
    });
}

#[test]
fn discovery_recovers_after_a_hanging_avahi_and_reports_running_consoles() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    fake.set_hang(true);
    let mut daemon = DiscoveryDaemon::new(DEFAULT_CONSOLE_NAME, true).with_bus(&bus);
    daemon.start();
    daemon.start_console();
    daemon.wait_discovery("running console reported while Avahi hangs", |discovery| {
        discovery["state"] == "unavailable"
            && discovery["consoles"].as_array().is_some_and(|entries| {
                entries.len() == 1
                    && entries[0]["console"] == 1
                    && entries[0]["name"] == DEFAULT_CONSOLE_NAME
            })
            && discovery["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("timed out") || reason.contains("Avahi"))
    });
    let consoles = daemon.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["running"], true);
    let out = daemon.cli(&["status"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(!text.contains("discovery\tidle"), "{text}");
    assert!(
        text.contains(&format!("discovery_console\t1\t{DEFAULT_CONSOLE_NAME}")),
        "{text}"
    );

    fake.set_hang(false);
    wait_until("console announced after Avahi answers again", || {
        fake.services().len() == 2
    });
    expect_single_service(&fake, DEFAULT_CONSOLE_NAME, 28989);
    daemon.wait_discovery("announced after recovery", |discovery| {
        discovery["state"] == "announced"
            && discovery["consoles"][0]["announced_name"] == DEFAULT_CONSOLE_NAME
    });
}

#[test]
fn discovery_withdraws_a_stopped_console_even_without_lan_interfaces() {
    let bus = PrivateBus::start();
    let fake = FakeAvahi::start(&bus);
    let mut daemon = DiscoveryDaemon::with_consoles(&[(1, DEFAULT_CONSOLE_NAME), (2, "TV")], true)
        .with_bus(&bus);
    daemon.start();
    daemon.start_console_at(1);
    daemon.start_console_at(2);
    wait_until("both consoles announced", || fake.services().len() == 4);

    daemon.set_lan("none");
    daemon.wait_discovery("no LAN interface reported", |discovery| {
        discovery["state"] == "unavailable"
            && discovery["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("LAN"))
    });
    daemon.stop_console_at(1);
    wait_until("stopped console withdrawn without LAN", || {
        let services = fake.services();
        services.len() == 2 && services.iter().all(|service| service.port == 29089)
    });
    daemon.wait_discovery("only running console listed without LAN", |discovery| {
        discovery["consoles"]
            .as_array()
            .is_some_and(|entries| entries.len() == 1 && entries[0]["console"] == 2)
    });

    daemon.stop_console_at(2);
    wait_until("remaining console withdrawn", || fake.services().is_empty());
    daemon.wait_discovery("discovery idle after both stop", |discovery| {
        discovery["state"] == "idle"
    });
}
