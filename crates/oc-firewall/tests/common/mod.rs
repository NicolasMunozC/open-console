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
        let _ = fs::remove_file(self.path(&format!("{tool}.live")));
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
import os, sys, time
base = "@BASE@"
state_path = os.path.join(base, "ufw.state")
live_path = os.path.join(base, "ufw.live")
control_path = os.path.join(base, "ufw.control")
log_path = os.path.join(base, "ufw.log")

def log():
    with open(log_path, "a") as f:
        f.write("\t".join(sys.argv[1:]) + "\n")

def control():
    data = {"fail_status": False, "fail_add": [], "fail_delete": set(), "fail_save": False, "fail_live": False, "slow_add": set(), "save_then_fail_add": set(), "save_then_slow_add": set(), "abbrev_raw": False}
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
            elif parts[0] == "fail_save":
                data["fail_save"] = True
            elif parts[0] == "fail_live":
                data["fail_live"] = True
            elif parts[0] == "slow_add" and len(parts) > 1:
                data["slow_add"].add(parts[1])
            elif parts[0] == "save_then_fail_add" and len(parts) > 1:
                data["save_then_fail_add"].add(parts[1])
            elif parts[0] == "save_then_slow_add" and len(parts) > 1:
                data["save_then_slow_add"].add(parts[1])
            elif parts[0] == "abbrev_raw":
                data["abbrev_raw"] = True
    return data

def parse_rules(text):
    active = False
    rules = []
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if i == 0:
            active = line.strip() == "active"
        elif line.strip():
            parts = line.split("\t")
            while len(parts) < 4: parts.append("")
            action = parts[4] if len(parts) > 4 and parts[4] else "allow"
            iface = parts[5] if len(parts) > 5 else ""
            show = parts[6] if len(parts) > 6 else ""
            sport = parts[7] if len(parts) > 7 else ""
            rules.append({"port": parts[0], "proto": parts[1], "source": parts[2], "tag": parts[3], "action": action, "iface": iface, "show": show, "sport": sport})
    return active, rules

def write_rules(path, active, rules):
    with open(path, "w") as f:
        f.write("active\n" if active else "inactive\n")
        for r in rules:
            base_fields = [r["port"], r["proto"], r["source"], r["tag"]]
            show = r.get("show", "")
            sport = r.get("sport", "")
            if sport:
                f.write("\t".join(base_fields + [r["action"], r["iface"], show, sport]) + "\n")
            elif show:
                f.write("\t".join(base_fields + [r["action"], r["iface"], show]) + "\n")
            elif r["action"] == "allow" and not r["iface"]:
                f.write("\t".join(base_fields) + "\n")
            else:
                f.write("\t".join(base_fields + [r["action"], r["iface"]]) + "\n")

def read_state():
    if not os.path.exists(state_path):
        return False, []
    return parse_rules(open(state_path).read())

def read_live(stored_active, stored_rules):
    if not os.path.exists(live_path):
        return stored_active, [dict(r) for r in stored_rules]
    return parse_rules(open(live_path).read())

def tuple_matches(r, src, port, proto, iface="", sport=""):
    return r["source"] == src and r["port"] == port and r["proto"] == proto and r["iface"] == iface and r.get("sport", "") == sport

def apply_allow(rules, src, port, proto, tag, iface=""):
    for r in rules:
        if tuple_matches(r, src, port, proto, iface):
            r["action"] = "allow"
            r["tag"] = tag
            return "updated"
    rules.append({"port": port, "proto": proto, "source": src, "tag": tag, "action": "allow", "iface": iface, "show": "", "sport": ""})
    return "added"

def apply_remove(rules, src, port, proto, tag, iface="", require_tag=True):
    for i, r in enumerate(rules):
        if tuple_matches(r, src, port, proto, iface, "") and r["action"] == "allow" and (not require_tag or r["tag"] == tag):
            del rules[i]
            return True
    return False

def display_source(source):
    if source in ("any", "Anywhere", "0.0.0.0/0"):
        return "Anywhere"
    return source

log()
args = sys.argv[1:]
active, rules = read_state()
orig_rules = [dict(r) for r in rules]
live_active, live_rules = read_live(active, orig_rules)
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
    action_names = {"allow": "ALLOW", "deny": "DENY", "reject": "REJECT", "limit": "LIMIT"}
    for i, r in enumerate(rules, 1):
        if r["port"]:
            target = r["port"] + (("/" + r["proto"]) if r["proto"] else "")
        elif r["proto"]:
            target = r["proto"]
        else:
            target = "Anywhere"
        if r["iface"]:
            target += " on " + r["iface"]
        action = action_names.get(r["action"], r["action"].upper()) + " IN"
        tag = (" # " + r["tag"]) if r["tag"] else ""
        print("[%2d] %-28s %-12s%-26s%s" % (i, target, action, display_source(r["source"]), tag))
    sys.exit(0)
