#!/usr/bin/python3
"""Real ufw / real firewalld assertions for the oc-firewall container test."""
import os
import subprocess
import sys
import time

HELPER = "/usr/lib/open-console/oc-firewall"
NET = "192.168.50.0/24"
EXPECTED_PORTS = [
    (28984, "tcp"),
    (28989, "tcp"),
    (29010, "tcp"),
    (28998, "udp"),
    (28999, "udp"),
    (29000, "udp"),
    (29002, "udp"),
]
TAG1 = "open-console console 1"
TAG10 = "open-console console 10"
TAG11 = "open-console console 11"
TAG_EXTRA = "open-console console 1 extra"


def run(argv, env=None, check=True):
    proc = subprocess.run(argv, text=True, capture_output=True, env=env)
    if check and proc.returncode != 0:
        raise AssertionError(
            f"command failed ({proc.returncode}): {argv}\nstdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc


def helper(args):
    env = os.environ.copy()
    env["OCF_TEST_SUBNETS"] = NET
    proc = run([HELPER] + args, env=env, check=False)
    if proc.returncode != 0:
        raise AssertionError(
            f"helper {args} failed ({proc.returncode})\nstdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc.stdout


def expect_helper(args, expected_stdout):
    got = helper(args)
    if got != expected_stdout:
        raise AssertionError(f"helper {args}: expected {expected_stdout!r}, got {got!r}")


def expect_status(expected_state):
    expect_helper(
        ["status", "1"],
        f"console\t1\nbackend\t{expected_state[0]}\nstate\t{expected_state[1]}\n",
    )


def parse_ufw_rules():
    out = run(["ufw", "status", "numbered"]).stdout
    rules = []
    for line in out.splitlines():
        line = line.strip()
        if not line.startswith("["):
            continue
        close = line.find("]")
        rest = line[close + 1 :].strip()
        if " # " in rest:
            body, comment = rest.split(" # ", 1)
            comment = comment.strip()
        else:
            body, comment = rest, ""
        tokens = body.split()
        if len(tokens) < 3:
            continue
        target = tokens[0]
        action = " ".join(tokens[1:3]) if len(tokens) >= 3 else tokens[1]
        # Format: <port>/<proto> ALLOW IN <source>; tokens[1:3] = ALLOW IN
        if "ALLOW" not in tokens:
            continue
        allow_idx = tokens.index("ALLOW")
        if len(tokens) < allow_idx + 3 or tokens[allow_idx + 1] != "IN":
            continue
        port_proto = target.split("/", 1)
        if len(port_proto) != 2:
            continue
        rules.append(
            {
                "port": int(port_proto[0]),
                "proto": port_proto[1],
                "source": tokens[allow_idx + 2],
                "comment": comment,
            }
        )
    return rules


def ufw_by_tag(rules, tag):
    return sorted(
        (r["port"], r["proto"], r["source"])
        for r in rules
        if r["comment"] == tag
    )


def check_ufw():
    run(["ufw", "--force", "reset"], check=False)
    run(["ufw", "default", "deny", "incoming"])
    run(["ufw", "--force", "enable"])

    def allow(port, proto, comment):
        run(
            [
                "ufw",
                "allow",
                "from",
                NET,
                "to",
                "any",
                "port",
                str(port),
                "proto",
                proto,
                "comment",
                comment,
            ]
        )

    allow(30000, "tcp", "user rule")
    allow(29889, "tcp", TAG10)
    allow(29989, "tcp", TAG11)
    allow(29020, "tcp", TAG_EXTRA)
    allow(28989, "tcp", TAG1)  # manual docs/FIRST-RUN form, must not duplicate

    before = parse_ufw_rules()
    assert ufw_by_tag(before, TAG1) == [(28989, "tcp", NET)], before
    assert ufw_by_tag(before, TAG10) == [(29889, "tcp", NET)], before
    assert ufw_by_tag(before, TAG11) == [(29989, "tcp", NET)], before
    assert ufw_by_tag(before, TAG_EXTRA) == [(29020, "tcp", NET)], before
    assert ufw_by_tag(before, "user rule") == [(30000, "tcp", NET)], before
    assert all(r["port"] != 28990 for r in before), before
    expect_status(("ufw", "partial"))

    expect_helper(
        ["open", "1"], "console 1: open (ufw, added 6, removed 0)\n"
    )
    after_open = parse_ufw_rules()
    expected1 = sorted((p, proto, NET) for p, proto in EXPECTED_PORTS)
    assert ufw_by_tag(after_open, TAG1) == expected1, after_open
    assert len(ufw_by_tag(after_open, TAG1)) == 7, after_open
    assert ufw_by_tag(after_open, TAG10) == [(29889, "tcp", NET)], after_open
    assert ufw_by_tag(after_open, TAG11) == [(29989, "tcp", NET)], after_open
    assert ufw_by_tag(after_open, TAG_EXTRA) == [(29020, "tcp", NET)], after_open
    assert ufw_by_tag(after_open, "user rule") == [(30000, "tcp", NET)], after_open
    assert all(r["port"] != 28990 for r in after_open), after_open
    expect_status(("ufw", "open"))

    expect_helper(["open", "1"], "console 1: open (ufw, unchanged)\n")
    after_open2 = parse_ufw_rules()
    assert len(after_open2) == len(after_open), after_open2
    assert ufw_by_tag(after_open2, TAG1) == expected1, after_open2
    expect_status(("ufw", "open"))

    expect_helper(
        ["close", "1"], "console 1: closed (ufw, removed 7)\n"
    )
    after_close = parse_ufw_rules()
    assert ufw_by_tag(after_close, TAG1) == [], after_close
    assert ufw_by_tag(after_close, TAG10) == [(29889, "tcp", NET)], after_close
    assert ufw_by_tag(after_close, TAG11) == [(29989, "tcp", NET)], after_close
    assert ufw_by_tag(after_close, TAG_EXTRA) == [(29020, "tcp", NET)], after_close
    assert ufw_by_tag(after_close, "user rule") == [(30000, "tcp", NET)], after_close
    assert all(r["port"] != 28990 for r in after_close), after_close
    expect_status(("ufw", "closed"))
    print("PASS ufw: real rules before/open/open-again/close verified")


def rich(port, proto, net=NET, action="accept"):
    return (
        f'rule family="ipv4" source address="{net}" '
        f'port port="{port}" protocol="{proto}" {action}'
    )


def fw_rules(permanent):
    args = ["firewall-cmd"]
    if permanent:
        args.append("--permanent")
    args += ["--zone=public", "--list-rich-rules"]
    out = run(args).stdout
    rules = [line.strip() for line in out.splitlines() if line.strip()]
    return sorted(rules)


def fw_add(rule, permanent=True):
    args = ["firewall-cmd"]
    if permanent:
        args.append("--permanent")
    args += ["--zone=public", f"--add-rich-rule={rule}"]
    run(args)


def check_firewalld():
    os.makedirs("/run/dbus", exist_ok=True)
    os.makedirs("/run/firewalld", exist_ok=True)
    run(["dbus-daemon", "--system", "--fork", "--nopidfile"])
    log = open("/tmp/firewalld.log", "w")
    firewalld = subprocess.Popen(
        ["firewalld", "--nofork", "--nopid", "--log-target=console"],
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    try:
        deadline = time.time() + 15
        while True:
            proc = run(["firewall-cmd", "--state"], check=False)
            if proc.returncode == 0 and proc.stdout.strip() == "running":
                break
            if time.time() > deadline:
                log.flush()
                raise AssertionError(
                    "firewalld did not start: " + open("/tmp/firewalld.log").read()
                )
            time.sleep(0.2)

        assert run(["firewall-cmd", "--get-default-zone"]).stdout.strip() == "public"

        console1_manual = rich(28989, "tcp")
        user_rule = rich(30000, "tcp")
        user_reject = rich(28984, "tcp", action="reject")
        neighbor10 = rich(29889, "tcp")
        neighbor11 = rich(29989, "tcp")
        seeds = [console1_manual, user_rule, user_reject, neighbor10, neighbor11]
        for permanent in (False, True):
            for rule in seeds:
                fw_add(rule, permanent=permanent)

        expected_console1 = sorted(rich(p, proto) for p, proto in EXPECTED_PORTS)
        expected_kept = sorted([user_rule, user_reject, neighbor10, neighbor11])

        for permanent in (False, True):
            before = fw_rules(permanent)
            assert sorted(seeds) == before, (permanent, before)
        assert "28990" not in "\n".join(fw_rules(False) + fw_rules(True))
        expect_status(("firewalld", "partial"))

        expect_helper(
            ["open", "1"], "console 1: open (firewalld, added 6, removed 0)\n"
        )
        for permanent in (False, True):
            after = fw_rules(permanent)
            expected = sorted(expected_console1 + expected_kept)
            assert after == expected, (permanent, after)
            assert after.count(console1_manual) == 1, (permanent, after)
            assert "28990" not in "\n".join(after)
        expect_status(("firewalld", "open"))

        expect_helper(["open", "1"], "console 1: open (firewalld, unchanged)\n")
        for permanent in (False, True):
            after2 = fw_rules(permanent)
            assert after2 == sorted(expected_console1 + expected_kept), (permanent, after2)
        expect_status(("firewalld", "open"))

        expect_helper(
            ["close", "1"], "console 1: closed (firewalld, removed 7)\n"
        )
        for permanent in (False, True):
            after_close = fw_rules(permanent)
            assert after_close == expected_kept, (permanent, after_close)
            assert "28990" not in "\n".join(after_close)
        expect_status(("firewalld", "closed"))
        print("PASS firewalld: real runtime+permanent rules before/open/open-again/close verified")
    finally:
        firewalld.terminate()
        try:
            firewalld.wait(timeout=5)
        except subprocess.TimeoutExpired:
            firewalld.kill()
            firewalld.wait()
        log.close()


if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1] not in ("ufw", "firewalld"):
        print("usage: check.py ufw|firewalld", file=sys.stderr)
        sys.exit(2)
    if sys.argv[1] == "ufw":
        check_ufw()
    else:
        check_firewalld()
