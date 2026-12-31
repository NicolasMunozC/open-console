mod common;

use common::{install_proton, make_game_dir, stderr, stdout, FakePodman, TestEnv};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(30);

fn wait_until<F: FnMut() -> bool>(what: &str, mut condition: F) {
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn wait_for_path(path: &Path) {
    wait_until(&format!("path {}", path.display()), || path.exists());
}

#[derive(Debug)]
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

fn unix_request(
    socket: &Path,
    method: &str,
    target: &str,
    body: Option<&str>,
) -> std::io::Result<HttpResponse> {
    let mut stream = UnixStream::connect(socket)?;
    // The admin helpers below wait for daemons busy with rechecks;
    // a fixed short socket timeout made the stop tests flaky under load.
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let payload = body.unwrap_or("");
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no header end"))?;
    let status_line = head.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    Ok(HttpResponse {
        status,
        body: resp_body.to_string(),
    })
}

fn unix_request_timeout(
    socket: &Path,
    method: &str,
    target: &str,
    body: Option<&str>,
    timeout: Duration,
) -> std::io::Result<HttpResponse> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let payload = body.unwrap_or("");
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no header end"))?;
    let status_line = head.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    Ok(HttpResponse {
        status,
        body: resp_body.to_string(),
    })
}

struct WsClient {
    stream: UnixStream,
    buffer: Vec<u8>,
}

impl WsClient {
    fn connect(socket: &Path, target: &str) -> Self {
        let mut stream = UnixStream::connect(socket).expect("connect ws");
        stream
            .write_all(
                format!(
                    "GET {target} HTTP/1.1\r\nHost: ocd\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
                )
                .as_bytes(),
            )
            .expect("write ws handshake");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).expect("read ws handshake");
            assert!(read > 0, "connection closed during ws handshake");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        assert!(
            head.starts_with("HTTP/1.1 101"),
            "ws handshake failed: {head}"
        );
        let leftover = buffer.split_off(header_end);
        Self {
            stream,
            buffer: leftover,
        }
    }

    fn set_timeout(&self, timeout: Duration) {
        self.stream.set_read_timeout(Some(timeout)).unwrap();
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut frame = Vec::new();
        frame.push(0x80 | opcode);
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        self.stream.write_all(&frame)
    }

    fn write_partial_frame(
        &mut self,
        opcode: u8,
        declared_len: usize,
        partial: &[u8],
    ) -> std::io::Result<()> {
        let mut frame = Vec::new();
        frame.push(0x80 | opcode);
        if declared_len < 126 {
            frame.push(0x80 | declared_len as u8);
        } else if declared_len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(declared_len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(declared_len as u64).to_be_bytes());
        }
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        frame.extend_from_slice(&mask);
        for (index, byte) in partial.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        self.stream.write_all(&frame)
    }

    fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        self.write_frame(0x1, text.as_bytes())
    }

    fn wait_closed(&mut self, timeout: Duration) -> bool {
        self.set_timeout(timeout);
        loop {
            match self.read_frame() {
                Ok((0x8, _)) => return true,
                Ok(_) => continue,
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        || err.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return false;
                }
                Err(_) => return true,
            }
        }
    }

    fn read_frame(&mut self) -> std::io::Result<(u8, Vec<u8>)> {
        loop {
            if self.buffer.len() >= 2 {
                let opcode = self.buffer[0] & 0x0f;
                let masked = self.buffer[1] & 0x80 != 0;
                let mut len = (self.buffer[1] & 0x7f) as usize;
                let mut offset = 2;
                if len == 126 {
                    if self.buffer.len() < 4 {
                        offset = usize::MAX;
                    } else {
                        len = u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize;
                        offset = 4;
                    }
                } else if len == 127 {
                    if self.buffer.len() < 10 {
                        offset = usize::MAX;
                    } else {
                        let mut bytes = [0u8; 8];
                        bytes.copy_from_slice(&self.buffer[2..10]);
                        len = u64::from_be_bytes(bytes) as usize;
                        offset = 10;
                    }
                }
                let mask_len = if masked { 4 } else { 0 };
                if offset != usize::MAX && self.buffer.len() >= offset + mask_len + len {
                    let mask_start = offset;
                    let payload_start = offset + mask_len;
                    let mut payload = self.buffer[payload_start..payload_start + len].to_vec();
                    if masked {
                        let mask = self.buffer[mask_start..mask_start + 4].to_vec();
                        for (i, byte) in payload.iter_mut().enumerate() {
                            *byte ^= mask[i % 4];
                        }
                    }
                    self.buffer.drain(..payload_start + len);
                    return Ok((opcode, payload));
                }
            }
            let mut chunk = [0u8; 4096];
            let read = self.stream.read(&mut chunk)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "ws closed",
                ));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    fn read_json(&mut self) -> std::io::Result<Value> {
        loop {
            let (opcode, payload) = self.read_frame()?;
            match opcode {
                0x1 => {
                    let text = String::from_utf8(payload).expect("utf8 event");
                    return Ok(serde_json::from_str(&text).expect("event json"));
                }
                0x8 => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "ws close frame",
                    ))
                }
                _ => {}
            }
        }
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

fn proc_start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    fields.get(19)?.parse().ok()
}

fn processes_in_groups(groups: &[u32]) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some(rest) = stat.rfind(')').map(|index| &stat[index + 2..]) else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let Some(pgrp) = fields.get(2).and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        if groups.contains(&pgrp) {
            found.push(pid);
        }
    }
    found
}

fn kill_process_tree(root: u32, signal: i32) {
    let descendants = child_pids_of(root);
    for pid in descendants.into_iter().rev() {
        unsafe {
            libc::kill(pid as i32, signal);
        }
    }
    unsafe {
        libc::kill(root as i32, signal);
        libc::kill(-(root as i32), signal);
    }
}

fn set_child_lifetime(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn processes_with_cmdline_containing(needle: &str) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        if let Ok(bytes) = fs::read(entry.path().join("cmdline")) {
            let cmdline = String::from_utf8_lossy(&bytes).replace('\0', " ");
            if cmdline.contains(needle) && pid != std::process::id() {
                found.push(pid);
            }
        }
    }
    found
}

struct TestDaemon {
    world: TestEnv,
    fake: FakePodman,
    child: Option<Child>,
    orphan_cleanup: Vec<(u32, u64)>,
    group: PathBuf,
    library: PathBuf,
}