if args == ["show", "added"]:
    print("Added user rules (see 'ufw status' for running firewall):")
    if not rules:
        print("(None)")
    for r in rules:
        show = r.get("show", "")
        if show:
            print(show)
            continue
        parts = ["ufw", r["action"]]
        if r["iface"]:
            parts += ["in", "on", r["iface"]]
        source = r["source"]
        if source in ("any", "Anywhere", "0.0.0.0/0"):
            parts += ["from", "any"]
        elif source:
            parts += ["from", source]
        if r["port"]:
            parts += ["to", "any", "port", r["port"]]
        if r["proto"]:
            parts += ["proto", r["proto"]]
        if r["tag"]:
            parts += ["comment", "'" + r["tag"] + "'"]
        print(" ".join(parts))
    sys.exit(0)
if args == ["show", "raw"]:
    print("IPV4 (raw):")
    print()
    print("Chain INPUT (policy DROP 0 packets, 0 bytes)")
    print()
    print("Chain ufw-user-input (%d references)" % len(live_rules))
    print("    pkts      bytes target     prot opt in     out     source               destination")
    targets = {"allow": "ACCEPT", "deny": "DROP", "reject": "REJECT", "limit": "ufw-user-limit"}
    for r in live_rules:
        target = targets.get(r["action"], "ACCEPT")
        source = "0.0.0.0/0" if r["source"] in ("any", "Anywhere") else r["source"]
        in_iface = r["iface"] if r["iface"] else "*"
        extra = ""
        if r["proto"] in ("tcp", "udp") and r["port"]:
            extra = r["proto"] + " dpt:" + r["port"]
        counters = "      12K        3M" if ctl["abbrev_raw"] else "       0        0"
        print("%s %-10s %-4s --  %-6s *       %-20s 0.0.0.0/0            %s" % (counters, target, r["proto"], in_iface, source, extra))
    print()
    sys.exit(0)
if len(args) >= 2 and args[0] == "allow":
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
    if port in ctl["slow_add"]:
        time.sleep(5)
    if any(p == port and (s is None or s == src) for p, s in ctl["fail_add"]):
        print("ERROR: simulated add failure " + port, file=sys.stderr)
        sys.exit(1)
    def persist_allow():
        stored_rules = [dict(r) for r in orig_rules] if ctl["fail_save"] else rules
        result_stored = apply_allow(stored_rules, src, port, proto, tag)
        if not ctl["fail_save"]:
            write_rules(state_path, active, stored_rules)
        if not ctl["fail_live"]:
            live_copy = [dict(r) for r in live_rules]
            apply_allow(live_copy, src, port, proto, tag)
            write_rules(live_path, live_active, live_copy)
        else:
            write_rules(live_path, live_active, live_rules)
        return result_stored
    if port in ctl["save_then_slow_add"]:
        persist_allow()
        time.sleep(5)
        print("Rule added")
        sys.exit(0)
    if port in ctl["save_then_fail_add"]:
        persist_allow()
        print("ERROR: simulated add failure " + port, file=sys.stderr)
        sys.exit(1)
    result_stored = persist_allow()
    print("Rule " + ("updated" if result_stored == "updated" else "added"))
    sys.exit(0)
if len(args) >= 3 and args[0] == "--force" and args[1] == "delete":
    if args[2].isdigit():
        n = int(args[2])
        if n < 1 or n > len(rules):
            print("ERROR: Could not find rule '%d'" % n, file=sys.stderr)
            sys.exit(1)
        port = rules[n-1]["port"]
        if port in ctl["fail_delete"]:
            print("ERROR: simulated delete failure " + port, file=sys.stderr)
            sys.exit(1)
        del rules[n-1]
        if not ctl["fail_save"]:
            write_rules(state_path, active, rules)
        if not ctl["fail_live"]:
            write_rules(live_path, live_active, live_rules)
        print("Rule deleted")
        sys.exit(0)
    # delete by specification: delete allow from SRC to any port PORT proto PROTO comment TAG
    rest = args[2:]
    try:
        ok = (rest[0] == "allow" and rest[1] == "from" and rest[3] == "to" and rest[4] == "any"
              and rest[5] == "port" and rest[7] == "proto" and rest[9] == "comment")
        src = rest[2]
        port = rest[6]
        proto = rest[8]
        tag = rest[10]
    except IndexError:
        ok = False
    if not ok:
        print("ERROR: bad delete argv " + repr(args), file=sys.stderr)
        sys.exit(1)
    found = any(tuple_matches(r, src, port, proto, "") and r["action"] == "allow" and r["tag"] == tag for r in rules)
    if not found:
        print("Could not delete non-existent rule")
        sys.exit(0)
    if port in ctl["fail_delete"]:
        print("ERROR: simulated delete failure " + port, file=sys.stderr)
        sys.exit(1)
    if not ctl["fail_save"]:
        apply_remove(rules, src, port, proto, tag)
        write_rules(state_path, active, rules)
    if not ctl["fail_live"]:
        apply_remove(live_rules, src, port, proto, tag)
        write_rules(live_path, live_active, live_rules)
    else:
        write_rules(live_path, live_active, live_rules)
    print("Rule deleted")
    sys.exit(0)
