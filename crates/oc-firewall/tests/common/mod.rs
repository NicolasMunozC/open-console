#![allow(dead_code)]

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let base = if Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!("ocf-{}-{}-{}", std::process::id(), nanos, n));
        fs::create_dir(&path).expect("create temp dir");
        Self { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct TestEnv {
    pub temp: TempDir,
}

impl TestEnv {
    pub fn new() -> Self {
        Self {
            temp: TempDir::new(),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    pub fn lock_path(&self) -> PathBuf {
        self.path("firewall.lock")
    }

    pub fn fake(&self, tool: &str) -> PathBuf {
        self.path(&format!("fake-{tool}"))
    }

    pub fn state(&self, tool: &str) -> PathBuf {
        self.path(&format!("{tool}.state"))
    }

    pub fn control(&self, tool: &str) -> PathBuf {
        self.path(&format!("{tool}.control"))
    }

    pub fn log(&self, tool: &str) -> PathBuf {
        self.path(&format!("{tool}.log"))
    }

    pub fn write_state(&self, tool: &str, text: &str) {
        fs::write(self.state(tool), text).expect("write fake state");
    }

    pub fn read_state(&self, tool: &str) -> String {
        fs::read_to_string(self.state(tool)).unwrap_or_default()
    }

    pub fn set_control(&self, tool: &str, text: &str) {
        fs::write(self.control(tool), text).expect("write fake control");
    }

    pub fn clear_control(&self, tool: &str) {
        let _ = fs::remove_file(self.control(tool));
    }

    pub fn read_log(&self, tool: &str) -> String {
        fs::read_to_string(self.log(tool)).unwrap_or_default()
    }

    pub fn clear_log(&self, tool: &str) {
        let _ = fs::remove_file(self.log(tool));
    }

    pub fn install_fake(&self, tool: &str) -> PathBuf {
        let script = match tool {
            "ufw" => FAKE_UFW,
            "firewalld" => FAKE_FIREWALLD,
            "nft" => FAKE_NFT,
            "iptables" => FAKE_IPTABLES,
            other => panic!("unknown fake tool {other}"),
        };
        let base = self.temp.path().to_str().expect("utf8 temp path");
        let text = script.replace("@BASE@", base).replace("@TOOL@", tool);
        let path = self.fake(tool);
        fs::write(&path, text).expect("write fake tool");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod fake tool");
        path
    }

    pub fn install_script(&self, name: &str, body: &str) -> PathBuf {
        let base = self.temp.path().to_str().expect("utf8 temp path");
        let text = body.replace("@BASE@", base);
        let path = self.path(name);
        fs::write(&path, text).expect("write script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod script");
        path
    }

    /// Base command with a cleared environment, debug test overrides pointing
    /// at private temp paths, and no inherited host tools.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_oc-firewall"));
        cmd.env_clear();
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.env("OCF_TEST_ALLOW_NONROOT", "1");
        cmd.env("OCF_TEST_SUBNETS", "192.168.1.0/24");
        cmd.env("OCF_TEST_LOCK_FILE", self.lock_path());
        cmd.env("OCF_TEST_UFW", self.fake("ufw"));
        cmd.env("OCF_TEST_FIREWALLD", self.fake("firewalld"));
        cmd.env("OCF_TEST_NFT", self.fake("nft"));
        cmd.env("OCF_TEST_IPTABLES", self.fake("iptables"));
        cmd.args(args);
        cmd.stdin(Stdio::null());
        cmd
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run oc-firewall")
    }

    pub fn run_with(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut cmd = self.command(args);
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.output().expect("run oc-firewall")
    }

    pub fn run_ok(&self, args: &[&str]) -> Output {
        let out = self.run(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "args {args:?}\nstdout: {}\nstderr: {}",
            stdout(&out),
            stderr(&out)
        );
        out
    }
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

pub fn works_with_closed_stdio(program: &Path, args: &[&str], envs: &[(&str, &str)]) -> i32 {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(program);
    cmd.env_clear();
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.args(args);
    unsafe {
        cmd.pre_exec(|| {
            libc_close(0);
            libc_close(1);
            libc_close(2);
            Ok(())
        });
    }
    let mut child = cmd.spawn().expect("spawn with closed stdio");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().expect("wait") {
            return status.code().unwrap_or(-1);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("helper hung with closed stdio");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn libc_close(fd: i32) {
    unsafe {
        // libc is a workspace dependency of the helper crate but not a dev
        // dependency here; closing raw fds uses the C library directly.
        extern "C" {
            fn close(fd: i32) -> i32;
        }
        close(fd);
    }
}

pub fn arg(path: &Path) -> &OsStr {
    path.as_os_str()
}

pub fn log_contains(log: &str, needle: &str) -> bool {
    log.lines().any(|line| line.contains(needle))
}

pub fn assert_empty_log(env: &TestEnv, tool: &str) {
    let log = env.read_log(tool);
    assert!(log.is_empty(), "{tool} called unexpectedly:\n{log}");
}

pub fn write_file(path: &Path, text: &str) {
    let mut file = fs::File::create(path).expect("create file");
    file.write_all(text.as_bytes()).expect("write file");
}

const FAKE_UFW: &str = r#"#!/usr/bin/python3
import os, sys
base = "@BASE@"
state_path = os.path.join(base, "ufw.state")
control_path = os.path.join(base, "ufw.control")
log_path = os.path.join(base, "ufw.log")

def log():
    with open(log_path, "a") as f:
        f.write("\t".join(sys.argv[1:]) + "\n")

def control():
    data = {"fail_status": False, "fail_add": [], "fail_delete": set()}
    if os.path.exists(control_path):
        for line in open(control_path):
            parts = line.strip().split("\t")
            if not parts or not parts[0]: continue
            if parts[0] == "fail_status":
                data["fail_status"] = True
            elif parts[0] == "fail_add" and len(parts) > 1:
                src = parts[2] if len(parts) > 2 and parts[2] else None
                data["fail_add"].append((parts[1], src))
            elif parts[0] == "fail_delete" and len(parts) > 1:
                data["fail_delete"].add(parts[1])
    return data

def read_state():
    active = False
    rules = []
    if os.path.exists(state_path):
        lines = open(state_path).read().splitlines()
        for i, line in enumerate(lines):
            if i == 0:
                active = line.strip() == "active"
            elif line.strip():
                parts = line.split("\t")
                while len(parts) < 4: parts.append("")
                rules.append({"port": parts[0], "proto": parts[1], "source": parts[2], "tag": parts[3]})
    return active, rules

def write_state(active, rules):
    with open(state_path, "w") as f:
        f.write("active\n" if active else "inactive\n")
        for r in rules:
            f.write("\t".join([r["port"], r["proto"], r["source"], r["tag"]]) + "\n")

log()
args = sys.argv[1:]
active, rules = read_state()
ctl = control()
if args == ["status"]:
    if ctl["fail_status"]:
        print("ERROR: simulated status failure", file=sys.stderr)
        sys.exit(1)
    print("Status: active" if active else "Status: inactive")
    sys.exit(0)
if args == ["status", "numbered"]:
    if ctl["fail_status"]:
        print("ERROR: simulated status failure", file=sys.stderr)
        sys.exit(1)
    print("Status: active" if active else "Status: inactive")
    print()
    for i, r in enumerate(rules, 1):
        tag = (" # " + r["tag"]) if r["tag"] else ""
        print("[%2d] %-26s %-12s%-26s%s" % (i, r["port"] + "/" + r["proto"], "ALLOW IN", r["source"], tag))
    sys.exit(0)
if len(args) >= 2 and args[0] == "allow":
    # allow from SRC to any port PORT proto PROTO comment TAG
    try:
        src = args[2]
        port = args[6]
        proto = args[8]
        tag = args[10]
        ok = args[1] == "from" and args[3] == "to" and args[4] == "any" and args[5] == "port" and args[7] == "proto" and args[9] == "comment"
    except IndexError:
        ok = False
    if not ok:
        print("ERROR: bad allow argv", file=sys.stderr)
        sys.exit(1)
    if any(p == port and (s is None or s == src) for p, s in ctl["fail_add"]):
        print("ERROR: simulated add failure " + port, file=sys.stderr)
        sys.exit(1)
    rules.append({"port": port, "proto": proto, "source": src, "tag": tag})
    write_state(active, rules)
    print("Rule added")
    sys.exit(0)
if len(args) == 3 and args[0] == "--force" and args[1] == "delete":
    try:
        n = int(args[2])
    except ValueError:
        print("ERROR: bad delete number", file=sys.stderr)
        sys.exit(1)
    if n < 1 or n > len(rules):
        print("ERROR: Could not find rule '%d'" % n, file=sys.stderr)
        sys.exit(1)
    if rules[n-1]["port"] in ctl["fail_delete"]:
        print("ERROR: simulated delete failure " + rules[n-1]["port"], file=sys.stderr)
        sys.exit(1)
    del rules[n-1]
    write_state(active, rules)
    print("Rule deleted")
    sys.exit(0)
print("ERROR: unsupported fake ufw argv " + repr(args), file=sys.stderr)
sys.exit(1)
"#;

const FAKE_FIREWALLD: &str = r#"#!/usr/bin/python3
import os, sys
base = "@BASE@"
state_path = os.path.join(base, "firewalld.state")
control_path = os.path.join(base, "firewalld.control")
log_path = os.path.join(base, "firewalld.log")

def log():
    with open(log_path, "a") as f:
        f.write("\t".join(sys.argv[1:]) + "\n")

def control():
    data = {"fail_add": [], "fail_remove": [], "zone_of_interface": {}}
    if os.path.exists(control_path):
        for line in open(control_path):
            parts = line.rstrip("\n").split("\t")
            if not parts or not parts[0]: continue
            if parts[0] == "fail_add" and len(parts) >= 3:
                data["fail_add"].append((parts[1], parts[2]))
            elif parts[0] == "fail_remove" and len(parts) >= 3:
                data["fail_remove"].append((parts[1], parts[2]))
            elif parts[0] == "zone_of_interface" and len(parts) >= 3:
                data["zone_of_interface"][parts[1]] = parts[2]
    return data

def read_state():
    active = False
    default = "public"
    zones = ["public"]
    rules = []
    if os.path.exists(state_path):
        for i, line in enumerate(open(state_path).read().splitlines()):
            if i == 0:
                active = line.strip() == "active"
            elif line.startswith("default\t"):
                default = line.split("\t")[1]
            elif line.startswith("zones\t"):
                zones = line.split("\t")[1:]
            elif line.startswith("rule\t"):
                parts = line.split("\t")
                if len(parts) >= 5:
                    rules.append({"zone": parts[1], "perm": parts[2], "rule": parts[3]})
                elif len(parts) == 4:
                    # classify mode in field 2
                    rules.append({"zone": parts[1], "perm": parts[2], "rule": parts[3]})
    return active, default, zones, rules

def write_state(active, default, zones, rules):
    with open(state_path, "w") as f:
        f.write("active\n" if active else "inactive\n")
        f.write("default\t" + default + "\n")
        f.write("zones\t" + "\t".join(zones) + "\n")
        for r in rules:
            f.write("rule\t" + r["zone"] + "\t" + r["perm"] + "\t" + r["rule"] + "\n")

log()
args = sys.argv[1:]
active, default, zones, rules = read_state()
ctl = control()
if args == ["--state"]:
    if active:
        print("running")
        sys.exit(0)
    print("not running")
    sys.exit(252)
if not active:
    print("FirewallD is not running", file=sys.stderr)
    sys.exit(252)
if args == ["--get-default-zone"]:
    print(default)
    sys.exit(0)
if args == ["--get-zones"]:
    print(" ".join(zones))
    sys.exit(0)
perm = "--permanent" in args
zone = None
action = None
rule_arg = None
for a in args:
    if a.startswith("--zone="):
        zone = a[len("--zone="):]
    elif a.startswith("--get-zone-of-interface="):
        action = "zone-of-interface"
        rule_arg = a[len("--get-zone-of-interface="):]
    elif a.startswith("--add-rich-rule="):
        action = "add"
        rule_arg = a[len("--add-rich-rule="):]
    elif a.startswith("--remove-rich-rule="):
        action = "remove"
        rule_arg = a[len("--remove-rich-rule="):]
    elif a == "--list-rich-rules":
        action = "list"
    elif a in ("--permanent",):
        pass
    elif a.startswith("--zone="):
        pass
    else:
        pass
if zone is None:
    zone = default
if action == "zone-of-interface":
    if rule_arg in ctl["zone_of_interface"]:
        print(ctl["zone_of_interface"][rule_arg])
        sys.exit(0)
    print("no zone", file=sys.stderr)
    sys.exit(1)
mode = "permanent" if perm else "runtime"
if action == "list":
    for r in rules:
        if r["zone"] == zone and r["perm"] == mode:
            print(r["rule"])
    sys.exit(0)
if action == "add":
    port = ""
    for tok in rule_arg.replace('"', "").split():
        if tok.startswith("port="):
            port = tok.split("=", 1)[1]
    if any(p == port and m in ("both", mode) for p, m in ctl["fail_add"]):
        print("Error: simulated add failure", file=sys.stderr)
        sys.exit(1)
    rules.append({"zone": zone, "perm": mode, "rule": rule_arg})
    write_state(active, default, zones, rules)
    print("success")
    sys.exit(0)
if action == "remove":
    port = ""
    for tok in rule_arg.replace('"', "").split():
        if tok.startswith("port="):
            port = tok.split("=", 1)[1]
    if any(p == port and m in ("both", mode) for p, m in ctl["fail_remove"]):
        print("Error: simulated remove failure", file=sys.stderr)
        sys.exit(1)
    for i, r in enumerate(rules):
        if r["zone"] == zone and r["perm"] == mode and r["rule"] == rule_arg:
            del rules[i]
            write_state(active, default, zones, rules)
            print("success")
            sys.exit(0)
    print("Warning: NOT_ENABLED simulated missing rule", file=sys.stderr)
    sys.exit(1)
print("ERROR: unsupported fake firewalld argv " + repr(args), file=sys.stderr)
sys.exit(1)
"#;

const FAKE_NFT: &str = r#"#!/usr/bin/python3
import os, sys
base = "@BASE@"
state_path = os.path.join(base, "nft.state")
control_path = os.path.join(base, "nft.control")
log_path = os.path.join(base, "nft.log")
with open(log_path, "a") as f:
    f.write("\t".join(sys.argv[1:]) + "\n")
fail = os.path.exists(control_path) and "fail_list" in open(control_path).read()
if fail:
    print("Error: simulated nft failure", file=sys.stderr)
    sys.exit(1)
if sys.argv[1:] != ["list", "ruleset"]:
    print("ERROR: fake nft only lists the ruleset", file=sys.stderr)
    sys.exit(1)
text = ""
if os.path.exists(state_path):
    text = open(state_path).read()
sys.stdout.write(text)
sys.exit(0)
"#;

const FAKE_IPTABLES: &str = r#"#!/usr/bin/python3
import os, sys
base = "@BASE@"
state_path = os.path.join(base, "iptables.state")
control_path = os.path.join(base, "iptables.control")
log_path = os.path.join(base, "iptables.log")
with open(log_path, "a") as f:
    f.write("\t".join(sys.argv[1:]) + "\n")
fail = os.path.exists(control_path) and "fail_list" in open(control_path).read()
if fail:
    print("Error: simulated iptables failure", file=sys.stderr)
    sys.exit(1)
if sys.argv[1:] != ["-S", "INPUT"]:
    print("ERROR: fake iptables only lists INPUT", file=sys.stderr)
    sys.exit(1)
text = ""
if os.path.exists(state_path):
    text = open(state_path).read()
sys.stdout.write(text)
sys.exit(0)
"#;