impl TestDaemon {
    fn new() -> Self {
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
        write_manifest(&library, 100, "Fake Game", 10, 4);
        write_manifest(&library, 200, "Second Game", 20, 4);
        let home_a = world.profile_home("a");
        let home_b = world.profile_home("b");
        fs::create_dir_all(world.config_dir()).unwrap();
        fs::write(
            world.config_path(),
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\
                 [[profiles]]\nid = \"b\"\nname = \"Profile B\"\nhome = \"{}\"\n\
                 [[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = 28989\n\
                 [[consoles]]\nindex = 2\nname = \"Sala\"\nport = 29089\n\
                 [library]\nsteamapps = \"{}\"\n",
                home_a.display(),
                home_b.display(),
                library.display()
            ),
        )
        .unwrap();
        Self {
            world,
            fake,
            child: None,
            orphan_cleanup: Vec::new(),
            group,
            library,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = self.world.ocd_command(&[]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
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
            .env("OCD_EVENTS_BACKOFF_MS", "20");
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

    fn pid(&self) -> u32 {
        self.child.as_ref().expect("daemon child").id()
    }

    fn thread_count(&self) -> usize {
        let status = fs::read_to_string(format!("/proc/{}/status", self.pid())).unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("Threads:"))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    }

    fn cpu_ticks(&self) -> u64 {
        let stat = fs::read_to_string(format!("/proc/{}/stat", self.pid())).unwrap();
        let rest = &stat[stat.rfind(')').unwrap() + 2..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        (11..=14)
            .map(|index| fields[index].parse::<u64>().unwrap())
            .sum()
    }

    fn cpu_time(&self) -> Duration {
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as u64;
        Duration::from_secs_f64(self.cpu_ticks() as f64 / hz as f64)
    }

    fn rss_kb(&self) -> usize {
        let status = fs::read_to_string(format!("/proc/{}/status", self.pid())).unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }

    fn start(&mut self) {
        self.start_with(|_| {});
    }

    fn start_with(&mut self, extra: impl FnOnce(&mut Command)) {
        let mut cmd = self.command();
        cmd.arg("serve");
        extra(&mut cmd);
        let child = cmd.spawn().expect("spawn serve");
        self.child = Some(child);
        wait_for_path(&self.world.admin_socket());
        self.wait_ready();
    }

    fn wait_ready(&self) {
        wait_until("daemon ready", || {
            match unix_request(&self.world.admin_socket(), "GET", "/status", None) {
                Ok(response) if response.status == 200 => response
                    .json()
                    .get("ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                _ => false,
            }
        });
    }

    fn admin(&self, method: &str, target: &str, body: Option<&str>) -> HttpResponse {
        unix_request(&self.world.admin_socket(), method, target, body).expect("admin request")
    }

    fn slot(&self, console: u32, method: &str, target: &str, body: Option<&str>) -> HttpResponse {
        unix_request(&self.world.slot_socket(console), method, target, body).expect("slot request")
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.world.ocd(args)
    }

    fn start_console(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/start"), None);
        assert_eq!(
            response.status, 200,
            "start console {console}: {}",
            response.body
        );
    }

    fn pick(&self, console: u32, profile: &str) {
        let body = json!({"profile": profile}).to_string();
        let response = self.admin("POST", &format!("/consoles/{console}/profile"), Some(&body));
        assert_eq!(response.status, 200, "pick {profile}: {}", response.body);
    }

    fn session_state(&self, console: u32) -> Value {
        self.admin("GET", "/consoles", None)
            .json()
            .get("consoles")
            .and_then(Value::as_array)
            .and_then(|consoles| {
                consoles.iter().find(|entry| {
                    entry.get("index").and_then(Value::as_u64) == Some(console as u64)
                })
            })
            .and_then(|entry| entry.get("session"))
            .cloned()
            .expect("console session")
    }

    fn config_text(&self) -> String {
        fs::read_to_string(self.world.config_path()).unwrap()
    }

    fn write_config(&self, text: &str) {
        fs::write(self.world.config_path(), text).unwrap();
    }

    fn emit_events(&self, lines: &[&str]) {
        let path = self.fake.control.join("events.emit");
        let tmp = self.fake.control.join("events.emit.tmp");
        fs::write(&tmp, format!("{}\n", lines.join("\n"))).unwrap();
        fs::rename(&tmp, &path).unwrap();
        wait_until("events consumed", || !path.exists());
    }

    fn events_pid(&self) -> u32 {
        fs::read_to_string(self.fake.control.join("events.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    fn events_invocations(&self) -> usize {
        fs::read_to_string(self.fake.control.join("events.starts"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn dead_pid(pid: u32) -> bool {
        !Path::new(&format!("/proc/{pid}")).exists()
    }

    fn with_before_library(&self, base: &str, extra: &str) -> String {
        let marker = "[library]";
        match base.find(marker) {
            Some(position) => format!("{}{}{}", &base[..position], extra, &base[position..]),
            None => format!("{base}{extra}"),
        }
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
            let tracked: Vec<(u32, u64)> = child_pids_of(pid)
                .into_iter()
                .filter_map(|pid| proc_start_time(pid).map(|start| (pid, start)))
                .collect();
            kill_process_tree(pid, libc::SIGKILL);
            let _ = child.kill();
            let _ = child.wait();
            for _ in 0..100 {
                if tracked
                    .iter()
                    .all(|(pid, start)| proc_start_time(*pid) != Some(*start))
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            for (pid, start) in tracked {
                if proc_start_time(pid) == Some(start) {
                    unsafe {
                        libc::kill(pid as i32, libc::SIGKILL);
                    }
                }
            }
        }
        self.cleanup_orphans();
    }

    fn kill_daemon_only(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            self.orphan_cleanup.extend(
                child_pids_of(pid)
                    .into_iter()
                    .filter_map(|pid| proc_start_time(pid).map(|start| (pid, start))),
            );
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }

    fn cleanup_orphans(&mut self) {
        let pids: Vec<(u32, u64)> = std::mem::take(&mut self.orphan_cleanup);
        for (pid, start) in pids {
            // Only kill the exact process identity we captured: under load a
            // pid can exit and be reused by another test's daemon or helper.
            if proc_start_time(pid) == Some(start) {
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
        }
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.kill();
    }
}

fn write_manifest(library: &Path, appid: u32, name: &str, build: u64, flags: u64) {
    fs::write(
        library.join(format!("appmanifest_{appid}.acf")),
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\"{appid}\"\n\t\"name\"\t\"{name}\"\n\t\"installdir\"\t\"{name}\"\n\t\"buildid\"\t\"{build}\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"{flags}\"\n}}\n"
        ),
    )
    .unwrap();
}

#[test]
fn serve_cli_reports_no_daemon_with_exit_code_1() {
    let fixture = TestDaemon::new();
    let out = fixture.cli(&["status"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = stderr(&out);
    assert!(err.starts_with("ocd: "), "{err}");
    assert!(err.contains("no daemon"), "{err}");
    assert!(err.contains("ocd.sock"), "{err}");
    for args in [
        &["console", "start", "1"][..],
        &["console", "stop", "1"][..],
        &["console", "recheck", "1"][..],
        &["session", "pick", "1", "a"][..],
        &["session", "release", "1"][..],
        &["session", "launch", "1", "steam", "100"][..],
        &["games"][..],
    ] {
        let out = fixture.cli(args);
        assert_eq!(out.status.code(), Some(1), "args: {args:?}");
        assert!(out.stdout.is_empty(), "args: {args:?}");
        assert!(
            stderr(&out).contains("no daemon"),
            "args: {args:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn serve_starts_serves_status_and_permissions() {
    let mut fixture = TestDaemon::new();
    fixture.start();
    for console in [1, 2] {
        wait_for_path(&fixture.world.slot_socket(console));
    }
    assert!(fixture.world.admin_socket().as_os_str().len() <= 108);
    assert!(fixture.world.slot_socket(1).as_os_str().len() <= 108);
    let out = fixture.cli(&["status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("TV comedor"), "{text}");
    assert!(text.contains("Profile A"), "{text}");
    assert_eq!(
        fs::metadata(fixture.world.runtime_dir())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(fixture.world.admin_socket())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(fixture.world.slot_socket(1))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    fixture.terminate_gracefully();
}

fn assert_error(response: &HttpResponse, status: u16, code: &str) {
    assert_eq!(response.status, status, "body: {}", response.body);
    let value = response.json();
    let error = value.get("error").expect("error object");
    assert_eq!(
        error.get("code").and_then(Value::as_str),
        Some(code),
        "{}",
        response.body
    );
    assert!(error
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|m| !m.is_empty()));
}

#[test]
fn cli_and_all_routes_work_over_unix_sockets() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });

    // Status and list routes.
    let status = f.admin("GET", "/status", None);
    assert_eq!(status.status, 200);
    assert_eq!(
        status.json().get("ready").and_then(Value::as_bool),
        Some(true)
    );
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["name"], "TV comedor");
    assert_eq!(consoles["consoles"][0]["running"], false);
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"][0]["state"], "free");
    assert!(profiles["profiles"][0].get("home").is_none());

    // CLI start and lifecycle errors.
    let out = f.cli(&["console", "start", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "started console 1\n");
    let out = f.cli(&["console", "start", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("already running"), "{}", stderr(&out));
    let out = f.cli(&["console", "start", "abc"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("usage: ocd"), "{}", stderr(&out));
    let out = f.cli(&["console", "start"]);
    assert_eq!(out.status.code(), Some(2));

    // Slot session empty and launch without profile.
    let session = f.slot(1, "GET", "/session", None);
    assert_eq!(session.status, 200);
    assert_eq!(session.json()["session"]["state"], "idle");
    let response = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_error(&response, 409, "launch_requires_active");

    // Pick over CLI, profile in use data on both sockets.
    let out = f.cli(&["session", "pick", "1", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "picked profile 'a' for console 1\n");
    assert_eq!(f.session_state(1)["state"], "active");
    assert_eq!(f.session_state(1)["profile"], "a");
    let admin_profiles = f.admin("GET", "/profiles", None);
    assert!(admin_profiles.body.contains("\"state\":\"in_use\""));
    assert!(admin_profiles.body.contains("en uso en TV comedor"));
    let slot2 = f.slot(2, "GET", "/profiles", None);
    assert_eq!(slot2.status, 200);
    assert!(
        slot2.body.contains("en uso en TV comedor"),
        "{}",
        slot2.body
    );
    assert!(
        slot2.body.contains("\"console_name\":\"TV comedor\""),
        "{}",
        slot2.body
    );
    let home_a = f.world.profile_home("a");
    assert!(
        !slot2.body.contains(&home_a.display().to_string()),
        "{}",
        slot2.body
    );
    let home_text = f.world.home.display().to_string();
    assert!(!slot2.body.contains(&home_text), "{}", slot2.body);

    // Two consoles: second pick is refused with the display name.
    f.start_console(2);
    let refused = f.slot(2, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_error(&refused, 409, "profile_in_use");
    assert!(
        refused.body.contains("en uso en TV comedor"),
        "{}",
        refused.body
    );
    let response = f.slot(
        2,
        "POST",
        "/session/profile",
        Some(r#"{"profile":"missing"}"#),
    );
    assert_error(&response, 404, "profile_not_found");

    // Games and launch.
    let games = f.slot(1, "GET", "/games", None).json();
    assert_eq!(games["games"].as_array().unwrap().len(), 2);
    assert_eq!(games["games"][0]["source"], "steam");
    let out = f.cli(&["games"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    assert!(listed.contains("steam\t100\tFake Game"), "{listed}");
    assert!(listed.contains("steam\t200\tSecond Game"), "{listed}");
    let response = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let admin_launch = f.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(admin_launch.status, 200, "{}", admin_launch.body);
    let out = f.cli(&["session", "launch", "1", "steam", "100"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let calls = f.fake.invocations();
    let launch_call = calls
        .iter()
        .find(|call| call.iter().any(|arg| arg == "launch"))
        .expect("launch invocation");
    assert!(
        launch_call.windows(2).any(|w| w == ["steam", "100"]),
        "{launch_call:?}"
    );
    let response = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"other","id":"100"}"#),
    );
    assert_error(&response, 400, "invalid_game_source");
    let response = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":""}"#),
    );
    assert_error(&response, 400, "bad_request");

    // Successful admin recheck on an active console.
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    );
    let rechecked = f.admin("POST", "/consoles/1/recheck", None);
    assert_eq!(rechecked.status, 200, "{}", rechecked.body);
    assert_eq!(rechecked.json()["outcome"], "active");
    assert_eq!(rechecked.json()["profile"], "a");

    // Release over CLI and errors.
    let out = f.cli(&["session", "release", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(f.session_state(1)["state"], "idle");
    let out = f.cli(&["session", "release", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("no active"), "{}", stderr(&out));
    let response = f.slot(1, "POST", "/session/profile", Some("{bad"));
    assert_error(&response, 400, "invalid_json");

    // Stop and recheck.
    let out = f.cli(&["console", "stop", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        false
    );
    let out = f.cli(&["console", "recheck", "1"]);
    assert_eq!(out.status.code(), Some(1));
    let response = f.admin("POST", "/consoles/1/recheck", None);
    assert_error(&response, 409, "console_not_unknown");

    // Unknown console/profile and method/route errors.
    let response = f.admin("POST", "/consoles/3/start", None);
    assert_error(&response, 404, "console_not_found");
    let response = f.admin("POST", "/consoles/9/start", None);
    assert_error(&response, 400, "invalid_console_index");
    let response = f.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_error(&response, 409, "console_not_running");
    let response = f.admin("DELETE", "/status", None);
    assert_error(&response, 405, "method_not_allowed");
    let response = f.admin("GET", "/no-such-route", None);
    assert_error(&response, 404, "not_found");

    // Slot isolation: admin routes do not exist on the slot socket.
    let response = f.slot(1, "GET", "/consoles", None);
    assert_error(&response, 404, "not_found");
    let response = f.slot(1, "POST", "/config/reload", None);
    assert_error(&response, 404, "not_found");
    let response = f.slot(1, "POST", "/consoles/2/start", None);
    assert_error(&response, 404, "not_found");
}

#[test]
fn body_limit_and_read_timeout_are_enforced_without_timing_out_operations() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_READ_TIMEOUT_MS", "200");
    });

    // Body larger than the limit.
    let big = "x".repeat(64 * 1024 + 1);
    let body = format!(r#"{{"profile":"{big}"}}"#);
    let response = f.admin("POST", "/config/reload", Some(&body));
    assert_error(&response, 413, "body_too_large");

    // Slow body read times out with 408.
    let socket = f.world.admin_socket();
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .write_all(
            b"POST /consoles/1/profile HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 100\r\n\r\n{",
        )
        .unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut data = Vec::new();
    stream.read_to_end(&mut data).unwrap();
    let text = String::from_utf8_lossy(&data);
    assert!(text.contains(" 408 "), "{text}");
    assert!(text.contains("request_timeout"), "{text}");

    // Partial headers time out and the server closes the connection.
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .write_all(b"GET /status HTTP/1.1\r\nHost: ocd\r\n")
        .unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut buf = [0u8; 64];
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        if Instant::now() > deadline {
            panic!("partial headers were not timed out");
        }
    }

    // A slow operation is not cancelled by the short read timeout.
    f.start_console(1);
    f.fake.set("oc-profile.pick.gate", "1");
    let body = r#"{"profile":"a"}"#.to_string();
    let admin_socket = f.world.admin_socket();
    let handle = thread::spawn(move || {
        unix_request(&admin_socket, "POST", "/consoles/1/profile", Some(&body))
            .expect("pick request")
    });
    let started = f.fake.control.join("oc-profile.pick.started");
    wait_for_path(&started);
    assert_eq!(f.admin("GET", "/status", None).status, 200);
    assert_eq!(f.slot(2, "GET", "/profiles", None).status, 200);
    let opened = Instant::now();
    wait_until("operation longer than read timeout", || {
        opened.elapsed() > Duration::from_millis(350)
    });
    f.fake.clear("oc-profile.pick.gate");
    let response = handle.join().unwrap();
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(f.session_state(1)["state"], "active");
}

#[test]
fn second_daemon_is_refused_and_stale_socket_is_replaced_after_crash() {
    let mut f = TestDaemon::new();
    f.start();
    let mut second = f.command();
    second.arg("serve");
    let output = second.output().expect("run second daemon");
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("already running"), "{err}");
    assert_eq!(f.admin("GET", "/status", None).status, 200);

    // Crash leaves the socket file behind; the next daemon replaces it.
    f.kill();
    assert!(f.world.admin_socket().exists());
    f.start();
    assert_eq!(f.admin("GET", "/status", None).status, 200);
    assert_eq!(f.slot(1, "GET", "/session", None).status, 200);
}

#[test]
fn sigterm_shuts_down_cleanly_and_leaves_console_running() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    let status_file = f.fake.control.join("status-open-console-1.json");
    fs::write(
        &status_file,
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    )
    .unwrap();
    f.fake.set("ps.out", "1\n");
    let status = f.terminate_gracefully().expect("exit status");
    assert_eq!(status.code(), Some(0));
    assert!(!f.world.admin_socket().exists());
    assert!(!f.world.slot_socket(1).exists());
    assert!(f.fake.control.join("containers/open-console-1").exists());

    // Restart with the container still running: rebuild restores the session.
    let run_calls_before = f
        .fake
        .invocations()
        .iter()
        .filter(|c| c[0] == "run")
        .count();
    f.start();
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["running"], true);
    assert_eq!(consoles["consoles"][0]["session"]["state"], "active");
    assert_eq!(consoles["consoles"][0]["session"]["profile"], "a");
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"][0]["state"], "in_use");
    let run_calls_after = f
        .fake
        .invocations()
        .iter()
        .filter(|c| c[0] == "run")
        .count();
    assert_eq!(run_calls_before, run_calls_after);
}

#[test]
fn rebuild_retries_while_podman_is_not_answering_and_returns_503_meanwhile() {
    let mut f = TestDaemon::new();
    f.fake.set("ps.rc", "125");
    f.fake.set("ps.stderr", "podman socket unavailable\n");
    let mut cmd = f.command();
    cmd.arg("serve");
    let child = cmd.spawn().expect("spawn serve");
    f.child = Some(child);
    wait_for_path(&f.world.admin_socket());
    wait_until("rebuild error reported", || {
        match unix_request(&f.world.admin_socket(), "GET", "/status", None) {
            Ok(response) if response.status == 200 => {
                let value = response.json();
                value["ready"] == false && value["rebuild_error"].is_string()
            }
            _ => false,
        }
    });
    let status = f.admin("GET", "/status", None).json();
    assert_eq!(status["ready"], false);
    let response = f.admin("GET", "/consoles", None);
    assert_error(&response, 503, "daemon_not_ready");
    let slot_response = f.slot(1, "GET", "/profiles", None);
    assert_error(&slot_response, 503, "daemon_not_ready");
    let out = f.cli(&["status"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).contains("ready\tno"), "{}", stdout(&out));

    f.fake.clear("ps.rc");
    f.wait_ready();
    assert_eq!(f.admin("GET", "/consoles", None).status, 200);
    assert_eq!(f.slot(1, "GET", "/profiles", None).status, 200);
}

#[test]
fn two_consoles_racing_for_a_profile_have_exactly_one_winner() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.start_console(2);
    f.fake.set("oc-profile.pick.gate", "1");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut handles = Vec::new();
    for console in [1u32, 2] {
        let tx = tx.clone();
        let socket = f.world.slot_socket(console);
        let body = r#"{"profile":"a"}"#.to_string();
        handles.push(thread::spawn(move || {
            let response = unix_request(&socket, "POST", "/session/profile", Some(&body))
                .expect("pick request");
            tx.send((console, response)).unwrap();
        }));
    }
    drop(tx);
    wait_for_path(&f.fake.control.join("oc-profile.pick.started"));
    let first = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("loser response");
    assert_error(&first.1, 409, "profile_in_use");
    assert!(first.1.body.contains("en uso en"), "{}", first.1.body);
    f.fake.clear("oc-profile.pick.gate");
    let second = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("winner response");
    assert_eq!(second.1.status, 200, "{}", second.1.body);
    for handle in handles {
        handle.join().unwrap();
    }
    let winner = second.0;
    let loser = first.0;
    assert_ne!(winner, loser);
    assert_eq!(f.session_state(winner)["state"], "active");
    assert_eq!(f.session_state(winner)["profile"], "a");
    assert_eq!(f.session_state(loser)["state"], "idle");
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"][0]["state"], "in_use");
    assert_eq!(profiles["profiles"][0]["console"], winner);
}

#[test]
fn client_disconnect_during_slow_pick_does_not_cancel_or_drop_the_ticket() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.fake.set("oc-profile.pick.gate", "1");
    let mut stream = UnixStream::connect(f.world.admin_socket()).unwrap();
    let body = r#"{"profile":"a"}"#;
    let request = format!(
        "POST /consoles/1/profile HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    wait_for_path(&f.fake.control.join("oc-profile.pick.started"));
    drop(stream);
    f.fake.clear("oc-profile.pick.gate");
    wait_until("active session after disconnect", || {
        f.session_state(1)["state"] == "active"
    });
    assert_eq!(f.session_state(1)["profile"], "a");
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"][0]["state"], "in_use");
    let response = f.admin("DELETE", "/consoles/1/profile", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(f.session_state(1)["state"], "idle");
}

#[test]
fn events_start_with_a_snapshot_then_state_changes_without_gap() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    let mut admin_ws = WsClient::connect(&f.world.admin_socket(), "/events");
    let first = admin_ws.read_json().expect("admin snapshot");
    assert_eq!(first["type"], "snapshot");
    assert_eq!(first["snapshot"]["ready"], true);
    let first_seq = first["seq"].as_u64().unwrap();
    assert!(first["snapshot"]["consoles"].as_array().unwrap()[0]["running"] == true);

    let mut slot_ws = WsClient::connect(&f.world.slot_socket(1), "/events");
    let slot_first = slot_ws.read_json().expect("slot snapshot");
    assert_eq!(slot_first["type"], "snapshot");
    assert_eq!(slot_first["snapshot"]["session"]["state"], "idle");
    assert_eq!(slot_first["snapshot"]["console_name"], "TV comedor");
    assert!(!slot_ws.buffer.is_empty() || slot_first["snapshot"].is_object());
    let home_a = f.world.profile_home("a");
    assert!(!slot_first
        .to_string()
        .contains(&home_a.display().to_string()));

    f.pick(1, "a");
    let admin_starting = admin_ws.read_json().expect("admin starting event");
    assert_eq!(admin_starting["type"], "state");
    assert!(admin_starting["seq"].as_u64().unwrap() > first_seq);
    assert_eq!(
        admin_starting["snapshot"]["consoles"][0]["session"]["state"],
        "starting"
    );
    assert_eq!(admin_starting["snapshot"]["profiles"][0]["state"], "in_use");
    let admin_event = admin_ws.read_json().expect("admin active event");
    assert_eq!(admin_event["type"], "state");
    assert_eq!(
        admin_event["snapshot"]["consoles"][0]["session"]["state"],
        "active"
    );

    let slot_starting = slot_ws.read_json().expect("slot starting event");
    assert_eq!(slot_starting["type"], "state");
    assert_eq!(slot_starting["snapshot"]["session"]["state"], "starting");
    let slot_event = slot_ws.read_json().expect("slot active event");
    assert_eq!(slot_event["type"], "state");
    assert_eq!(slot_event["snapshot"]["session"]["state"], "active");
    assert_eq!(slot_event["snapshot"]["session"]["profile"], "a");
    assert_eq!(slot_event["snapshot"]["profiles"][0]["state"], "in_use");
    assert!(!slot_event
        .to_string()
        .contains(&home_a.display().to_string()));
}

#[test]
fn background_recheck_updates_active_console_and_publishes_library_warnings() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    let snapshot = ws.read_json().expect("snapshot");
    assert_eq!(snapshot["type"], "snapshot");
    assert_eq!(
        snapshot["snapshot"]["consoles"][0]["session"]["state"],
        "active"
    );

    // Make the console report a dead profile session (StartFailed).
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":false,"session_ready":true,"busy":false}"#,
    );
    wait_until("start_failed event", || match ws.read_json() {
        Ok(event) => {
            event["type"] == "state"
                && event["snapshot"]["consoles"][0]["session"]["state"] == "start_failed"
        }
        Err(_) => false,
    });

    // Re-activate via admin pick? StartFailed requires release; make it idle via release+pick.
    let response = f.admin("DELETE", "/consoles/1/profile", None);
    assert_eq!(response.status, 200, "{}", response.body);
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":null,"running":false,"session_ready":true,"busy":false}"#,
    );
    f.pick(1, "a");
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    );

    // Change the library manifest while mounted; a warning event arrives.
    write_manifest(&f.library, 100, "Fake Game", 11, 4);
    wait_until("library warning event", || loop {
        match ws.read_json() {
            Ok(event) => {
                if event["type"] == "state" {
                    continue;
                }
                if event["type"] == "library_warning" {
                    assert_eq!(event["warning"]["kind"], "changed");
                    assert_eq!(event["warning"]["appid"], 100);
                    assert_eq!(event["warning"]["old_build_id"], 10);
                    assert_eq!(event["warning"]["new_build_id"], 11);
                    return true;
                }
            }
            Err(_) => return false,
        }
    });
}

#[test]
fn background_recheck_resolves_unknown_console_after_restart() {
    let f = TestDaemon::new();
    f.fake.create_container(
        "open-console-1",
        "id-1",
        &[
            ("open-console.console", "1"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-test"),
            ("open-console.contract", "5"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
        ],
    );
    f.fake.set("ps.out", "1\n");
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":null,"running":false,"session_ready":true,"busy":true}"#,
    );
    let mut f = f;
    f.start();
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["session"]["state"], "unknown");
    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    let snapshot = ws.read_json().expect("snapshot");
    assert_eq!(
        snapshot["snapshot"]["consoles"][0]["session"]["state"],
        "unknown"
    );

    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    );
    wait_until("resolved unknown", || match ws.read_json() {
        Ok(event) => {
            event["type"] == "state"
                && event["snapshot"]["consoles"][0]["session"]["state"] == "active"
                && event["snapshot"]["consoles"][0]["session"]["profile"] == "a"
        }
        Err(_) => false,
    });
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["session"]["state"], "active");
}

#[test]
fn config_reload_is_validated_atomically_and_applies_added_entries() {
    let mut f = TestDaemon::new();
    f.start();
    let base = f.config_text();

    // Invalid whole config is rejected and leaves current config untouched.
    f.write_config("[[profiles]]\nid = \"BAD ID\"\nname = \"x\"\nhome = \"/tmp/x\"\n");
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_error(&response, 400, "invalid_config");
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 2);
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    f.write_config(&base);

    // Add profile c and console 3, remove idle console 2, rename console 3.
    let home_c = f.world.profile_home("c");
    let extra = format!(
        "[[profiles]]\nid = \"c\"\nname = \"Profile C\"\nhome = \"{}\"\n[[consoles]]\nindex = 3\nname = \"Cocina\"\nport = 29189\n",
        home_c.display()
    );
    let without_two = base.lines().collect::<Vec<_>>().join("\n");
    let without_two = without_two.replace(
        "[[consoles]]\nindex = 2\nname = \"Sala\"\nport = 29089\n",
        "",
    );
    let candidate = f.with_before_library(&without_two, &extra);
    f.write_config(&candidate);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["reloaded"], true);
    let profiles = f.admin("GET", "/profiles", None).json();
    let ids: Vec<&str> = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["a", "b", "c"]);
    let consoles = f.admin("GET", "/consoles", None).json();
    let indexes: Vec<u64> = consoles["consoles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["index"].as_u64().unwrap())
        .collect();
    assert_eq!(indexes, vec![1, 3]);
    wait_for_path(&f.world.slot_socket(3));
    wait_until("slot 2 socket removed", || !f.world.slot_socket(2).exists());
    assert_eq!(f.slot(3, "GET", "/profiles", None).status, 200);
    let slot_profiles = f.slot(3, "GET", "/profiles", None).json();
    assert!(slot_profiles.to_string().contains("Profile C"));
}

#[test]
fn reload_refuses_changes_in_use_and_cli_reports_refusal() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    let base = f.config_text();

    // Removing a profile in use is refused.
    let without_a = base.replace(
        &format!(
            "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n",
            f.world.profile_home("a").display()
        ),
        "",
    );
    f.write_config(&without_a);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_error(&response, 409, "config_in_use");
    assert!(
        response.body.contains("profile 'a' is in use"),
        "{}",
        response.body
    );
    assert_eq!(
        f.admin("GET", "/profiles", None).json()["profiles"][0]["id"],
        "a"
    );
    assert_eq!(
        f.admin("GET", "/profiles", None).json()["profiles"][0]["state"],
        "in_use"
    );

    // Changing a profile in use is refused too.
    let renamed_a = base.replace("name = \"Profile A\"", "name = \"Profile A2\"");
    f.write_config(&renamed_a);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_error(&response, 409, "config_in_use");
    assert!(
        response.body.contains("profile 'a' is in use"),
        "{}",
        response.body
    );
    f.write_config(&base);

    // Removing or changing a console in use is refused.
    let without_one = base.replace(
        "[[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = 28989\n",
        "",
    );
    f.write_config(&without_one);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_error(&response, 409, "config_in_use");
    assert!(
        response.body.contains("console 1 is in use"),
        "{}",
        response.body
    );
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    f.write_config(&base);
    let renamed_one = base.replace("name = \"TV comedor\"", "name = \"TV\"");
    f.write_config(&renamed_one);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_error(&response, 409, "config_in_use");
    assert!(
        response.body.contains("console 1 is in use"),
        "{}",
        response.body
    );
    f.write_config(&base);

    // Changing the library while a console has it mounted is refused.
    let other_library = f.world.temp.path().join("other-steamapps");
    fs::create_dir_all(&other_library).unwrap();
    let changed_library = base.replace(
        &f.library.display().to_string(),
        &other_library.display().to_string(),
    );
    f.write_config(&changed_library);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_error(&response, 409, "config_in_use");
    assert!(
        response
            .body
            .contains("Steam library configuration is in use"),
        "{}",
        response.body
    );
    f.write_config(&base);

    // CLI remove of a console in use reports the daemon refusal and restores the file.
    let out = f.cli(&["console", "remove", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("console 1 is in use"),
        "{}",
        stderr(&out)
    );
    assert!(f.config_text().contains("index = 1"));
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        true
    );

    // CLI add of an unused profile is applied by the running daemon.
    let home_c = f.world.profile_home("c");
    let out = f.cli(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        &home_c.display().to_string(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 3);
    assert_eq!(profiles["profiles"][2]["id"], "c");

    // CLI remove of an idle console is applied and its socket disappears.
    let out = f.cli(&["console", "remove", "2"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    wait_until("slot 2 socket removed after cli", || {
        !f.world.slot_socket(2).exists()
    });

    // CLI add of a console is applied by the daemon and gets a slot socket.
    let out = f.cli(&["console", "add", "--name", "Extra"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("added console 2"), "{}", stdout(&out));
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"].as_array().unwrap().len(), 2);
    assert_eq!(consoles["consoles"][1]["name"], "Extra");
    wait_for_path(&f.world.slot_socket(2));
}

#[test]
fn slow_event_client_is_dropped_without_blocking_fast_client_or_requests() {
    let mut f = TestDaemon::new();
    let mut base = f.config_text();
    let mut extra = String::new();
    let profiles_dir = f.world.temp.path().join("profiles");
    for index in 0..120 {
        let id = format!("p{index:03}");
        let home = profiles_dir.join(&id);
        extra.push_str(&format!(
            "[[profiles]]\nid = \"{id}\"\nname = \"Long Profile Name Number {index:03} For Event Payload Size\"\nhome = \"{}\"\n",
            home.display()
        ));
    }
    base = f.with_before_library(&base, &extra);
    f.write_config(&base);
    f.start_with(|cmd| {
        cmd.env("OCD_EVENT_QUEUE_CAPACITY", "2");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "5000");
    });
    let mut slow = WsClient::connect(&f.world.admin_socket(), "/events");
    slow.set_timeout(Duration::from_millis(500));
    let fast = WsClient::connect(&f.world.admin_socket(), "/events");
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_reader = done.clone();
    let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
    let seen_reader = seen.clone();
    let fast_handle = thread::spawn(move || {
        let mut fast = fast;
        fast.set_timeout(Duration::from_millis(100));
        while !done_reader.load(std::sync::atomic::Ordering::Relaxed) {
            match fast.read_json() {
                Ok(event) => {
                    if event["type"] == "state" {
                        seen_reader
                            .lock()
                            .unwrap()
                            .push(event["seq"].as_u64().unwrap());
                    }
                }
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        || err.kind() == std::io::ErrorKind::TimedOut => {}
                Err(_) => break,
            }
        }
        fast
    });
    for round in 0..80 {
        let renamed = base.replace(
            "name = \"Sala\"",
            &format!("name = \"Sala {round} really long console display name for payload\""),
        );
        f.write_config(&renamed);
        let response = f.admin("POST", "/config/reload", Some(""));
        assert_eq!(response.status, 200, "round {round}: {}", response.body);
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _fast = fast_handle.join().unwrap();
    let seqs = seen.lock().unwrap().clone();
    assert!(!seqs.is_empty(), "fast client received no events");
    assert_eq!(f.admin("GET", "/status", None).status, 200);

    // The slow subscriber must have been dropped and its socket closed.
    let dropped = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut chunk = [0u8; 8192];
            match slow.stream.read(&mut chunk) {
                Ok(0) => break true,
                Ok(_) => {
                    if Instant::now() > deadline {
                        break false;
                    }
                }
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        || err.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if Instant::now() > deadline {
                        break false;
                    }
                }
                Err(_) => break true,
            }
        }
    };
    assert!(dropped, "slow event client was not dropped");
}

#[test]
fn connections_per_socket_are_bounded_and_sockets_are_independent() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_MAX_CONNECTIONS", "2");
    });
    f.start_console(1);
    let mut first = WsClient::connect(&f.world.admin_socket(), "/events");
    let _ = first.read_json().expect("first snapshot");
    let mut second = WsClient::connect(&f.world.admin_socket(), "/events");
    let _ = second.read_json().expect("second snapshot");

    // A third admin connection is accepted by the kernel and immediately dropped.
    let admin_socket = f.world.admin_socket();
    let mut third = UnixStream::connect(&admin_socket).unwrap();
    third
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let _ = third.write_all(b"GET /status HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\n\r\n");
    let mut raw = Vec::new();
    let read_result = third.read_to_end(&mut raw);
    assert!(
        read_result.is_err() || raw.is_empty(),
        "expected dropped connection, got {:?}",
        String::from_utf8_lossy(&raw)
    );

    // Slot socket has its own connection bound and still answers.
    assert_eq!(f.slot(1, "GET", "/profiles", None).status, 200);

    drop(first);
    drop(second);
    wait_until("admin connection slot released", || {
        unix_request(&admin_socket, "GET", "/status", None)
            .map(|response| response.status == 200)
            .unwrap_or(false)
    });
}

#[test]
fn runtime_errors_are_mapped_and_slot_errors_do_not_leak_paths_or_podman_output() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);