print("ERROR: unsupported fake ufw argv " + repr(args), file=sys.stderr)
sys.exit(1)
"#;

const FAKE_FIREWALLD: &str = r#"#!/usr/bin/python3
import os, sys, shlex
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
    rich = []
    direct = []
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
                if len(parts) >= 4:
                    rich.append({"zone": parts[1], "perm": parts[2], "rule": parts[3]})
            elif line.startswith("direct\t"):
                parts = line.split("\t")
                if len(parts) >= 3:
                    direct.append({"perm": parts[1], "tokens": parts[2:]})
    return active, default, zones, rich, direct

def write_state(active, default, zones, rich, direct):
    with open(state_path, "w") as f:
        f.write("active\n" if active else "inactive\n")
        f.write("default\t" + default + "\n")
        f.write("zones\t" + "\t".join(zones) + "\n")
        for r in rich:
            f.write("rule\t" + r["zone"] + "\t" + r["perm"] + "\t" + r["rule"] + "\n")
        for r in direct:
            f.write("direct\t" + r["perm"] + "\t" + "\t".join(r["tokens"]) + "\n")

def rule_port(tokens):
    for i, tok in enumerate(tokens):
        if tok in ("--dport", "--destination-port") and i + 1 < len(tokens):
            return tokens[i + 1]
    return ""

log()
args = sys.argv[1:]
active, default, zones, rich, direct = read_state()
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
mode = "permanent" if perm else "runtime"
is_direct = "--direct" in args
if is_direct:
    if "--get-all-rules" in args:
        for r in direct:
            if r["perm"] == mode:
                print(" ".join(shlex.quote(t) for t in r["tokens"]))
        sys.exit(0)
    if "--add-rule" in args:
        idx = args.index("--add-rule")
        tokens = args[idx + 1:]
        port = rule_port(tokens)
        if any(p == port and m in ("both", mode) for p, m in ctl["fail_add"]):
            print("Error: simulated add failure", file=sys.stderr)
            sys.exit(1)
        if any(r["perm"] == mode and r["tokens"] == tokens for r in direct):
            print("Warning: ALREADY_ENABLED", file=sys.stderr)
            sys.exit(0)
        direct.append({"perm": mode, "tokens": tokens})
        write_state(active, default, zones, rich, direct)
        print("success")
        sys.exit(0)
    if "--remove-rule" in args:
        idx = args.index("--remove-rule")
        tokens = args[idx + 1:]
        port = rule_port(tokens)
        if any(p == port and m in ("both", mode) for p, m in ctl["fail_remove"]):
            print("Error: simulated remove failure", file=sys.stderr)
            sys.exit(1)
        for i, r in enumerate(direct):
            if r["perm"] == mode and r["tokens"] == tokens:
                del direct[i]
                write_state(active, default, zones, rich, direct)
                print("success")
                sys.exit(0)
        print("Warning: NOT_ENABLED", file=sys.stderr)
        sys.exit(0)
zone = default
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
if action == "zone-of-interface":
    if rule_arg in ctl["zone_of_interface"]:
        print(ctl["zone_of_interface"][rule_arg])
        sys.exit(0)
    print("no zone", file=sys.stderr)
    sys.exit(1)
if action == "list":
    for r in rich:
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
    if any(r["zone"] == zone and r["perm"] == mode and r["rule"] == rule_arg for r in rich):
        print("Warning: ALREADY_ENABLED", file=sys.stderr)
        sys.exit(0)
    rich.append({"zone": zone, "perm": mode, "rule": rule_arg})
    write_state(active, default, zones, rich, direct)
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
    for i, r in enumerate(rich):
        if r["zone"] == zone and r["perm"] == mode and r["rule"] == rule_arg:
            del rich[i]
            write_state(active, default, zones, rich, direct)
            print("success")
            sys.exit(0)
    print("Warning: NOT_ENABLED", file=sys.stderr)
    sys.exit(0)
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