    // Missing profile home is refused with a safe slot message.
    let home_a = f.world.profile_home("a");
    fs::remove_dir_all(&home_a).unwrap();
    let response = f.slot(1, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_error(&response, 409, "profile_home_missing");
    assert!(
        !response.body.contains(&home_a.display().to_string()),
        "{}",
        response.body
    );
    fs::create_dir_all(&home_a).unwrap();

    // Helper error output (podman stderr) never leaks on the slot socket.
    f.fake.set("oc-profile.pick.rc", "5");
    f.fake.set(
        "oc-profile.pick.stderr",
        "SECRET_PODMAN_OUTPUT /private/path",
    );
    let response = f.slot(1, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_error(&response, 500, "helper_stray_state");
    assert!(!response.body.contains("SECRET"), "{}", response.body);
    assert!(
        !response.body.contains("/private/path"),
        "{}",
        response.body
    );
    assert!(!response.body.contains("/tmp/"), "{}", response.body);
    f.fake.clear("oc-profile.pick.rc");
    f.fake.clear("oc-profile.pick.stderr");
    let _ = f.admin("DELETE", "/consoles/1/profile", None);

    // Podman run failure maps to podman_failed on admin with details.
    f.fake.set("run.rc", "125");
    f.fake
        .set("run.stderr", "cannot start SECRET_PODMAN_OUTPUT\n");
    let response = f.admin("POST", "/consoles/2/start", None);
    assert_error(&response, 502, "podman_failed");
    f.fake.clear("run.rc");
    f.fake.clear("run.stderr");

    // A missing Steam library keeps the local provider working: /games is an
    // empty list on both sockets, with no host path on the slot socket.
    fs::remove_dir_all(&f.library).unwrap();
    let response = f.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["games"], serde_json::json!([]));
    let response = f.slot(1, "GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["games"], serde_json::json!([]));
    assert!(!response.body.contains("/tmp/"), "{}", response.body);
}

#[test]
fn busy_port_start_error_reports_ephemeral_range_and_reserved_ports_remedy() {
    use ocd::{base_port, block_for_base, PortProbe, SystemPortProbe, MAX_CONSOLE_INDEX};
    use std::net::TcpListener;

    let probe = SystemPortProbe;
    let index = (3..=MAX_CONSOLE_INDEX)
        .find(|index| {
            let base = base_port(*index).expect("block base");
            probe.first_busy_port(base).expect("probe").is_none()
        })
        .expect("a free console port block");
    let base = base_port(index).expect("free base");
    let (low, high) = block_for_base(base).expect("free block");
    let listener = TcpListener::bind(("127.0.0.1", base)).expect("bind free block base");
    let busy_port = listener.local_addr().unwrap().port();

    let mut f = TestDaemon::new();
    let config = f
        .config_text()
        .replacen("port = 28989", &format!("port = {base}"), 1);
    f.write_config(&config);
    let range_file = f.world.temp.path().join("ip_local_port_range");
    fs::write(&range_file, format!("{low} {high}\n")).unwrap();
    f.start_with(|cmd| {
        cmd.env("OCD_IP_LOCAL_PORT_RANGE_FILE", &range_file);
        cmd.env("OCD_PORT_PROBE", "");
    });
    let response = f.admin("POST", "/consoles/1/start", None);
    assert_error(&response, 409, "port_busy");
    let message = response.json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        message.contains(&format!("port {busy_port} is busy")),
        "{message}"
    );
    assert!(message.contains("ip_local_port_range"), "{message}");
    assert!(message.contains("ip_local_reserved_ports"), "{message}");
    drop(listener);
}

fn spawn_serve_and_wait_failure(f: &TestDaemon, extra: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = f.command();
    cmd.arg("serve");
    for (key, value) in extra {
        cmd.env(key, value);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait().expect("try_wait") {
            Some(_) => return child.wait_with_output().expect("wait output"),
            None => {
                if Instant::now() >= deadline {
                    let pid = child.id();
                    kill_process_tree(pid, libc::SIGKILL);
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("ocd serve did not refuse the invalid setup");
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[test]
fn failed_pick_corrects_a_mid_pick_subscriber() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    let mut watcher = WsClient::connect(&f.world.admin_socket(), "/events");
    let _ = watcher.read_json().expect("initial snapshot");
    f.fake.set("oc-profile.pick.gate", "1");
    f.fake.set("oc-profile.pick.rc", "2");
    let socket = f.world.admin_socket();
    let handle = thread::spawn(move || {
        unix_request(
            &socket,
            "POST",
            "/consoles/1/profile",
            Some(r#"{"profile":"a"}"#),
        )
        .expect("pick request")
    });
    wait_for_path(&f.fake.control.join("oc-profile.pick.started"));
    let reservation = watcher.read_json().expect("reservation state event");
    assert_eq!(reservation["type"], "state", "{reservation}");
    assert_eq!(
        reservation["snapshot"]["consoles"][0]["session"]["state"], "starting",
        "{reservation}"
    );
    assert_eq!(
        reservation["snapshot"]["profiles"][0]["state"], "in_use",
        "{reservation}"
    );

    let mut mid = WsClient::connect(&f.world.slot_socket(1), "/events");
    let snapshot = mid.read_json().expect("mid-pick snapshot");
    assert_eq!(snapshot["type"], "snapshot");
    assert_eq!(snapshot["snapshot"]["session"]["state"], "starting");
    assert_eq!(snapshot["snapshot"]["profiles"][0]["state"], "in_use");

    f.fake.clear("oc-profile.pick.gate");
    let response = handle.join().unwrap();
    assert_error(&response, 409, "helper_usage_or_state");
    let correction = mid.read_json().expect("mid-pick correction event");
    assert_eq!(correction["type"], "state", "{correction}");
    assert_eq!(
        correction["snapshot"]["session"]["state"], "idle",
        "{correction}"
    );
    assert_eq!(
        correction["snapshot"]["profiles"][0]["state"], "free",
        "{correction}"
    );
    let watcher_correction = watcher.read_json().expect("watcher correction event");
    assert_eq!(watcher_correction["type"], "state");
    assert_eq!(
        watcher_correction["snapshot"]["profiles"][0]["state"],
        "free"
    );
    f.fake.clear("oc-profile.pick.rc");
}

#[test]
fn vanished_idle_console_can_start_again() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.fake.remove_container("open-console-1");
    wait_until("idle console reported not running", || {
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"] == false
    });
    f.start_console(1);
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        true
    );
}

#[test]
fn refused_remove_keeps_the_console_in_the_file() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.fake.set("oc-profile.pick.gate", "1");
    let socket = f.world.admin_socket();
    let pick_handle = thread::spawn(move || {
        unix_request(
            &socket,
            "POST",
            "/consoles/1/profile",
            Some(r#"{"profile":"a"}"#),
        )
        .expect("pick request")
    });
    wait_for_path(&f.fake.control.join("oc-profile.pick.started"));
    let before = f.config_text();
    let out = f.cli(&["console", "remove", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("in use") || stderr(&out).contains("busy"),
        "{}",
        stderr(&out)
    );
    assert_eq!(f.config_text(), before, "refused remove modified the file");
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let home_c = f.world.profile_home("c");
    let out = f.cli(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        &home_c.display().to_string(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(f.config_text().contains("id = \"c\""));
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 3);
    f.fake.clear("oc-profile.pick.gate");
    let response = pick_handle.join().unwrap();
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn config_add_profile_without_home_creates_default_home_and_returns_it() {
    let mut f = TestDaemon::new();
    f.start();
    let response = f.admin(
        "POST",
        "/config/profiles",
        Some(r#"{"id":"c","name":"Profile C"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let expected = f
        .world
        .xdg_data_home
        .join("open-console-profiles")
        .join("c");
    let value = response.json();
    assert_eq!(value["profile"]["id"], "c", "{value}");
    assert_eq!(value["profile"]["name"], "Profile C", "{value}");
    assert_eq!(
        value["profile"]["home"],
        expected.display().to_string(),
        "{value}"
    );
    assert!(expected.is_dir());
    assert_eq!(
        fs::metadata(&expected).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::read_dir(&expected).unwrap().count(), 0);
    assert!(f
        .config_text()
        .contains(&format!("home = \"{}\"", expected.display())));

    let profiles = f.admin("GET", "/profiles", None).json();
    let entry = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|profile| profile["id"] == "c")
        .expect("profile c listed");
    assert!(
        entry.get("home").is_none(),
        "GET /profiles must not expose home: {entry}"
    );

    f.start_console(1);
    let out = f.cli(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains(&format!("c\tProfile C\t{}", expected.display())));

    let before = f.config_text();
    let lock = f.world.config_dir().join(".config.lock");
    if lock.exists() {
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::set_permissions(f.world.config_dir(), fs::Permissions::from_mode(0o500)).unwrap();
    let failed = f.admin(
        "POST",
        "/config/profiles",
        Some(r#"{"id":"d","name":"Profile D"}"#),
    );
    fs::set_permissions(f.world.config_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.status >= 400, "{}", failed.body);
    assert_eq!(f.config_text(), before);
    let unwritten = f
        .world
        .xdg_data_home
        .join("open-console-profiles")
        .join("d");
    assert!(
        !unwritten.exists(),
        "failed daemon write must clean up its created folder: {}",
        unwritten.display()
    );
}

#[test]
fn config_edits_while_rebuilding_accept_additions_and_refuse_removals() {
    let mut f = TestDaemon::new();
    f.fake.set("ps.rc", "125");
    f.fake.set("ps.stderr", "podman unavailable\n");
    let mut cmd = f.command();
    cmd.arg("serve");
    let child = cmd.spawn().expect("spawn serve");
    f.child = Some(child);
    wait_for_path(&f.world.admin_socket());
    wait_until("rebuild error reported", || {
        match unix_request(&f.world.admin_socket(), "GET", "/status", None) {
            Ok(response) if response.status == 200 => {
                let value = response.json();
                value["ready"] == false && value["rebuild_error"].is_string()
            }
            _ => false,
        }
    });
    let home_c = f.world.profile_home("c");
    let out = f.cli(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        &home_c.display().to_string(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(f.config_text().contains("id = \"c\""));
    let before_remove = f.config_text();
    let out = f.cli(&["console", "remove", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(f.config_text(), before_remove);

    let home_d = f.world.profile_home("d");
    let mut edited = f.config_text();
    let extra = format!(
        "[[profiles]]\nid = \"d\"\nname = \"Profile D\"\nhome = \"{}\"\n",
        home_d.display()
    );
    edited = f.with_before_library(&edited, &extra);
    f.write_config(&edited);
    let response = f.admin("POST", "/config/reload", Some(""));
    assert_eq!(response.status, 200, "{}", response.body);

    f.fake.clear("ps.rc");
    f.fake.clear("ps.stderr");
    f.wait_ready();
    let profiles = f.admin("GET", "/profiles", None).json();
    let ids: Vec<&str> = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|profile| profile["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["a", "b", "c", "d"]);
}

#[test]
fn cli_killed_mid_config_change_leaves_file_and_daemon_consistent() {
    let mut f = TestDaemon::new();
    let marker = f.world.temp.path().join("config-write-pause");
    let release = f.world.temp.path().join("config-write-pause.release");
    f.start_with(|cmd| {
        cmd.env("OCD_TEST_PAUSE_AFTER_CONFIG_WRITE", &marker);
    });
    let home_c = f.world.profile_home("c");
    let home_c_text = home_c.display().to_string();
    let mut cmd = f.world.ocd_command(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        &home_c_text,
    ]);
    set_child_lifetime(&mut cmd);
    let mut child = cmd.spawn().expect("spawn cli");
    wait_for_path(&marker);
    child.kill().expect("kill cli");
    let _ = child.wait();
    assert!(f.config_text().contains("id = \"c\""));
    fs::write(&release, "go\n").unwrap();
    wait_until("daemon applied profile c after cli died", || {
        f.admin("GET", "/profiles", None).json()["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|profile| profile["id"] == "c")
    });
    assert!(f.config_text().contains("id = \"c\""));
}

#[test]
fn daemon_killed_between_config_write_and_apply_recovers_consistent() {
    let mut f = TestDaemon::new();
    let marker = f.world.temp.path().join("config-write-pause");
    let release = f.world.temp.path().join("config-write-pause.release");
    f.start_with(|cmd| {
        cmd.env("OCD_TEST_PAUSE_AFTER_CONFIG_WRITE", &marker);
    });
    let home_c = f.world.profile_home("c");
    let home_c_text = home_c.display().to_string();
    let mut cmd = f.world.ocd_command(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        &home_c_text,
    ]);
    set_child_lifetime(&mut cmd);
    let mut child = cmd.stderr(Stdio::null()).spawn().expect("spawn cli");
    wait_for_path(&marker);
    f.kill();
    let _ = child.wait();
    let _ = fs::write(&release, "go\n");
    assert!(f.config_text().contains("id = \"c\""));
    f.start();
    let profiles = f.admin("GET", "/profiles", None).json();
    assert!(
        profiles["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|profile| profile["id"] == "c"),
        "{profiles}"
    );
}

#[test]
fn one_operation_per_console_blocks_duplicates_and_reads_stay_responsive() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    f.fake.set("oc-profile.launch.gate", "1");
    let socket = f.world.admin_socket();
    let launch_handle = thread::spawn(move || {
        unix_request(
            &socket,
            "POST",
            "/consoles/1/launch",
            Some(r#"{"source":"steam","id":"100"}"#),
        )
        .expect("launch request")
    });
    wait_for_path(&f.fake.control.join("oc-profile.launch.started"));

    let response = unix_request_timeout(
        &f.world.admin_socket(),
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
        Duration::from_secs(2),
    )
    .expect("duplicate launch");
    assert_error(&response, 409, "console_busy");
    let response = unix_request_timeout(
        &f.world.slot_socket(1),
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
        Duration::from_secs(2),
    )
    .expect("slot duplicate launch");
    assert_error(&response, 409, "console_busy");
    let response = unix_request_timeout(
        &f.world.admin_socket(),
        "POST",
        "/consoles/1/recheck",
        None,
        Duration::from_secs(2),
    )
    .expect("busy recheck");
    assert_error(&response, 409, "console_busy");

    for (method, target) in [
        ("GET", "/status"),
        ("GET", "/profiles"),
        ("GET", "/consoles"),
        ("GET", "/games"),
    ] {
        let response = unix_request_timeout(
            &f.world.admin_socket(),
            method,
            target,
            None,
            Duration::from_secs(2),
        )
        .expect("read route");
        assert_eq!(response.status, 200, "{method} {target}: {}", response.body);
    }
    let mut ws = WsClient::connect(&f.world.slot_socket(1), "/events");
    assert_eq!(
        ws.read_json().expect("snapshot during op")["type"],
        "snapshot"
    );
    let other = unix_request_timeout(
        &f.world.admin_socket(),
        "POST",
        "/consoles/2/start",
        None,
        Duration::from_secs(3),
    )
    .expect("other console start");
    assert_eq!(other.status, 200, "{}", other.body);
    assert!(
        f.thread_count() < 128,
        "too many daemon threads: {}",
        f.thread_count()
    );

    f.fake.clear("oc-profile.launch.gate");
    let response = launch_handle.join().unwrap();
    assert_eq!(response.status, 200, "{}", response.body);
    let response = unix_request_timeout(
        &f.world.admin_socket(),
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
        Duration::from_secs(3),
    )
    .expect("launch after operation");
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn websocket_message_and_frame_limits_bound_memory() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_MAX_CONNECTIONS", "128");
    });
    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    let _ = ws.read_json().expect("snapshot");
    ws.send_text(&"x".repeat(2048)).unwrap();
    assert!(
        ws.wait_closed(Duration::from_secs(2)),
        "oversized websocket message was not closed"
    );

    let rss_before = f.rss_kb();
    let mut clients = Vec::new();
    for _ in 0..64 {
        let mut client = WsClient::connect(&f.world.admin_socket(), "/events");
        let _ = client.read_json().expect("snapshot");
        client.write_partial_frame(0x1, 1024, &[b'a'; 512]).unwrap();
        clients.push(client);
    }
    let mut huge = WsClient::connect(&f.world.admin_socket(), "/events");
    let _ = huge.read_json().expect("snapshot");
    huge.write_partial_frame(0x1, 1_000_000, &[b'b'; 16])
        .unwrap();
    assert!(
        huge.wait_closed(Duration::from_secs(2)),
        "oversized frame header was not closed"
    );
    assert_eq!(f.admin("GET", "/status", None).status, 200);
    let rss_after = f.rss_kb();
    assert!(
        rss_after < rss_before + 64 * 1024,
        "memory grew unexpectedly: before {rss_before} KB after {rss_after} KB"
    );
    drop(clients);
}

#[test]
fn slot_library_warnings_only_reach_their_own_console() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.start_console(2);
    f.pick(1, "a");
    let mut slot1 = WsClient::connect(&f.world.slot_socket(1), "/events");
    let _ = slot1.read_json().expect("slot1 snapshot");
    let mut slot2 = WsClient::connect(&f.world.slot_socket(2), "/events");
    let _ = slot2.read_json().expect("slot2 snapshot");
    write_manifest(&f.library, 100, "Fake Game", 11, 4);
    wait_until("slot1 library warning", || match slot1.read_json() {
        Ok(event) if event["type"] == "library_warning" => {
            assert_eq!(event["warning"]["console"], 1);
            assert_eq!(event["warning"]["appid"], 100);
            true
        }
        Ok(_) => false,
        Err(_) => false,
    });
    slot2.set_timeout(Duration::from_millis(300));
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        match slot2.read_json() {
            Ok(event) if event["type"] == "library_warning" => {
                panic!("slot2 received console 1 warning: {event}");
            }
            Ok(_) => {}
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(_) => break,
        }
    }
}

#[test]
fn socket_path_replacement_requires_our_dead_socket() {
    let f = TestDaemon::new();
    let runtime_dir = f.world.runtime_dir();
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(&runtime_dir).unwrap();
    let socket = f.world.admin_socket();
    fs::write(&socket, "keep me\n").unwrap();
    let output = spawn_serve_and_wait_failure(&f, &[]);
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("not a socket") || err.contains("ocd.sock"),
        "{err}"
    );
    assert_eq!(fs::read_to_string(&socket).unwrap(), "keep me\n");

    fs::remove_file(&socket).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let output = spawn_serve_and_wait_failure(&f, &[]);
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("in use") || err.contains("socket"), "{err}");
    assert!(socket.exists());
    drop(listener);
}

#[test]
fn insecure_xdg_runtime_dir_is_refused() {
    let f = TestDaemon::new();
    fs::set_permissions(&f.world.xdg_runtime_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let output = spawn_serve_and_wait_failure(&f, &[]);
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("XDG_RUNTIME_DIR"), "{err}");
    assert!(
        err.contains("accessible") || err.contains("owned") || err.contains("0700"),
        "{err}"
    );
    assert!(!f.world.admin_socket().exists());
    let home = f.world.profile_home("p");
    let before = fs::read(f.world.config_path()).unwrap();
    let out = f.cli(&[
        "profile",
        "add",
        "p",
        "--name",
        "P",
        "--home",
        &home.display().to_string(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(fs::read(f.world.config_path()).unwrap(), before);
}

#[test]
fn config_mutations_validate_and_leave_file_and_daemon_unchanged() {
    let mut f = TestDaemon::new();
    f.start();
    let before = f.config_text();
    let home = f.world.profile_home("x");
    let home_text = home.display().to_string();
    for args in [
        vec![
            "profile", "add", "BAD ID", "--name", "X", "--home", &home_text,
        ],
        vec![
            "profile",
            "add",
            "x",
            "--name",
            "X",
            "--home",
            "/does/not/exist",
        ],
        vec!["console", "add", "--name", "   "],
        vec!["console", "remove", "7"],
    ] {
        let out = f.cli(&args);
        assert_eq!(out.status.code(), Some(1), "args: {args:?}");
        assert_eq!(f.config_text(), before, "args: {args:?}");
    }
    let profiles = f.admin("GET", "/profiles", None).json();
    assert_eq!(profiles["profiles"].as_array().unwrap().len(), 2);
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"].as_array().unwrap().len(), 2);
}

#[test]
fn events_stream_wakes_only_the_affected_console() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.start_console(2);
    wait_for_path(&f.fake.control.join("events.pid"));
    f.fake.clear_log();
    f.fake.remove_container("open-console-1");
    let event = json!({
        "ID": "id-open-console-1",
        "Name": "open-console-1",
        "Status": "died",
        "Type": "container",
        "Attributes": {"open-console.console": "1"}
    })
    .to_string();
    f.emit_events(&[&event]);
    wait_until("event-driven console 1 not running", || {
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"] == false
    });
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][1]["running"],
        true
    );
    let calls = f.fake.invocations();
    assert!(
        calls.iter().any(|call| call
            == &vec![
                "container".to_string(),
                "inspect".to_string(),
                "open-console-1".to_string()
            ]),
        "console 1 was not rechecked: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.windows(2).any(|w| w == ["inspect", "open-console-2"])),
        "console 2 was rechecked by console 1 event: {calls:?}"
    );
}

#[test]
fn events_ignore_foreign_containers_and_garbage_lines() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.start_console(2);
    wait_for_path(&f.fake.control.join("events.pid"));
    f.fake.clear_log();
    f.fake.remove_container("open-console-2");
    let foreign = json!({
        "Name": "foreign",
        "Status": "died",
        "Type": "container",
        "Attributes": {"open-console.console": "1"}
    })
    .to_string();
    let wrong_name = json!({
        "Name": "open-console-1",
        "Status": "died",
        "Type": "container",
        "Attributes": {}
    })
    .to_string();
    let valid = json!({
        "Name": "open-console-2",
        "Status": "stop",
        "Type": "container",
        "Attributes": {"open-console.console": "2"}
    })
    .to_string();
    f.emit_events(&["garbage not json", "{", &foreign, &wrong_name, &valid]);
    wait_until("valid event for console 2 woke recheck", || {
        f.admin("GET", "/consoles", None).json()["consoles"][1]["running"] == false
    });
    let calls = f.fake.invocations();
    assert!(
        !calls
            .iter()
            .any(|call| call.windows(2).any(|w| w == ["inspect", "open-console-1"])),
        "foreign/garbage event woke console 1: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| call.windows(2).any(|w| w == ["inspect", "open-console-2"])),
        "valid event did not wake console 2: {calls:?}"
    );
}

#[test]
fn events_stream_restarts_after_ending() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    wait_for_path(&f.fake.control.join("events.pid"));
    wait_until("first events stream started", || {
        f.events_invocations() >= 1
    });
    let first_pid = f.events_pid();
    fs::write(f.fake.control.join("events.exit"), "exit\n").unwrap();
    wait_until("events stream restarted", || f.events_invocations() >= 2);
    wait_until("new events pid written", || {
        f.fake.control.join("events.pid").exists() && f.events_pid() != first_pid
    });
    f.fake.clear_log();
    f.fake.remove_container("open-console-1");
    let event = json!({
        "Name": "open-console-1",
        "Status": "died",
        "Type": "container",
        "Attributes": {"open-console.console": "1"}
    })
    .to_string();
    f.emit_events(&[&event]);
    wait_until("restarted stream wakes recheck", || {
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"] == false
    });
}

#[test]
fn events_child_is_not_orphaned_on_daemon_exit() {
    let mut f = TestDaemon::new();
    f.start();
    wait_for_path(&f.fake.control.join("events.pid"));
    let pid = f.events_pid();
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    let status = f.terminate_gracefully().expect("exit status");
    assert_eq!(status.code(), Some(0));
    wait_until("events child gone after SIGTERM", || {
        TestDaemon::dead_pid(pid)
    });
}

#[test]
fn events_child_is_not_orphaned_on_daemon_kill9() {
    let mut f = TestDaemon::new();
    f.start();
    wait_for_path(&f.fake.control.join("events.pid"));
    let pid = f.events_pid();
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    f.kill_daemon_only();
    wait_until("events child gone after SIGKILL", || {
        TestDaemon::dead_pid(pid)
    });
}

#[test]
fn slow_periodic_pass_detects_vanished_idle_console() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "100");
    });
    f.start_console(1);
    wait_for_path(&f.fake.control.join("events.pid"));
    f.fake.remove_container("open-console-1");
    wait_until("slow periodic pass sees vanished console", || {
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"] == false
    });
}

#[test]
fn killing_daemon_leaves_no_process_of_this_run() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    f.fake.set("oc-profile.launch.gate", "1");
    let socket = f.world.admin_socket();
    let handle = thread::spawn(move || {
        let _ = unix_request(
            &socket,
            "POST",
            "/consoles/1/launch",
            Some(r#"{"source":"steam","id":"100"}"#),
        );
    });
    wait_for_path(&f.fake.control.join("oc-profile.launch.started"));
    wait_for_path(&f.fake.control.join("events.pid"));
    let pid = f.pid();
    let events_pid = f.events_pid();
    let needle = f.world.temp.path().display().to_string();
    let tracked = child_pids_of(pid);
    assert!(tracked.contains(&events_pid), "{tracked:?}");
    assert!(!processes_with_cmdline_containing(&needle).is_empty());
    f.kill();
    let _ = handle.join();
    let mut groups = vec![pid];
    groups.extend(tracked.iter().copied());
    wait_until("entire daemon process tree gone", || {
        TestDaemon::dead_pid(pid)
            && tracked.iter().all(|child| TestDaemon::dead_pid(*child))
            && processes_with_cmdline_containing(&needle).is_empty()
            && processes_in_groups(&groups).is_empty()
    });
}

#[test]
fn killed_daemon_ends_gated_fake_podman_child() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    f.fake.set("oc-profile.launch.gate", "1");
    let socket = f.world.admin_socket();
    let handle = thread::spawn(move || {
        let _ = unix_request(
            &socket,
            "POST",
            "/consoles/1/launch",
            Some(r#"{"source":"steam","id":"100"}"#),
        );
    });
    wait_for_path(&f.fake.control.join("oc-profile.launch.started"));
    wait_for_path(&f.fake.control.join("events.pid"));
    let events_pid = f.events_pid();
    let pid = f.pid();
    let tracked = child_pids_of(pid);
    let needle = f.world.temp.path().display().to_string();
    f.kill_daemon_only();
    let _ = handle.join();
    wait_until("daemon children end after direct SIGKILL", || {
        TestDaemon::dead_pid(events_pid)
            && tracked.iter().all(|child| TestDaemon::dead_pid(*child))
            && processes_with_cmdline_containing(&needle).is_empty()
    });
}

#[test]
fn admin_stop_waits_for_slot_operation_and_slot_gets_busy_while_pending() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    f.fake.set("oc-profile.launch.gate", "1");
    let slot_socket = f.world.slot_socket(1);
    let launch_handle = thread::spawn(move || {
        unix_request(
            &slot_socket,
            "POST",
            "/session/launch",
            Some(r#"{"source":"steam","id":"100"}"#),
        )
        .expect("slot launch")
    });
    wait_for_path(&f.fake.control.join("oc-profile.launch.started"));

    let admin_socket = f.world.admin_socket();
    let (tx, rx) = std::sync::mpsc::channel();
    let stop_handle = thread::spawn(move || {
        let response = unix_request(&admin_socket, "POST", "/consoles/1/stop", None);
        tx.send(response).unwrap();
    });
    match rx.recv_timeout(Duration::from_millis(250)) {
        Ok(response) => panic!(
            "admin stop did not wait for the running operation: {:?}",
            response.map(|r| (r.status, r.body))
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        Err(other) => panic!("stop thread failed: {other:?}"),
    }
    let response = unix_request_timeout(
        &f.world.slot_socket(1),
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
        Duration::from_secs(2),
    )
    .expect("slot request while admin pending");
    assert_error(&response, 409, "console_busy");
    let response = unix_request_timeout(
        &f.world.admin_socket(),
        "POST",
        "/consoles/1/recheck",
        None,
        Duration::from_secs(2),
    )
    .expect("recheck while admin pending");
    assert_error(&response, 409, "console_busy");

    f.fake.clear("oc-profile.launch.gate");
    let launch_response = launch_handle.join().unwrap();
    assert_eq!(launch_response.status, 200, "{}", launch_response.body);
    let stop_response = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("admin stop completion")
        .expect("admin stop request");
    assert_eq!(stop_response.status, 200, "{}", stop_response.body);
    stop_handle.join().unwrap();
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        false
    );
}

#[test]
fn admin_release_waits_for_slot_operation() {
    let mut f = TestDaemon::new();
    f.start();
    f.start_console(1);
    f.pick(1, "a");
    f.fake.set("oc-profile.launch.gate", "1");
    let slot_socket = f.world.slot_socket(1);
    let launch_handle = thread::spawn(move || {
        unix_request(
            &slot_socket,
            "POST",
            "/session/launch",
            Some(r#"{"source":"steam","id":"100"}"#),
        )
        .expect("slot launch")
    });
    wait_for_path(&f.fake.control.join("oc-profile.launch.started"));
    let admin_socket = f.world.admin_socket();
    let release_handle = thread::spawn(move || {
        unix_request(&admin_socket, "DELETE", "/consoles/1/profile", None).expect("admin release")
    });
    let opened = Instant::now();
    while opened.elapsed() < Duration::from_millis(150) {
        std::thread::sleep(Duration::from_millis(10));
    }
    f.fake.clear("oc-profile.launch.gate");
    let launch_response = launch_handle.join().unwrap();
    assert_eq!(launch_response.status, 200, "{}", launch_response.body);
    let release_response = release_handle.join().unwrap();
    assert_eq!(release_response.status, 200, "{}", release_response.body);
    assert_eq!(f.session_state(1)["state"], "idle");
}

#[test]
fn admin_stop_overtakes_hung_background_recheck_after_short_timeout() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "50");
        cmd.env("OCD_BACKGROUND_TIMEOUT_MS", "250");
    });
    f.start_console(1);
    f.pick(1, "a");
    f.fake.set("oc-profile.status.gate", "1");
    wait_for_path(&f.fake.control.join("oc-profile.status.started"));
    let response = unix_request_timeout(
        &f.world.admin_socket(),
        "POST",
        "/consoles/1/stop",
        None,
        Duration::from_secs(5),
    )
    .expect("admin stop");
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        false
    );
}

#[test]
fn games_cache_invalidates_cheaply_and_flood_keeps_other_console_pick_fast() {
    // Cache hit: a very long TTL and max age make the hit deterministic under
    // CPU load; no scheduling delay can expire the cached listing.
    let mut cached_hit = TestDaemon::new();
    for appid in 300..900 {
        write_manifest(&cached_hit.library, appid, &format!("Game {appid}"), 1, 4);
    }
    cached_hit.start_with(|cmd| {
        cmd.env("OCD_GAMES_CACHE_TTL_MS", "600000");
        cmd.env("OCD_GAMES_CACHE_MAX_AGE_MS", "600000");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    cached_hit.start_console(1);
    let first = cached_hit.slot(1, "GET", "/games", None);
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.json()["games"].as_array().unwrap().len(), 602);
    write_manifest(&cached_hit.library, 9001, "Late Game", 1, 4);
    let immediate = cached_hit.slot(1, "GET", "/games", None);
    assert_eq!(immediate.status, 200, "{}", immediate.body);
    assert!(
        !immediate.body.contains("\"9001\""),
        "games cache should serve the cached list within its TTL: {}",
        immediate.body
    );
    drop(cached_hit);

    // TTL invalidation: poll until the manifest change is observed. There is
    // no tight immediate-hit window here, so CPU load only delays the poll.
    let mut invalidating = TestDaemon::new();
    for appid in 300..900 {
        write_manifest(&invalidating.library, appid, &format!("Game {appid}"), 1, 4);
    }
    invalidating.start_with(|cmd| {
        cmd.env("OCD_GAMES_CACHE_TTL_MS", "120");
        cmd.env("OCD_GAMES_CACHE_MAX_AGE_MS", "600000");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    invalidating.start_console(1);
    let initial = invalidating.slot(1, "GET", "/games", None);
    assert_eq!(initial.status, 200, "{}", initial.body);
    assert_eq!(initial.json()["games"].as_array().unwrap().len(), 602);
    write_manifest(&invalidating.library, 9001, "Late Game", 1, 4);
    wait_until("games cache invalidates after TTL", || {
        let response = invalidating.slot(1, "GET", "/games", None);
        response.status == 200 && response.body.contains("\"9001\"")
    });
    drop(invalidating);

    // Flood: long TTL means one slow single-flight scan and no TTL churn. The
    // pick runs against a deadline shorter than the slow scan, so it must not
    // wait for the scan; CPU time proves cached responses stay cheap.
    let mut flood = TestDaemon::new();
    for appid in 300..900 {
        write_manifest(&flood.library, appid, &format!("Game {appid}"), 1, 4);
    }
    write_manifest(&flood.library, 9001, "Late Game", 1, 4);
    write_manifest(&flood.library, 9002, "Flood Game", 1, 4);
    flood.start_with(|cmd| {
        cmd.env("OCD_GAMES_CACHE_TTL_MS", "600000");
        cmd.env("OCD_GAMES_CACHE_MAX_AGE_MS", "600000");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
        cmd.env("OCD_TEST_LIBRARY_SCAN_DELAY_MS", "6000");
    });
    flood.start_console(1);
    flood.start_console(2);
    let cpu_before = flood.cpu_time();
    let flood_started = Instant::now();
    let barrier = Arc::new(std::sync::Barrier::new(13));
    let socket = flood.world.slot_socket(1);
    let mut handles = Vec::new();
    for _ in 0..12 {
        let barrier = barrier.clone();
        let socket = socket.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            for _ in 0..20 {
                let response =
                    unix_request_timeout(&socket, "GET", "/games", None, Duration::from_secs(20))
                        .expect("flood games request");
                assert_eq!(response.status, 200, "{}", response.body);
                assert_eq!(response.json()["games"].as_array().unwrap().len(), 604);
            }
        }));
    }
    barrier.wait();
    std::thread::sleep(Duration::from_millis(100));
    let pick_started = Instant::now();
    let body = json!({"profile": "b"}).to_string();
    let pick_response = unix_request_timeout(
        &flood.world.admin_socket(),
        "POST",
        "/consoles/2/profile",
        Some(&body),
        Duration::from_millis(3000),
    )
    .expect("pick on console 2 must not wait for the slow games scan");
    let pick_elapsed = pick_started.elapsed();
    assert_eq!(pick_response.status, 200, "{}", pick_response.body);
    for handle in handles {
        handle.join().unwrap();
    }
    let flood_elapsed = flood_started.elapsed();
    let cpu_used = flood.cpu_time().checked_sub(cpu_before).unwrap_or_default();
    let cores = cpu_used.as_secs_f64() / flood_elapsed.as_secs_f64().max(0.001);
    eprintln!(
        "games flood measurement: cpu_used={cpu_used:?} wall={flood_elapsed:?} cores={cores:.2} pick_elapsed={pick_elapsed:?}"
    );
    assert!(
        cpu_used < Duration::from_millis(800),
        "games flood used too much daemon CPU: {cpu_used:?}"
    );
}

#[test]
fn slot_request_limit_queues_excess_requests() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_READ_TIMEOUT_MS", "1000");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    let socket = f.world.slot_socket(1);
    let mut stalled = Vec::new();
    for _ in 0..2 {
        let mut stream = UnixStream::connect(&socket).unwrap();
        stream
            .write_all(b"POST /session/profile HTTP/1.1\r\nHost: ocd\r\nContent-Length: 5\r\n\r\n")
            .unwrap();
        stalled.push(stream);
    }
    // Let both stalled requests acquire the slot permits and block waiting
    // for their bodies until the read timeout.
    std::thread::sleep(Duration::from_millis(200));
    let started = Instant::now();
    let response = f.slot(1, "GET", "/profiles", None);
    let waited = started.elapsed();
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(
        waited >= Duration::from_millis(400),
        "third slot request was not queued behind the limit of 2: {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(2),
        "queued slot request waited too long: {waited:?}"
    );
    drop(stalled);
}

#[test]
fn disconnected_games_waiter_drops_its_wait_without_blocking_others() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_GAMES_CACHE_TTL_MS", "120");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
        cmd.env("OCD_TEST_LIBRARY_SCAN_DELAY_MS", "200");
    });
    let mut stream = UnixStream::connect(f.world.slot_socket(1)).unwrap();
    stream
        .write_all(
            b"GET /games HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )
        .unwrap();
    drop(stream);
    let response = unix_request_timeout(
        &f.world.slot_socket(1),
        "GET",
        "/games",
        None,
        Duration::from_secs(5),
    )
    .expect("games after disconnected waiter");
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["games"].as_array().unwrap().len(), 2);
}

#[test]
fn slot_read_route_flood_keeps_other_console_pick_fast() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.start_console(2);
    let mut events = Vec::new();
    for _ in 0..4 {
        let mut ws = WsClient::connect(&f.world.slot_socket(1), "/events");
        let _ = ws.read_json().expect("slot snapshot");
        events.push(ws);
    }
    let cpu_before = f.cpu_time();
    let barrier = Arc::new(std::sync::Barrier::new(13));
    let mut handles = Vec::new();
    for worker in 0..12 {
        let barrier = barrier.clone();
        let socket = f.world.slot_socket(1);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for round in 0..5 {
                let target = match (worker + round) % 3 {
                    0 => "/profiles",
                    1 => "/session",
                    _ => "/games",
                };
                let response =
                    unix_request_timeout(&socket, "GET", target, None, Duration::from_secs(10))
                        .expect("slot read request");
                assert_eq!(response.status, 200, "{target}: {}", response.body);
            }
        }));
    }
    barrier.wait();
    let pick_started = Instant::now();
    f.pick(2, "b");
    let pick_elapsed = pick_started.elapsed();
    for handle in handles {
        handle.join().unwrap();
    }
    for mut ws in events.drain(..) {
        let _ = ws.read_json();
    }
    let cpu_used = f.cpu_time().checked_sub(cpu_before).unwrap_or_default();
    assert!(
        pick_elapsed < Duration::from_millis(700),
        "pick delayed by slot read flood: {pick_elapsed:?}"
    );
    assert!(
        cpu_used < Duration::from_millis(1000),
        "read flood used too much CPU: {cpu_used:?}"
    );
}

#[test]
fn killed_daemon_during_stop_holds_profile_until_container_is_gone() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "100");
    });
    f.start_console(1);
    f.start_console(2);
    f.pick(1, "a");
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    );
    f.fake.set("ps.out", "1\n2\n");
    f.fake.set("stop.gate", "1");
    let admin_socket = f.world.admin_socket();
    let stop_handle = thread::spawn(move || {
        let _ = unix_request(&admin_socket, "POST", "/consoles/1/stop", None);
    });
    wait_for_path(&f.fake.control.join("stop.started"));
    wait_until("container reported stopping", || {
        fs::read_to_string(f.fake.control.join("containers/open-console-1/status"))
            .map(|status| status.trim() == "stopping")
            .unwrap_or(false)
    });
    let stop_pid = fs::read_to_string(f.fake.control.join("stop.pid"))
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    let events_pid = f.events_pid();
    f.kill_daemon_only();
    let _ = stop_handle.join();

    // The events stream dies with the daemon, but `podman stop` survives
    // and the container reports Running=false, Status=stopping.
    wait_until("events child died with daemon", || {
        TestDaemon::dead_pid(events_pid)
    });
    assert!(
        !TestDaemon::dead_pid(stop_pid),
        "podman stop was killed with the daemon instead of finishing on its own"
    );
    assert!(f.fake.control.join("containers/open-console-1").exists());

    // A new daemon restarted during the stop must treat state=stopping as
    // Unknown and keep profile a held, not as a stopped leftover.
    f.start();
    let consoles = f.admin("GET", "/consoles", None).json();
    assert_eq!(consoles["consoles"][0]["running"], true);
    assert_eq!(consoles["consoles"][0]["session"]["state"], "unknown");
    let profiles = f.admin("GET", "/profiles", None).json();
    let profile_a = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "a")
        .unwrap();
    assert_eq!(profile_a["state"], "unknown", "{profiles}");
    assert_eq!(profile_a["console"], 1, "{profiles}");

    // Another console cannot pick the profile while the old stop finishes.
    let pick = f.slot(2, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_error(&pick, 409, "profile_may_be_in_use");
    // Starting console 1 must not rm -f the stopping container.
    f.fake.clear_log();
    let start = f.admin("POST", "/consoles/1/start", None);
    assert_error(&start, 409, "console_already_running");
    let calls = f.fake.invocations();
    assert!(
        !calls.iter().any(|call| matches!(
            call.first().map(String::as_str),
            Some("rm") | Some("stop") | Some("run")
        )),
        "start touched the stopping container: {calls:?}"
    );
    assert!(f.fake.control.join("containers/open-console-1").exists());

    // Opening the gate lets the surviving stop finish and the --rm
    // container disappear; events/backoff then resolve the Unknown console.
    fs::remove_file(f.fake.control.join("stop.gate")).unwrap();
    wait_until("surviving podman stop finished", || {
        TestDaemon::dead_pid(stop_pid)
    });
    wait_until("container removed by surviving stop", || {
        !f.fake.control.join("containers/open-console-1").exists()
    });
    wait_until("console 1 resolved idle and profile free", || {
        let consoles = f.admin("GET", "/consoles", None).json();
        let profiles = f.admin("GET", "/profiles", None).json();
        consoles["consoles"][0]["running"] == false
            && profiles["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == "a" && entry["state"] == "free")
    });
    let pick = f.slot(2, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
    let release = f.slot(2, "DELETE", "/session/profile", None);
    assert_eq!(release.status, 200, "{}", release.body);
    f.start_console(1);
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        true
    );
}

#[test]
fn late_podman_run_after_restart_is_adopted_by_stop_and_start() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.fake.set("run.gate", "1");
    f.fake.set("ps.out", "");
    let admin_socket = f.world.admin_socket();
    let start_handle = thread::spawn(move || {
        let _ = unix_request(&admin_socket, "POST", "/consoles/1/start", None);
    });
    wait_for_path(&f.fake.control.join("run.started"));
    let events_pid = f.events_pid();
    f.kill_daemon_only();
    let _ = start_handle.join();
    wait_until("events child died with daemon", || {
        TestDaemon::dead_pid(events_pid)
    });

    // Restart before the late run creates the container: rebuild tracks
    // nothing. Then the old run finishes and creates a labelled container.
    f.start();
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        false
    );
    fs::remove_file(f.fake.control.join("run.gate")).unwrap();
    wait_for_path(
        &f.fake
            .control
            .join("containers/open-console-1/labels/open-console.instance"),
    );
    assert!(f
        .fake
        .control
        .join("containers/open-console-1/running")
        .exists());

    // With no tracked entry, stop inspects by name, adopts our labelled
    // container and stops/removes it instead of returning a no-op 200.
    let response = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
    wait_until("untracked late container removed by stop", || {
        !f.fake.control.join("containers/open-console-1").exists()
    });

    // Recreate another untracked running container: start adopts it by
    // name and reports already running, not container_conflict.
    f.fake.add_container("open-console-1");
    let response = f.admin("POST", "/consoles/1/start", None);
    assert_error(&response, 409, "console_already_running");
    assert!(f.fake.control.join("containers/open-console-1").exists());
    let response = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let response = f.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(f.fake.control.join("containers/open-console-1").exists());
}

#[test]
fn games_cache_max_age_sees_in_place_manifest_edit() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_GAMES_CACHE_TTL_MS", "20");
        cmd.env("OCD_GAMES_CACHE_MAX_AGE_MS", "150");
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    let first = f.slot(1, "GET", "/games", None);
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(first.body.contains("Fake Game"), "{}", first.body);
    write_manifest(&f.library, 100, "Fake Game Renamed", 10, 4);
    let cached = f.slot(1, "GET", "/games", None);
    assert_eq!(cached.status, 200, "{}", cached.body);
    assert!(
        !cached.body.contains("Renamed"),
        "in-place edit should stay cached until max age: {}",
        cached.body
    );
    wait_until("max age sees in-place manifest edit", || {
        let response = f.slot(1, "GET", "/games", None);
        response.status == 200 && response.body.contains("Fake Game Renamed")
    });
}

fn read_matching_event(ws: &mut WsClient, mut matches: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for event");
        ws.set_timeout(remaining.min(Duration::from_secs(1)));
        match ws.read_json() {
            Ok(event) => {
                if matches(&event) {
                    return event;
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(err) => panic!("event stream failed: {err}"),
        }
    }
}

#[test]
fn t6b2_session_game_launch_guard_reports_and_close_game() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    assert!(f.slot(1, "GET", "/session", None).json()["session"]
        .get("game")
        .is_none());
    let no_game = f.slot(1, "POST", "/session/close-game", None);
    assert_error(&no_game, 409, "no_game");
    let no_game_admin = f.admin("POST", "/consoles/1/close-game", None);
    assert_error(&no_game_admin, 409, "no_game");

    let mut ws_admin = WsClient::connect(&f.world.admin_socket(), "/events");
    let mut ws_slot = WsClient::connect(&f.world.slot_socket(1), "/events");
    assert_eq!(ws_admin.read_json().unwrap()["type"], "snapshot");
    assert_eq!(ws_slot.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let session = f.slot(1, "GET", "/session", None).json();
    assert_eq!(session["session"]["game"]["source"], "steam");
    assert_eq!(session["session"]["game"]["id"], "100");
    assert_eq!(session["session"]["game"]["state"], "opening");
    assert_eq!(f.session_state(1)["game"]["state"], "opening");

    let opening = read_matching_event(&mut ws_slot, |event| {
        event["type"] == "game"
            && event["source"] == "steam"
            && event["id"] == "100"
            && event["state"] == "opening"
    });
    assert_eq!(opening["console"], 1);

    let refused = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_error(&refused, 409, "game_running");
    assert!(refused.body.contains("100"), "{}", refused.body);
    assert!(
        refused.body.contains("Fake Game"),
        "game_running did not name the known game: {}",
        refused.body
    );
    let refused_admin = f.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_error(&refused_admin, 409, "game_running");
    assert!(refused_admin.body.contains("100"), "{}", refused_admin.body);
    assert!(
        refused_admin.body.contains("Fake Game"),
        "{}",
        refused_admin.body
    );
    assert_eq!(f.session_state(1)["game"]["id"], "100");

    // Launching the same game again keeps today's behaviour.
    let before = f.fake.invocations().len();
    let same = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(same.status, 200, "{}", same.body);
    assert!(f.fake.invocations().len() > before);
    assert_eq!(f.session_state(1)["game"]["state"], "opening");

    let reported = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(reported.status, 200, "{}", reported.body);
    assert_eq!(f.session_state(1)["game"]["state"], "running");
    let running = read_matching_event(&mut ws_slot, |event| {
        event["type"] == "game" && event["state"] == "running"
    });
    assert_eq!(running["source"], "steam");
    assert_eq!(running["id"], "100");

    // A mismatched or invalid report cannot change the game.
    let mismatch = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"ended","source":"steam","id":"999","reason":"exited"}"#),
    );
    assert_eq!(mismatch.status, 409, "{}", mismatch.body);
    assert_eq!(f.session_state(1)["game"]["state"], "running");
    let invalid = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"weird","source":"steam","id":"100"}"#),
    );
    assert_error(&invalid, 400, "bad_request");

    let closed = f.slot(1, "POST", "/session/close-game", None);
    assert_eq!(closed.status, 200, "{}", closed.body);
    let closed_json = closed.json();
    assert_eq!(closed_json["outcome"], "closed");
    assert_eq!(closed_json["source"], "steam");
    assert_eq!(closed_json["id"], "100");
    assert!(f
        .fake
        .invocations()
        .iter()
        .any(|call| call.iter().any(|arg| arg == "close-game")));
    assert!(f.slot(1, "GET", "/session", None).json()["session"]
        .get("game")
        .is_none());
    let ended = read_matching_event(&mut ws_admin, |event| {
        event["type"] == "game_ended" && event["id"] == "100"
    });
    assert_eq!(ended["source"], "steam");
    assert_eq!(ended["reason"], "closed");
    assert!(
        ended.get("message").is_none(),
        "closed must not carry a failure message: {ended}"
    );
    // Closing the already closed game is a clear error.
    let again = f.slot(1, "POST", "/session/close-game", None);
    assert_error(&again, 409, "no_game");
}

#[test]
fn t6b2_game_failed_report_and_launch_failure_are_safe_and_bounded() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let mut ws = WsClient::connect(&f.world.slot_socket(1), "/events");
    assert_eq!(ws.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let long_message = format!("source\t died\n\u{0007}{}", "x".repeat(400));
    let body = json!({
        "state": "ended",
        "source": "steam",
        "id": "100",
        "reason": "failed",
        "message": long_message,
    })
    .to_string();
    let response = f.slot(1, "POST", "/session/game-state", Some(&body));
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(f.slot(1, "GET", "/session", None).json()["session"]
        .get("game")
        .is_none());
    let ended = read_matching_event(&mut ws, |event| event["type"] == "game_ended");
    assert_eq!(ended["reason"], "failed");
    let message = ended["message"].as_str().expect("failed message");
    assert!(!message.is_empty());
    assert!(message.len() <= 120, "message not bounded: {message:?}");
    assert!(
        !message.chars().any(|c| c.is_control()),
        "unsafe message: {message:?}"
    );

    // A helper launch failure before the game ever ran ends with failed.
    f.fake.set("oc-profile.launch.rc", "4");
    f.fake.set(
        "oc-profile.launch.stderr",
        "[oc-profile] launch steam 200 in profile 'a' failed: secret host path /home/nope\n",
    );
    let response = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_eq!(response.status, 500, "{}", response.body);
    assert!(f.slot(1, "GET", "/session", None).json()["session"]
        .get("game")
        .is_none());
    let failed = read_matching_event(&mut ws, |event| {
        event["type"] == "game_ended" && event["id"] == "200"
    });
    assert_eq!(failed["reason"], "failed");
    let message = failed["message"].as_str().expect("failed message");
    assert!(!message.contains("/home"), "{message}");
    assert!(!message.contains("secret"), "{message}");
    f.fake.clear("oc-profile.launch.rc");
    f.fake.clear("oc-profile.launch.stderr");
}

#[test]
fn t6b2_cancelled_opening_ends_at_once_and_a_running_close_refuses_launches() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    assert_eq!(ws.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    // Opening never turns into failed by time alone.
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(f.session_state(1)["game"]["state"], "opening");

    f.fake
        .set("oc-profile.close-game.stdout", "outcome=cancel_requested\n");
    let first = f.slot(1, "POST", "/session/close-game", None);
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(first.json()["outcome"], "cancel_requested");
    assert!(
        f.session_state(1).get("game").is_none(),
        "cancelled opening must end at once for the player: {}",
        f.session_state(1)
    );
    let ended = read_matching_event(&mut ws, |event| event["type"] == "game_ended");
    assert_eq!(ended["id"], "100");
    assert_eq!(ended["reason"], "closed");
    let second = f.admin("POST", "/consoles/1/close-game", None);
    assert_error(&second, 409, "no_game");
    f.fake.clear("oc-profile.close-game.stdout");

    // Opening the same game again after a cancelled opening is a new opening.
    let same_again = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(same_again.status, 200, "{}", same_again.body);
    assert_eq!(f.session_state(1)["game"]["state"], "opening");
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    assert_eq!(f.session_state(1)["game"]["state"], "running");

    // While a running game closes, any launch is refused.
    f.fake.set("oc-profile.close-game.gate", "1");
    f.fake
        .set("oc-profile.close-game.stdout", "outcome=closed\n");
    let socket = f.world.slot_socket(1);
    let closer = std::thread::spawn(move || {
        unix_request(&socket, "POST", "/session/close-game", None).expect("close request")
    });
    wait_for_path(&f.fake.control.join("oc-profile.close-game.started"));
    assert_eq!(f.session_state(1)["game"]["state"], "closing");
    let same = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_error(&same, 409, "game_running");
    assert!(
        same.body.contains("Fake Game"),
        "game_running while closing must name the game: {}",
        same.body
    );
    let different = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_error(&different, 409, "game_running");
    f.fake.clear("oc-profile.close-game.gate");
    let closed = closer.join().expect("close thread");
    assert_eq!(closed.status, 200, "{}", closed.body);
    assert_eq!(closed.json()["outcome"], "closed");
    assert!(f.session_state(1).get("game").is_none());
    f.fake.clear("oc-profile.close-game.stdout");
}

#[test]
fn t6b2_game_clears_on_release_and_stop_and_survives_daemon_restart() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.fake.set("ps.out", "1\n");
    f.pick(1, "a");

    // Restart of ocd in each state restores the game from helper status.
    for (state, report_state) in [
        ("opening", None),
        ("running", Some("running")),
        ("closing", None),
    ] {
        if state == "opening" {
            let launched = f.slot(
                1,
                "POST",
                "/session/launch",
                Some(r#"{"source":"steam","id":"100"}"#),
            );
            assert_eq!(launched.status, 200, "{}", launched.body);
        }
        if let Some(report_state) = report_state {
            let response = f.slot(
                1,
                "POST",
                "/session/game-state",
                Some(&json!({"state": report_state, "source": "steam", "id": "100"}).to_string()),
            );
            assert_eq!(response.status, 200, "{}", response.body);
        }
        if state == "closing" {
            let response = f.slot(
                1,
                "POST",
                "/session/game-state",
                Some(r#"{"state":"closing","source":"steam","id":"100"}"#),
            );
            assert_eq!(response.status, 200, "{}", response.body);
        }
        assert_eq!(f.session_state(1)["game"]["state"], state);
        let status = json!({
            "profile": "a", "running": true, "session_ready": true, "busy": false,
            "game": {"source": "steam", "id": "100", "state": state}
        })
        .to_string();
        f.fake.status_file("open-console-1", &status);
        f.terminate_gracefully();
        f.start_with(|cmd| {
            cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
        });
        assert_eq!(
            f.session_state(1)["game"]["state"],
            state,
            "game did not survive ocd restart in state {state}"
        );
        assert_eq!(f.session_state(1)["game"]["source"], "steam");
        assert_eq!(f.session_state(1)["game"]["id"], "100");
    }

    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    assert_eq!(ws.read_json().unwrap()["type"], "snapshot");
    // Release works while a game is closing and clears it with reason closed.
    let released = f.slot(1, "DELETE", "/session/profile", None);
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(f.session_state(1)["state"], "idle");
    assert!(f.session_state(1).get("game").is_none());
    let ended = read_matching_event(&mut ws, |event| event["type"] == "game_ended");
    assert_eq!(ended["reason"], "closed");

    // Launch again and stop the console; stop clears the game too.
    f.pick(1, "a");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    assert_eq!(f.session_state(1)["game"]["state"], "opening");
    let stopped = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        false
    );
    assert!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["session"]
            .get("game")
            .is_none()
    );
    let ended = read_matching_event(&mut ws, |event| {
        event["type"] == "game_ended" && event["reason"] == "closed"
    });
    assert_eq!(ended["id"], "100");
}

#[test]
fn t6b2_cli_close_game_and_help() {
    let help = TestEnv::new().ocd(&["help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(
        stdout(&help).contains("session close-game <n>"),
        "{}",
        stdout(&help)
    );
    let no_daemon = TestEnv::new().ocd(&["session", "close-game", "1"]);
    assert_eq!(no_daemon.status.code(), Some(1));
    assert!(
        stderr(&no_daemon).contains("no daemon"),
        "{}",
        stderr(&no_daemon)
    );

    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let out = f.cli(&["session", "launch", "1", "steam", "100"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    let out = f.cli(&["session", "close-game", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("steam:100"), "{text}");
    assert!(text.contains("closed"), "{text}");
    assert!(f.slot(1, "GET", "/session", None).json()["session"]
        .get("game")
        .is_none());
    let out = f.cli(&["session", "close-game", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("no game"), "{}", stderr(&out));
}

#[test]
fn t6b2_close_just_after_end_and_simultaneous_closes_are_truthful() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);

    // The helper already sees no game (the game just ended): no internal code.
    f.fake.set("oc-profile.close-game.rc", "2");
    f.fake.set(
        "oc-profile.close-game.stderr",
        "[oc-profile] no game is running\n",
    );
    let after_end = f.slot(1, "POST", "/session/close-game", None);
    assert_error(&after_end, 409, "no_game");
    assert!(
        f.session_state(1).get("game").is_none(),
        "a no-game answer must not leave a stale game: {}",
        f.session_state(1)
    );
    f.fake.clear("oc-profile.close-game.rc");
    f.fake.clear("oc-profile.close-game.stderr");

    // Two simultaneous closes both get a truthful answer (closed or no_game /
    // busy), never an internal helper error.
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"200"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    f.fake.set("oc-profile.close-game.gate", "1");
    f.fake
        .set("oc-profile.close-game.stdout", "outcome=closed\n");
    let slot_socket = f.world.slot_socket(1);
    let admin_socket = f.world.admin_socket();
    let one = std::thread::spawn(move || {
        unix_request(&slot_socket, "POST", "/session/close-game", None).expect("close one")
    });
    let two = std::thread::spawn(move || {
        unix_request(&admin_socket, "POST", "/consoles/1/close-game", None).expect("close two")
    });
    wait_for_path(&f.fake.control.join("oc-profile.close-game.started"));
    std::thread::sleep(Duration::from_millis(50));
    f.fake.clear("oc-profile.close-game.gate");
    let mut responses = [one.join().unwrap(), two.join().unwrap()];
    let mut ok_closed = 0;
    for response in &mut responses {
        if response.status == 200 {
            assert_eq!(response.json()["outcome"], "closed", "{}", response.body);
            ok_closed += 1;
        } else {
            assert_eq!(response.status, 409, "{}", response.body);
            let code = response.json()["error"]["code"]
                .as_str()
                .unwrap_or("")
                .to_string();
            assert!(
                matches!(code.as_str(), "no_game" | "console_busy"),
                "unexpected simultaneous close error: {}",
                response.body
            );
        }
    }
    assert!(ok_closed >= 1, "no simultaneous close reported closed");
    assert!(f.session_state(1).get("game").is_none());
    f.fake.clear("oc-profile.close-game.stdout");
}

#[test]
fn t6b2_control_characters_in_names_and_forged_or_flooded_reports_are_safe() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    fs::create_dir_all(&f.library).unwrap();
    write_manifest(&f.library, 300, "Bad\nName\t\u{1b}[31m", 30, 4);
    f.start_console(1);
    f.start_console(2);
    f.pick(1, "a");
    f.pick(2, "b");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"300"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let session = f.slot(1, "GET", "/session", None).json();
    let name = session["session"]["game"]["name"]
        .as_str()
        .expect("library name");
    assert_eq!(name, "Bad Name [31m");
    assert!(!name.chars().any(|c| c.is_control()), "{name:?}");
    let refused = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_error(&refused, 409, "game_running");
    assert!(refused.body.contains("Bad Name"), "{}", refused.body);
    assert!(
        !refused.body.contains('\t') && !refused.body.contains('\u{1b}'),
        "control character leaked into game_running: {}",
        refused.body
    );

    // Console 2 has its own game; forged reports to console 1 affect nothing.
    let launched2 = f.slot(
        2,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched2.status, 200, "{}", launched2.body);
    let forged = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"ended","source":"steam","id":"100","reason":"exited"}"#),
    );
    assert_error(&forged, 409, "game_mismatch");
    assert_eq!(f.session_state(1)["game"]["id"], "300");
    assert_eq!(f.session_state(2)["game"]["id"], "100");
    let too_long = format!(
        r#"{{"state":"ended","source":"steam","id":"300","reason":"failed","message":"{}"}}"#,
        "x".repeat(513)
    );
    let too_long_response = f.slot(1, "POST", "/session/game-state", Some(&too_long));
    assert_error(&too_long_response, 400, "bad_request");
    assert_eq!(f.session_state(1)["game"]["id"], "300");
    let unknown = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"300","extra":1}"#),
    );
    assert_eq!(unknown.status, 400, "{}", unknown.body);

    // A bounded flood of reports on console 1 only changes console 1.
    let socket = f.world.slot_socket(1);
    let mut handles = Vec::new();
    for _ in 0..4 {
        let socket = socket.clone();
        handles.push(std::thread::spawn(move || {
            for i in 0..50 {
                let body = format!(
                    r#"{{"state":"{}","source":"steam","id":"300"}}"#,
                    if i % 2 == 0 { "running" } else { "opening" }
                );
                let response = unix_request(&socket, "POST", "/session/game-state", Some(&body))
                    .expect("flood report");
                assert_eq!(response.status, 200, "{}", response.body);
            }
        }));
    }
    for handle in handles {
        handle.join().expect("flood thread");
    }
    assert_eq!(f.session_state(1)["game"]["state"], "running");
    assert_eq!(f.session_state(1)["game"]["id"], "300");
    assert_eq!(f.session_state(2)["game"]["state"], "opening");
    assert_eq!(f.session_state(2)["game"]["id"], "100");
}

#[test]
fn t6f_game_attention_is_additive_in_snapshot_events_and_reports() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.fake.set("ps.out", "1\n");
    f.pick(1, "a");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let mut ws = WsClient::connect(&f.world.slot_socket(1), "/events");
    let first = ws.read_json().unwrap();
    assert_eq!(first["type"], "snapshot");
    assert!(first["snapshot"]["session"]["game"]
        .get("attention")
        .is_none());

    let report = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"opening","source":"steam","id":"100","attention":true}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    assert_eq!(report.json()["changed"], true);
    assert_eq!(f.session_state(1)["game"]["attention"], true);
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "game" && event["attention"] == true
    });
    assert_eq!(event["source"], "steam");
    assert_eq!(event["id"], "100");
    assert_eq!(
        f.slot(1, "GET", "/session", None).json()["session"]["game"]["attention"],
        true
    );

    // Attention cleared by an unchanged opening report (absent means false).
    let cleared = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"opening","source":"steam","id":"100"}"#),
    );
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(cleared.json()["changed"], true);
    assert!(f.session_state(1)["game"].get("attention").is_none());
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "game" && event.get("attention").is_none()
    });
    assert_eq!(event["source"], "steam");

    // Attention survives an ocd restart through the helper status.
    let report = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"opening","source":"steam","id":"100","attention":true}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    let status = json!({
        "profile": "a", "running": true, "session_ready": true, "busy": false,
        "game": {"source": "steam", "id": "100", "state": "opening", "attention": true}
    })
    .to_string();
    f.fake.status_file("open-console-1", &status);
    f.terminate_gracefully();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    assert_eq!(f.session_state(1)["game"]["attention"], true);
}

#[test]
fn t11_game_report_stage_progress_is_validated_published_and_cleared() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let mut ws_admin = WsClient::connect(&f.world.admin_socket(), "/events");
    let mut ws_slot = WsClient::connect(&f.world.slot_socket(1), "/events");
    assert_eq!(ws_admin.read_json().unwrap()["type"], "snapshot");
    assert_eq!(ws_slot.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);

    let reported = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"state":"opening","source":"steam","id":"100","stage":"starting_client","progress":0}"#,
        ),
    );
    assert_eq!(reported.status, 200, "{}", reported.body);
    assert_eq!(reported.json()["changed"], true);
    let game = f.session_state(1)["game"].clone();
    assert_eq!(game["state"], "opening");
    assert_eq!(game["stage"], "starting_client");
    assert_eq!(game["progress"], 0);
    let event = read_matching_event(&mut ws_slot, |event| {
        event["type"] == "game" && event["stage"] == "starting_client"
    });
    assert_eq!(event["progress"], 0);
    assert_eq!(event["source"], "steam");
    assert_eq!(event["id"], "100");
    let admin_event = read_matching_event(&mut ws_admin, |event| {
        event["type"] == "game" && event["stage"] == "starting_client"
    });
    assert_eq!(admin_event["progress"], 0);
    let status_out = f.cli(&["status"]);
    assert_eq!(status_out.status.code(), Some(0), "{status_out:?}");
    assert!(
        stdout(&status_out).contains("game\t1\tsteam\t100\topening\tstarting_client\t0"),
        "{}",
        stdout(&status_out)
    );

    // An identical repeated report changes and publishes nothing.
    let same = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"state":"opening","source":"steam","id":"100","stage":"starting_client","progress":0}"#,
        ),
    );
    assert_eq!(same.status, 200, "{}", same.body);
    assert_eq!(same.json()["changed"], false);
    ws_admin.set_timeout(Duration::from_millis(150));
    loop {
        match ws_admin.read_json() {
            Ok(event) => assert_ne!(
                event["type"], "game",
                "identical report published a game event: {event}"
            ),
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                break
            }
            Err(err) => panic!("event stream failed: {err}"),
        }
    }

    let updated = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"state":"opening","source":"steam","id":"100","stage":"updating_client","progress":55}"#,
        ),
    );
    assert_eq!(updated.status, 200, "{}", updated.body);
    assert_eq!(updated.json()["changed"], true);
    assert_eq!(f.session_state(1)["game"]["stage"], "updating_client");
    assert_eq!(f.session_state(1)["game"]["progress"], 55);
    let event = read_matching_event(&mut ws_slot, |event| {
        event["type"] == "game" && event["stage"] == "updating_client"
    });
    assert_eq!(event["progress"], 55);

    // Bad progress is dropped but the report still counts and keeps the stage.
    for bad in ["101", "-1", "42.5", "\"40\"", "true", "null"] {
        let body = format!(
            r#"{{"state":"opening","source":"steam","id":"100","stage":"installing","progress":{bad}}}"#
        );
        let response = f.slot(1, "POST", "/session/game-state", Some(&body));
        assert_eq!(response.status, 200, "{bad}: {}", response.body);
        let game = f.session_state(1)["game"].clone();
        assert_eq!(game["stage"], "installing", "{bad}: {game}");
        assert!(game.get("progress").is_none(), "{bad}: {game}");
    }

    // Unknown/wrong-typed stage is dropped and a state change without a
    // stage clears the previous one.
    let unknown = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100","stage":"booting","progress":40}"#),
    );
    assert_eq!(unknown.status, 200, "{}", unknown.body);
    assert_eq!(unknown.json()["changed"], true);
    let game = f.session_state(1)["game"].clone();
    assert_eq!(game["state"], "running");
    assert!(game.get("stage").is_none(), "{game}");
    assert!(game.get("progress").is_none(), "{game}");
    let event = read_matching_event(&mut ws_slot, |event| {
        event["type"] == "game" && event["state"] == "running"
    });
    assert!(event.get("stage").is_none(), "{event}");
    assert!(event.get("progress").is_none(), "{event}");

    // A valid stage with no progress and progress without a stage.
    let staged = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100","stage":"syncing"}"#),
    );
    assert_eq!(staged.status, 200, "{}", staged.body);
    assert_eq!(f.session_state(1)["game"]["stage"], "syncing");
    assert!(f.session_state(1)["game"].get("progress").is_none());
    let progress_only = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100","progress":40}"#),
    );
    assert_eq!(progress_only.status, 200, "{}", progress_only.body);
    assert_eq!(f.session_state(1)["game"]["stage"], "syncing");
    assert!(f.session_state(1)["game"].get("progress").is_none());
}

#[test]
fn t11_natural_closing_blocks_launches_and_ends_with_truthful_reason() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let mut ws = WsClient::connect(&f.world.slot_socket(1), "/events");
    assert_eq!(ws.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);

    // The game ended by itself and the client is closing: the image reports
    // running -> closing without a player request.
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"100","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);
    assert_eq!(closing.json()["changed"], true);
    let game = f.session_state(1)["game"].clone();
    assert_eq!(game["state"], "closing");
    assert_eq!(game["stage"], "closing_client");

    // Kept until ended, and another launch is refused with game_running.
    let same = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_error(&same, 409, "game_running");
    let different = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_error(&different, 409, "game_running");
    assert!(different.body.contains("100"), "{}", different.body);
    assert_eq!(f.session_state(1)["game"]["state"], "closing");

    let ended = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"ended","source":"steam","id":"100","reason":"exited"}"#),
    );
    assert_eq!(ended.status, 200, "{}", ended.body);
    assert!(f.session_state(1).get("game").is_none());
    let event = read_matching_event(&mut ws, |event| event["type"] == "game_ended");
    assert_eq!(event["id"], "100");
    assert_eq!(event["reason"], "exited");
    assert!(event.get("message").is_none(), "{event}");

    // A failed opening keeps failed even though the client is closed after it.
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let opening = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"opening","source":"steam","id":"200","stage":"launching"}"#),
    );
    assert_eq!(opening.status, 200, "{}", opening.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"200","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);
    assert_eq!(f.session_state(1)["game"]["state"], "closing");
    let failed = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"state":"ended","source":"steam","id":"200","reason":"failed","message":"the game could not be opened"}"#,
        ),
    );
    assert_eq!(failed.status, 200, "{}", failed.body);
    assert!(f.session_state(1).get("game").is_none());
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "game_ended" && event["id"] == "200"
    });
    assert_eq!(event["reason"], "failed");
    assert_eq!(event["message"], "the game could not be opened");
}

#[test]
fn t11_player_close_during_natural_closing_waits_without_signalling_twice() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    assert_eq!(ws.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"100","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);

    let close_invocations_before = f
        .fake
        .invocations()
        .iter()
        .filter(|call| call.iter().any(|arg| arg == "close-game"))
        .count();
    let socket = f.world.slot_socket(1);
    let closer = std::thread::spawn(move || {
        unix_request(&socket, "POST", "/session/close-game", None).expect("close request")
    });
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        f.session_state(1)["game"]["state"],
        "closing",
        "close-game must keep waiting while the client closes"
    );
    assert_eq!(
        f.fake
            .invocations()
            .iter()
            .filter(|call| call.iter().any(|arg| arg == "close-game"))
            .count(),
        close_invocations_before,
        "asking to close while already closing must not signal twice"
    );

    let ended = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"ended","source":"steam","id":"100","reason":"exited"}"#),
    );
    assert_eq!(ended.status, 200, "{}", ended.body);
    let response = closer.join().expect("close thread");
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["outcome"], "closed");
    assert!(f.session_state(1).get("game").is_none());
    let event = read_matching_event(&mut ws, |event| event["type"] == "game_ended");
    assert_eq!(event["reason"], "closed");
    assert_eq!(
        f.fake
            .invocations()
            .iter()
            .filter(|call| call.iter().any(|arg| arg == "close-game"))
            .count(),
        close_invocations_before
    );
}

#[test]
fn t11_close_on_closing_ends_when_helper_status_shows_the_game_gone() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false,"game_state_known":true,"game":{"source":"steam","id":"100","state":"closing","stage":"closing_client"}}"#,
    );
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"100","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);

    let socket = f.world.slot_socket(1);
    let (tx, rx) = std::sync::mpsc::channel();
    let closer = std::thread::spawn(move || {
        let response = unix_request(&socket, "POST", "/session/close-game", None);
        tx.send(response.map(|r| (r.status, r.body))).unwrap();
    });
    thread::sleep(Duration::from_millis(150));
    // The image's ended report is lost; its status now shows the game gone.
    f.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false,"game_state_known":true,"game":null}"#,
    );
    let outcome = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("close-game did not consult the helper status when the ended report was lost")
        .expect("close request");
    assert_eq!(outcome.0, 200, "{}", outcome.1);
    closer.join().unwrap();
    let body: Value = serde_json::from_str(&outcome.1).unwrap();
    assert_eq!(body["outcome"], "closed");
    assert!(f.session_state(1).get("game").is_none());
}

#[test]
fn t11_restart_during_closing_restores_stage_and_tolerates_its_absence() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.fake.set("ps.out", "1\n");
    f.pick(1, "a");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"state":"closing","source":"steam","id":"100","stage":"closing_client","progress":40}"#,
        ),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);
    assert_eq!(f.session_state(1)["game"]["stage"], "closing_client");
    assert_eq!(f.session_state(1)["game"]["progress"], 40);

    let status = json!({
        "profile": "a", "running": true, "session_ready": true, "busy": false,
        "game_state_known": true,
        "game": {"source": "steam", "id": "100", "state": "closing",
                 "stage": "closing_client", "progress": 40}
    })
    .to_string();
    f.fake.status_file("open-console-1", &status);
    f.terminate_gracefully();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    let game = f.session_state(1)["game"].clone();
    assert_eq!(game["state"], "closing");
    assert_eq!(game["stage"], "closing_client");
    assert_eq!(game["progress"], 40);

    // Status without stage/progress is tolerated.
    let status = json!({
        "profile": "a", "running": true, "session_ready": true, "busy": false,
        "game_state_known": true,
        "game": {"source": "steam", "id": "100", "state": "closing"}
    })
    .to_string();
    f.fake.status_file("open-console-1", &status);
    f.terminate_gracefully();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    let game = f.session_state(1)["game"].clone();
    assert_eq!(game["state"], "closing");
    assert!(game.get("stage").is_none(), "{game}");
    assert!(game.get("progress").is_none(), "{game}");
}

#[test]
fn t11_other_sessions_stay_responsive_while_close_game_waits() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.start_console(2);
    f.pick(1, "a");
    f.pick(2, "b");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    f.fake.set("oc-profile.close-game.gate", "1");
    f.fake
        .set("oc-profile.close-game.stdout", "outcome=closed\n");
    let socket = f.world.slot_socket(1);
    let closer = std::thread::spawn(move || {
        unix_request(&socket, "POST", "/session/close-game", None).expect("close request")
    });
    wait_for_path(&f.fake.control.join("oc-profile.close-game.started"));
    let start = Instant::now();
    assert_eq!(f.admin("GET", "/status", None).status, 200);
    assert_eq!(f.slot(2, "GET", "/session", None).status, 200);
    let other = f.slot(2, "GET", "/games", None);
    assert_eq!(other.status, 200);
    assert!(
        start.elapsed() < Duration::from_millis(1200),
        "close-game blocked other sessions: {:?}",
        start.elapsed()
    );
    let ended = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"ended","source":"steam","id":"100","reason":"exited"}"#),
    );
    assert_eq!(ended.status, 200, "{}", ended.body);
    f.fake.clear("oc-profile.close-game.gate");
    let response = closer.join().expect("close thread");
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["outcome"], "closed");
    f.fake.clear("oc-profile.close-game.stdout");
}

#[test]
fn t11_release_and_stop_during_closing_end_clean() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    assert_eq!(ws.read_json().unwrap()["type"], "snapshot");

    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"100","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);
    let released = f.slot(1, "DELETE", "/session/profile", None);
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(f.session_state(1)["state"], "idle");
    assert!(f.session_state(1).get("game").is_none());
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "game_ended" && event["id"] == "100"
    });
    assert_eq!(event["reason"], "closed");

    // Stop while the client closes also ends clean.
    f.pick(1, "a");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"200"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"200"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"200","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);
    let stopped = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(
        f.admin("GET", "/consoles", None).json()["consoles"][0]["running"],
        false
    );
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "game_ended" && event["id"] == "200"
    });
    assert_eq!(event["reason"], "closed");
}

#[test]
fn t11_pick_does_not_prepare_sources_and_legacy_prepare_keys_are_ignored() {
    let mut f = TestDaemon::new();
    let config = f
        .config_text()
        .replace("[library]", "[prepare]\nenabled = true\n\n[library]")
        .replace("id = \"a\"\n", "id = \"a\"\nprepare = true\n");
    let before = config.clone();
    f.write_config(&config);
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.pick(1, "a");
    thread::sleep(Duration::from_millis(200));
    assert!(
        !f.fake.invocations().iter().any(|call| {
            call.windows(3)
                .any(|w| w == ["oc-profile", "prepare", "steam"])
        }),
        "picking a profile must not start the source in the background"
    );
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let reload = f.admin("POST", "/config/reload", None);
    assert_eq!(reload.status, 200, "{}", reload.body);
    assert_eq!(
        f.config_text(),
        before,
        "loading a config with legacy prepare keys must not rewrite it"
    );
}

#[test]
fn t11_waiting_for_a_closing_client_is_bounded() {
    let mut f = TestDaemon::new();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
        cmd.env("OCD_CLOSE_GAME_TIMEOUT_MS", "200");
    });
    f.start_console(1);
    f.pick(1, "a");
    let launched = f.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"steam","id":"100"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let running = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"running","source":"steam","id":"100"}"#),
    );
    assert_eq!(running.status, 200, "{}", running.body);
    let closing = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"closing","source":"steam","id":"100","stage":"closing_client"}"#),
    );
    assert_eq!(closing.status, 200, "{}", closing.body);
    let start = Instant::now();
    let response = f.slot(1, "POST", "/session/close-game", None);
    assert_error(&response, 504, "runtime_timeout");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "close-game wait was not bounded: {:?}",
        start.elapsed()
    );
    assert_eq!(f.session_state(1)["game"]["state"], "closing");
    let ended = f.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"state":"ended","source":"steam","id":"100","reason":"exited"}"#),
    );
    assert_eq!(ended.status, 200, "{}", ended.body);
    assert!(f.session_state(1).get("game").is_none());
}

fn console_json(f: &TestDaemon, index: u32) -> Value {
    f.admin("GET", "/consoles", None)
        .json()
        .get("consoles")
        .and_then(Value::as_array)
        .and_then(|consoles| {
            consoles
                .iter()
                .find(|entry| entry["index"].as_u64() == Some(index as u64))
                .cloned()
        })
        .unwrap_or_else(|| panic!("console {index} missing from GET /consoles"))
}

fn restart_required(f: &TestDaemon, index: u32) -> (Vec<String>, Vec<String>) {
    let entry = console_json(f, index);
    let value = entry
        .get("restart_required")
        .unwrap_or_else(|| panic!("restart_required missing from console: {entry}"));
    let list = |key: &str| -> Vec<String> {
        value
            .get(key)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("restart_required.{key} missing: {value}"))
            .iter()
            .map(|item| {
                item.as_str()
                    .unwrap_or_else(|| panic!("restart_required.{key} item not a string: {item}"))
                    .to_string()
            })
            .collect()
    };
    (list("profiles"), list("games"))
}

fn add_ready_game(f: &TestDaemon, id: &str, name: &str) -> PathBuf {
    let dir = make_game_dir(&f.world.home.join("Juegos"), id, "game.exe");
    let out = f.cli(&[
        "game",
        "add",
        id,
        "--name",
        name,
        "--dir",
        &dir.display().to_string(),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    dir
}

fn add_pending_game(f: &TestDaemon, id: &str, name: &str) {
    let dir = make_game_dir(&f.world.home.join("Juegos"), id, "game.exe");
    let out = f.cli(&[
        "game",
        "confirm",
        id,
        "--name",
        name,
        "--dir",
        &dir.display().to_string(),
        "--exe",
        "game.exe",
        "--proton",
        "",
        "--no-args",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn restart_required_lists_only_unusable_profile_and_game_changes_and_updates_events() {
    let mut f = TestDaemon::new();
    install_proton(&f.library.join("common"), "Proton - Experimental");
    add_ready_game(&f, "g1", "Game One");
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
    f.start_console(1);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));

    let mut ws = WsClient::connect(&f.world.admin_socket(), "/events");
    let first = ws.read_json().expect("initial snapshot");
    assert_eq!(
        first["snapshot"]["consoles"][0]["restart_required"],
        json!({"profiles": [], "games": []})
    );

    let home_c = f.world.profile_home("c");
    let out = f.cli(&[
        "profile",
        "add",
        "c",
        "--name",
        "Profile C",
        "--home",
        &home_c.display().to_string(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(restart_required(&f, 1), (vec!["c".to_string()], vec![]));
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "state"
            && event["snapshot"]["consoles"][0]["restart_required"]["profiles"]
                .as_array()
                .is_some_and(|profiles| profiles.iter().any(|id| id == "c"))
    });
    assert_eq!(event["snapshot"]["consoles"][0]["running"], true);

    // Pending and unavailable games never ask for a restart.
    add_pending_game(&f, "p1", "Pending One");
    assert_eq!(restart_required(&f, 1), (vec!["c".to_string()], vec![]));
    let dir2 = add_ready_game(&f, "g2", "Game Two");
    assert_eq!(
        restart_required(&f, 1),
        (vec!["c".to_string()], vec!["g2".to_string()])
    );
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "state"
            && event["snapshot"]["consoles"][0]["restart_required"]["games"]
                .as_array()
                .is_some_and(|games| games.iter().any(|id| id == "g2"))
    });
    assert_eq!(
        event["snapshot"]["consoles"][0]["restart_required"]["profiles"],
        json!(["c"])
    );

    fs::remove_dir_all(&dir2).unwrap();
    assert_eq!(restart_required(&f, 1), (vec!["c".to_string()], vec![]));
    assert_eq!(
        make_game_dir(&f.world.home.join("Juegos"), "g2", "game.exe"),
        dir2
    );
    assert_eq!(
        restart_required(&f, 1),
        (vec!["c".to_string()], vec!["g2".to_string()])
    );

    let stopped = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
    let started = f.admin("POST", "/consoles/1/start", None);
    assert_eq!(started.status, 200, "{}", started.body);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
}

#[test]
fn restart_required_survives_daemon_re_adoption_and_detects_changed_homes_and_definitions() {
    let mut f = TestDaemon::new();
    install_proton(&f.library.join("common"), "Proton - Experimental");
    add_ready_game(&f, "g1", "Game One");
    let home_b = f.world.profile_home("b");
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));

    f.fake.set("ps.out", "1\n");
    assert!(f.terminate_gracefully().is_some());
    let home_b_new = f.world.temp.path().join("profiles/b-moved");
    fs::create_dir_all(&home_b_new).unwrap();
    let home_c = f.world.profile_home("c");
    let mut config = f.config_text();
    config = config.replace(
        &format!("home = \"{}\"", home_b.display()),
        &format!("home = \"{}\"", home_b_new.display()),
    );
    config = config.replace("name = \"Game One\"", "name = \"Game One Edited\"");
    let extra = format!(
        "[[profiles]]\nid = \"c\"\nname = \"Profile C\"\nhome = \"{}\"\n",
        home_c.display()
    );
    config = f.with_before_library(&config, &extra);
    f.write_config(&config);
    add_ready_game(&f, "g2", "Game Two");
    add_pending_game(&f, "p1", "Pending One");

    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    assert_eq!(console_json(&f, 1)["running"], true);
    assert_eq!(
        restart_required(&f, 1),
        (
            vec!["b".to_string(), "c".to_string()],
            vec!["g1".to_string(), "g2".to_string()]
        )
    );
    let stopped = f.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let started = f.admin("POST", "/consoles/1/start", None);
    assert_eq!(started.status, 200, "{}", started.body);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
}

#[test]
fn picking_profile_mounted_with_changed_home_is_refused_as_not_mounted() {
    let mut f = TestDaemon::new();
    let home_b = f.world.profile_home("b");
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.fake.set("ps.out", "1\n");
    assert!(f.terminate_gracefully().is_some());
    let home_b_new = f.world.temp.path().join("profiles/b-moved");
    fs::create_dir_all(&home_b_new).unwrap();
    let mut config = f.config_text();
    config = config.replace(
        &format!("home = \"{}\"", home_b.display()),
        &format!("home = \"{}\"", home_b_new.display()),
    );
    f.write_config(&config);
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    assert_eq!(console_json(&f, 1)["running"], true);
    assert_eq!(restart_required(&f, 1), (vec!["b".to_string()], vec![]));
    let pick = f.slot(1, "POST", "/session/profile", Some(r#"{"profile":"b"}"#));
    assert_error(&pick, 409, "profile_not_mounted");
}

#[test]
fn restart_required_ignores_removed_profiles_and_games_and_slot_api_never_sees_it() {
    let mut f = TestDaemon::new();
    install_proton(&f.library.join("common"), "Proton - Experimental");
    add_ready_game(&f, "g1", "Game One");
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    let home_b = f.world.profile_home("b");
    let home_a = f.world.profile_home("a");
    f.fake.set("ps.out", "1\n");
    assert!(f.terminate_gracefully().is_some());

    // New config keeps profile a and drops b and g1, both mounted in the
    // still-running container; removed entries do not ask for a restart.
    let library = &f.library;
    f.write_config(&format!(
        "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\
         [[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = 28989\n\
         [[consoles]]\nindex = 2\nname = \"Sala\"\nport = 29089\n\
         [library]\nsteamapps = \"{}\"\n",
        home_a.display(),
        library.display()
    ));
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "999999");
    });
    assert_eq!(console_json(&f, 1)["running"], true);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));

    // Add a distinctive profile and game, then check admin answers contain only
    // ids and the slot API never exposes the field or host paths.
    let custom_home = f.world.temp.path().join("secret-profile-home");
    fs::create_dir_all(&custom_home).unwrap();
    let added = f.admin(
        "POST",
        "/config/profiles",
        Some(&format!(
            "{{\"id\":\"secretp\",\"name\":\"Secret Profile\",\"home\":\"{}\"}}",
            custom_home.display()
        )),
    );
    assert_eq!(added.status, 200, "{}", added.body);
    let game_dir = make_game_dir(
        &f.world.temp.path().join("secret-games"),
        "secretgame",
        "game.exe",
    );
    let out = f.cli(&[
        "game",
        "add",
        "secretg",
        "--name",
        "Secret Game",
        "--dir",
        &game_dir.display().to_string(),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let admin = f.admin("GET", "/consoles", None);
    assert_eq!(admin.status, 200);
    assert!(
        !admin.body.contains(&custom_home.display().to_string()),
        "{}",
        admin.body
    );
    assert!(
        !admin.body.contains(&game_dir.display().to_string()),
        "{}",
        admin.body
    );
    assert_eq!(
        restart_required(&f, 1),
        (vec!["secretp".to_string()], vec!["secretg".to_string()])
    );

    let session = f.slot(1, "GET", "/session", None);
    assert_eq!(session.status, 200);
    assert!(
        !session.body.contains("restart_required"),
        "{}",
        session.body
    );
    let mut slot_ws = WsClient::connect(&f.world.slot_socket(1), "/events");
    let snapshot = slot_ws.read_json().expect("slot snapshot");
    let text = snapshot.to_string();
    assert!(!text.contains("restart_required"), "{text}");
    assert!(!text.contains(&custom_home.display().to_string()), "{text}");
    assert!(!text.contains(&game_dir.display().to_string()), "{text}");
    let _ = home_b;
}

#[test]
fn restart_required_ignores_a_profile_whose_home_is_missing() {
    let mut f = TestDaemon::new();
    let home_b = f.world.profile_home("b");
    fs::remove_dir_all(&home_b).unwrap();
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));

    // Picking it while the home is missing says the home is missing, not that
    // the console needs a restart.
    let pick = f.slot(1, "POST", "/session/profile", Some(r#"{"profile":"b"}"#));
    assert_error(&pick, 409, "profile_home_missing");
    assert!(
        pick.json()["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.contains(&home_b.display().to_string())),
        "{}",
        pick.body
    );

    // When the home comes back the running console still cannot mount it, so
    // it is listed until the console is restarted.
    fs::create_dir_all(&home_b).unwrap();
    f.admin("POST", "/config/reload", None);
    wait_until("profile listed once home returns", || {
        restart_required(&f, 1).0 == vec!["b".to_string()]
    });
    let pick = f.slot(1, "POST", "/session/profile", Some(r#"{"profile":"b"}"#));
    assert_error(&pick, 409, "profile_not_mounted");
    assert_eq!(f.admin("POST", "/consoles/1/stop", None).status, 200);
    assert_eq!(f.admin("POST", "/consoles/1/start", None).status, 200);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
    let pick = f.slot(1, "POST", "/session/profile", Some(r#"{"profile":"b"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
}

#[test]
fn game_added_while_a_console_starts_is_usable_after_restart() {
    let mut f = TestDaemon::new();
    install_proton(&f.library.join("common"), "Proton - Experimental");
    add_ready_game(&f, "g1", "Game One");
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    f.fake.set("run.gate", "1");
    let socket = f.world.admin_socket();
    let starting = thread::spawn(move || unix_request(&socket, "POST", "/consoles/2/start", None));
    wait_for_path(&f.fake.control.join("run.started"));
    add_ready_game(&f, "g2", "Game Two");
    fs::remove_file(f.fake.control.join("run.gate")).unwrap();
    assert_eq!(starting.join().unwrap().unwrap().status, 200);

    // The start already in flight kept the pre-add snapshot: labels match the
    // mounted games and neither claims g2.
    let console2_games = fs::read_to_string(
        f.fake
            .control
            .join("containers/open-console-2/labels/open-console.games"),
    )
    .unwrap();
    assert_eq!(console2_games, "g1", "labels must match the mounts");
    let run2 = f
        .fake
        .invocations()
        .into_iter()
        .find(|call| {
            call.first().map(String::as_str) == Some("run")
                && call.windows(2).any(|w| w == ["--name", "open-console-2"])
        })
        .expect("console 2 run call");
    assert!(
        !run2.iter().any(|arg| arg.contains("/run/oc-games/g2")),
        "{run2:?}"
    );

    assert_eq!(f.admin("POST", "/consoles/1/stop", None).status, 200);
    assert_eq!(f.admin("POST", "/consoles/1/start", None).status, 200);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
    let console1_games = fs::read_to_string(
        f.fake
            .control
            .join("containers/open-console-1/labels/open-console.games"),
    )
    .unwrap();
    assert!(console1_games.contains("g2"), "{console1_games}");
}

#[test]
fn stale_profile_homes_metadata_from_another_instance_is_ignored() {
    let mut f = TestDaemon::new();
    let home_b = f.world.profile_home("b");
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    f.start_console(1);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
    f.fake.set("ps.out", "1\n");
    assert!(f.terminate_gracefully().is_some());

    // Leave console 1's host metadata from the old instance in place, but
    // adopt a container with another instance label and a changed profile
    // home: the old record must not produce a false restart notice.
    f.fake.remove_container("open-console-1");
    f.fake.create_container(
        "open-console-1",
        "id-other-instance",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "5"),
            ("open-console.profiles", "a,b"),
            ("open-console.games", ""),
            ("open-console.instance", "inst-other"),
        ],
    );
    let home_b_new = f.world.temp.path().join("profiles/b-new-instance");
    fs::create_dir_all(&home_b_new).unwrap();
    let config = f.config_text().replace(
        &format!("home = \"{}\"", home_b.display()),
        &format!("home = \"{}\"", home_b_new.display()),
    );
    f.write_config(&config);
    f.start_with(|cmd| {
        cmd.env("OCD_RECHECK_INTERVAL_MS", "600000");
    });
    assert_eq!(console_json(&f, 1)["running"], true);
    assert_eq!(restart_required(&f, 1), (vec![], vec![]));
}
