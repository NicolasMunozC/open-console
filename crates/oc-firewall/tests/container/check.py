#!/usr/bin/python3
"""Real ufw / real firewalld / real nftables assertions for oc-firewall."""
import os
import resource
import subprocess
import sys
import time

HELPER = "/usr/lib/open-console/oc-firewall"
NET = "192.168.50.0/24"
OLD_NET = "192.168.60.0/24"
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


def run(argv, env=None, check=True, preexec_fn=None):
    proc = subprocess.run(
        argv, text=True, capture_output=True, env=env, preexec_fn=preexec_fn
    )
    if check and proc.returncode != 0:
        raise AssertionError(
            f"command failed ({proc.returncode}): {argv}\nstdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc


def helper_env(overrides=None):
    env = os.environ.copy()
    env["OCF_TEST_SUBNETS"] = NET
    if overrides:
        env.update(overrides)
    return env


def helper_run(args, env_overrides=None, preexec_fn=None):
    return run(
        [HELPER] + args,
        env=helper_env(env_overrides),
        check=False,
        preexec_fn=preexec_fn,
    )


def helper(args, env_overrides=None, preexec_fn=None):
    proc = helper_run(args, env_overrides, preexec_fn)
    if proc.returncode != 0:
        raise AssertionError(
            f"helper {args} failed ({proc.returncode})\nstdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc.stdout


def expect_helper(args, expected_stdout, env_overrides=None, preexec_fn=None):
    got = helper(args, env_overrides, preexec_fn)
    if got != expected_stdout:
        raise AssertionError(f"helper {args}: expected {expected_stdout!r}, got {got!r}")


def expect_status(expected_state, env_overrides=None):
    expect_helper(
        ["status", "1"],
        f"console\t1\nbackend\t{expected_state[0]}\nstate\t{expected_state[1]}\n",
        env_overrides=env_overrides,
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
        if not tokens:
            continue
        target = tokens[0]
        action_idx = None
        action = None
        for i, tok in enumerate(tokens):
            if tok in ("ALLOW", "DENY", "REJECT", "LIMIT"):
                action_idx = i
                action = tok
                break
        if action_idx is None or run_valid_action(tokens, action_idx) is False:
            continue
        iface = None
        for i in range(1, action_idx):
            if tokens[i] == "on" and i + 1 < len(tokens):
                iface = tokens[i + 1]
        port_proto = target.split("/", 1)
        port = None
        proto = None
        if len(port_proto) == 2 and port_proto[0].isdigit():
            port = int(port_proto[0])
            proto = port_proto[1]
        source = tokens[action_idx + 2] if len(tokens) > action_idx + 2 else ""
        rules.append(
            {
                "port": port,
                "proto": proto,
                "source": source,
                "comment": comment,
                "action": action,
                "iface": iface,
            }
        )
    return rules


def run_valid_action(tokens, action_idx):
    if action_idx + 1 >= len(tokens):
        return False
    return tokens[action_idx + 1] == "IN"


def ufw_by_tag(rules, tag):
    return sorted(
        (r["port"], r["proto"], r["source"])
        for r in rules
        if r["comment"] == tag and r["action"] == "ALLOW"
    )


def ufw_allow(port, proto, comment=None, source=NET, action="allow", extra=None):
    args = ["ufw", action, "from", source, "to", "any", "port", str(port), "proto", proto]
    if comment is not None:
        args += ["comment", comment]
    if extra:
        args = extra + args
    run(args)


def ufw_reset():
    run(["ufw", "--force", "reset"], check=False)
    run(["ufw", "default", "deny", "incoming"])
    run(["ufw", "--force", "enable"])


def write_wrapper(path, body):
    with open(path, "w") as f:
        f.write(body)
    os.chmod(path, 0o755)


def check_ufw():
    # Compatibility: docs/FIRST-RUN.md section d's seven manual rules.
    ufw_reset()
    for port, proto in EXPECTED_PORTS:
        ufw_allow(port, proto, TAG1)
    expect_status(("ufw", "open"))
    expect_helper(["open", "1"], "console 1: open (ufw, unchanged)\n")
    before = parse_ufw_rules()
    assert ufw_by_tag(before, TAG1) == sorted((p, pr, NET) for p, pr in EXPECTED_PORTS)
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    assert ufw_by_tag(parse_ufw_rules(), TAG1) == []

    # Existing cases: console 1 manual rule, neighbours 1/10/11 and 1 extra.
    ufw_reset()
    ufw_allow(30000, "tcp", "user rule")
    ufw_allow(29889, "tcp", TAG10)
    ufw_allow(29989, "tcp", TAG11)
    ufw_allow(29020, "tcp", TAG_EXTRA)
    ufw_allow(28989, "tcp", TAG1)
    before = parse_ufw_rules()
    assert ufw_by_tag(before, TAG1) == [(28989, "tcp", NET)], before
    assert ufw_by_tag(before, TAG10) == [(29889, "tcp", NET)], before
    assert ufw_by_tag(before, TAG11) == [(29989, "tcp", NET)], before
    assert ufw_by_tag(before, TAG_EXTRA) == [(29020, "tcp", NET)], before
    assert ufw_by_tag(before, "user rule") == [(30000, "tcp", NET)], before
    assert all(r["port"] != 28990 for r in before), before
    expect_status(("ufw", "partial"))
    expect_helper(["open", "1"], "console 1: open (ufw, added 6, removed 0)\n")
    after_open = parse_ufw_rules()
    expected1 = sorted((p, proto, NET) for p, proto in EXPECTED_PORTS)
    assert ufw_by_tag(after_open, TAG1) == expected1, after_open
    assert ufw_by_tag(after_open, TAG10) == [(29889, "tcp", NET)], after_open
    assert ufw_by_tag(after_open, TAG11) == [(29989, "tcp", NET)], after_open
    assert ufw_by_tag(after_open, TAG_EXTRA) == [(29020, "tcp", NET)], after_open
    assert ufw_by_tag(after_open, "user rule") == [(30000, "tcp", NET)], after_open
    expect_status(("ufw", "open"))
    expect_helper(["open", "1"], "console 1: open (ufw, unchanged)\n")
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    after_close = parse_ufw_rules()
    assert ufw_by_tag(after_close, TAG1) == [], after_close
    assert ufw_by_tag(after_close, TAG10) == [(29889, "tcp", NET)], after_close
    assert ufw_by_tag(after_close, TAG11) == [(29989, "tcp", NET)], after_close
    assert ufw_by_tag(after_close, TAG_EXTRA) == [(29020, "tcp", NET)], after_close
    assert ufw_by_tag(after_close, "user rule") == [(30000, "tcp", NET)], after_close
    expect_status(("ufw", "closed"))
    print("PASS ufw: manual seven rules and existing cases 1/10/11 verified")

    # B1: a same-tuple user deny is never replaced or deleted.
    ufw_reset()
    ufw_allow(28989, "tcp", "user deny", action="deny")
    proc = helper_run(["open", "1"])
    assert proc.returncode == 5, (proc.returncode, proc.stdout, proc.stderr)
    assert proc.stdout == ""
    assert "conflict with a user rule" in proc.stderr, proc.stderr
    assert "DENY IN" in run(["ufw", "status", "numbered"]).stdout
    assert ufw_by_tag(parse_ufw_rules(), TAG1) == []
    expect_status(("ufw", "blocked"))
    expect_helper(["close", "1"], "console 1: closed (ufw, unchanged)\n")
    assert "DENY IN" in run(["ufw", "status", "numbered"]).stdout
    assert any(
        r["action"] == "DENY" and r["port"] == 28989 for r in parse_ufw_rules()
    )
    print("PASS ufw B1: user deny refused and kept after open/close")

    # B1: equivalent untagged/differently commented allows are kept and close leaves them.
    ufw_reset()
    ufw_allow(28989, "tcp")
    ufw_allow(28984, "tcp", "my allow")
    expect_helper(
        ["open", "1"],
        "console 1: open (ufw, added 5, removed 0, 2 already allowed by a user rule)\n",
    )
    state = parse_ufw_rules()
    assert ufw_by_tag(state, TAG1) == sorted(
        (p, pr, NET)
        for p, pr in EXPECTED_PORTS
        if p not in (28989, 28984)
    ), state
    assert any(r["port"] == 28989 and r["comment"] == "" for r in state), state
    assert any(r["port"] == 28984 and r["comment"] == "my allow" for r in state), state
    expect_status(("ufw", "open"))
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 5)\n")
    state = parse_ufw_rules()
    assert any(r["port"] == 28989 and r["comment"] == "" for r in state), state
    assert any(r["port"] == 28984 and r["comment"] == "my allow" for r in state), state
    assert ufw_by_tag(state, TAG1) == [], state
    print("PASS ufw B1: untagged and differently commented allows preserved")

    # B1: rollback after a mid-open failure keeps user rules (deny and untagged allow).
    ufw_reset()
    ufw_allow(28989, "tcp", "user deny", source=OLD_NET, action="deny")
    ufw_allow(28984, "tcp")
    before = run(["ufw", "status", "numbered"]).stdout
    wrapper = "/tmp/ufw-fail-add"
    write_wrapper(
        wrapper,
        """#!/bin/sh
if [ "$1" = "allow" ]; then
  for a in "$@"; do
    if [ "$a" = "29010" ]; then
      echo "simulated add failure" >&2
      exit 1
    fi
  done
fi
exec /usr/sbin/ufw "$@"
""",
    )
    proc = helper_run(["open", "1"], {"OCF_TEST_UFW": wrapper})
    os.unlink(wrapper)
    assert proc.returncode == 1, (proc.returncode, proc.stdout, proc.stderr)
    assert "rolled back" in proc.stderr, proc.stderr
    after = run(["ufw", "status", "numbered"]).stdout
    assert after == before, (before, after)
    assert "DENY IN" in after and OLD_NET in after, after
    assert ufw_by_tag(parse_ufw_rules(), TAG1) == []
    assert any(
        r["port"] == 28984 and r["comment"] == "" for r in parse_ufw_rules()
    )
    print("PASS ufw B1: user deny and untagged allow kept after rollback")

    # B2: RLIMIT_FSIZE 0 inherited from the caller is reset; mutations persist in
    # stored and live ufw state; close also works under the same limit. The
    # container root (rootless user namespace) cannot raise a *hard* limit, so
    # the caller limit here is the usual `ulimit -f 0` soft limit with the
    # original hard limit; the impossible hard-0 case is checked separately.
    ufw_reset()
    fsize_soft_zero = lambda: resource.setrlimit(
        resource.RLIMIT_FSIZE, (0, resource.RLIM_INFINITY)
    )
    expect_helper(
        ["open", "1"],
        "console 1: open (ufw, added 7, removed 0)\n",
        preexec_fn=fsize_soft_zero,
    )
    state = parse_ufw_rules()
    assert ufw_by_tag(state, TAG1) == sorted(
        (p, pr, NET) for p, pr in EXPECTED_PORTS
    ), state
    raw = run(["ufw", "show", "raw"]).stdout
    for port, _proto in EXPECTED_PORTS:
        assert f"dpt:{port}" in raw, f"port {port} not active in live ufw\n{raw}"
    expect_status(("ufw", "open"))
    expect_helper(
        ["close", "1"],
        "console 1: closed (ufw, removed 7)\n",
        preexec_fn=fsize_soft_zero,
    )
    assert ufw_by_tag(parse_ufw_rules(), TAG1) == []
    raw = run(["ufw", "show", "raw"]).stdout
    for port, _proto in EXPECTED_PORTS:
        assert f"dpt:{port}" not in raw, f"port {port} still active\n{raw}"
    print("PASS ufw B2: inherited RLIMIT_FSIZE 0 reset; stored and live states verified")

    # B2: with a truly unraisable hard limit (set by the caller as ulimit -f 0
    # when the process has no CAP_SYS_RESOURCE), fail before changing anything
    # instead of reporting success with live-only rules.
    ufw_reset()
    proc = helper_run(
        ["open", "1"],
        preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_FSIZE, (0, 0)),
    )
    assert proc.returncode == 1, (proc.returncode, proc.stdout, proc.stderr)
    assert "cannot reset inherited file size limit" in proc.stderr, proc.stderr
    assert proc.stdout == ""
    assert ufw_by_tag(parse_ufw_rules(), TAG1) == []
    assert "dpt:28984" not in run(["ufw", "show", "raw"]).stdout
    print("PASS ufw B2: unraisable hard file-size limit fails safely")

    # B3: a concurrent insertion between listing and deletion cannot redirect
    # the delete to a user rule; deletion is by rule specification.
    ufw_reset()
    for port, proto in EXPECTED_PORTS:
        ufw_allow(port, proto, TAG1)
    wrapper = "/tmp/ufw-concurrent-insert"
    write_wrapper(
        wrapper,
        f"""#!/bin/sh
if [ "$1" = "show" ] && [ "$2" = "added" ]; then
  if [ ! -f /tmp/oc-first ]; then
    touch /tmp/oc-first
  elif [ ! -f /tmp/oc-injected ]; then
    touch /tmp/oc-injected
    /usr/sbin/ufw insert 1 deny from {NET} to any port 30000 proto tcp comment "concurrent user rule" >/dev/null
  fi
fi
exec /usr/sbin/ufw "$@"
""",
    )
    for path in ("/tmp/oc-first", "/tmp/oc-injected"):
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
    expect_helper(
        ["close", "1"],
        "console 1: closed (ufw, removed 7)\n",
        {"OCF_TEST_UFW": wrapper},
    )
    os.unlink(wrapper)
    for path in ("/tmp/oc-first", "/tmp/oc-injected"):
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
    state = parse_ufw_rules()
    assert ufw_by_tag(state, TAG1) == [], state
    assert any(
        r["action"] == "DENY" and r["port"] == 30000 and r["comment"] == "concurrent user rule"
        for r in state
    ), state
    print("PASS ufw B3: concurrent rule survives delete-by-specification")

    # B4: close works with no LAN subnet.
    ufw_reset()
    for port, proto in EXPECTED_PORTS:
        ufw_allow(port, proto, TAG1)
    expect_helper(
        ["close", "1"],
        "console 1: closed (ufw, removed 7)\n",
        {"OCF_TEST_SUBNETS": ""},
    )
    assert ufw_by_tag(parse_ufw_rules(), TAG1) == []
    proc = helper_run(["open", "1"], {"OCF_TEST_SUBNETS": ""})
    assert proc.returncode == 1 and "no private LAN" in proc.stderr, (proc.returncode, proc.stderr)
    print("PASS ufw B4: close works without a LAN")

    # B5: an earlier deny blocks the port; a tagged loopback-only rule is not ours.
    ufw_reset()
    for port, proto in EXPECTED_PORTS:
        ufw_allow(port, proto, TAG1)
    run(["ufw", "insert", "1", "deny", "from", "any", "to", "any", "port", "28984", "proto", "tcp"])
    expect_status(("ufw", "blocked"))
    proc = helper_run(["open", "1"])
    assert proc.returncode == 5, (proc.returncode, proc.stdout, proc.stderr)
    assert "conflict with a user rule" in proc.stderr, proc.stderr
    assert "DENY IN" in run(["ufw", "status", "numbered"]).stdout

    ufw_reset()
    run(
        [
            "ufw",
            "allow",
            "in",
            "on",
            "lo",
            "from",
            NET,
            "to",
            "any",
            "port",
            "28989",
            "proto",
            "tcp",
            "comment",
            TAG1,
        ]
    )
    expect_status(("ufw", "closed"))
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    assert any(
        r["comment"] == TAG1 and r["iface"] == "lo" for r in parse_ufw_rules()
    )
    expect_status(("ufw", "open"))
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    assert any(
        r["comment"] == TAG1 and r["iface"] == "lo" for r in parse_ufw_rules()
    )
    print("PASS ufw B5: earlier deny blocks; loopback-only tagged rule is left alone")

    # B7: tagged Anywhere and LIMIT lines never make commands fail to parse.
    ufw_reset()
    ufw_allow(28989, "tcp", TAG1, source="any")
    ufw_allow(29020, "tcp", TAG1, action="limit")
    expect_status(("ufw", "closed"))
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    expect_status(("ufw", "open"))
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    state = parse_ufw_rules()
    assert any(
        r["port"] == 28989 and r["comment"] == TAG1 and r["source"] == "Anywhere"
        for r in state
    ), state
    assert any(
        r["port"] == 29020 and r["comment"] == TAG1 and r["action"] == "LIMIT"
        for r in state
    ), state
    ufw_allow(28984, "tcp", TAG1, action="limit")
    expect_status(("ufw", "blocked"))
    proc = helper_run(["open", "1"])
    assert proc.returncode == 5, (proc.returncode, proc.stdout, proc.stderr)
    assert "conflict with a user rule" in proc.stderr, proc.stderr
    expect_helper(["close", "1"], "console 1: closed (ufw, unchanged)\n")
    assert any(
        r["port"] == 28984 and r["comment"] == TAG1 and r["action"] == "LIMIT"
        for r in parse_ufw_rules()
    )
    print("PASS ufw B7: tagged Anywhere/LIMIT lines tolerated")

    # F3: a foreign tagged shape never changes the state when the seven ports
    # are allowed, and is never deleted by close.
    ufw_reset()
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    run(["ufw", "allow", "30000/tcp", "comment", TAG1])
    expect_status(("ufw", "open"))
    expect_helper(["open", "1"], "console 1: open (ufw, unchanged)\n")
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    state = parse_ufw_rules()
    assert any(
        r["port"] == 30000 and r["comment"] == TAG1 for r in state
    ), state
    published = {p for p, _ in EXPECTED_PORTS}
    assert not any(
        r["comment"] == TAG1 and r["port"] in published for r in state
    ), state
    print("PASS ufw F3: foreign tagged shape does not cause partial and is never deleted")

    # Lead 1: deny/reject/limit forms without protocol, ranges, lists,
    # application profiles, destinations and interfaces are evaluated and
    # reported as conflicts before changing anything.
    lead1_cases = [
        ("bare-port", lambda: run(["ufw", "deny", "28989"])),
        (
            "range",
            lambda: run(
                ["ufw", "deny", "from", NET, "to", "any", "port", "28980:29010", "proto", "tcp"]
            ),
        ),
        (
            "list",
            lambda: run(
                ["ufw", "deny", "from", NET, "to", "any", "port", "28984,28989", "proto", "tcp"]
            ),
        ),
        (
            "destination",
            lambda: run(
                ["ufw", "deny", "from", NET, "to", "192.168.50.5", "port", "28989", "proto", "tcp"]
            ),
        ),
        (
            "interface",
            lambda: run(
                ["ufw", "deny", "in", "on", "lo", "from", NET, "to", "any", "port", "28989", "proto", "tcp"]
            ),
        ),
    ]
    for label, seed in lead1_cases:
        ufw_reset()
        seed()
        before = run(["ufw", "status", "numbered"]).stdout
        expect_status(("ufw", "blocked"))
        proc = helper_run(["open", "1"])
        assert proc.returncode == 5, (label, proc.returncode, proc.stdout, proc.stderr)
        assert proc.stdout == "", (label, proc.stdout)
        assert "conflict with a user rule" in proc.stderr, (label, proc.stderr)
        assert run(["ufw", "status", "numbered"]).stdout == before, label
    app_profile = "/etc/ufw/applications.d/oc-console-test"
    with open(app_profile, "w") as f:
        f.write(
            "[oc-console-test]\ntitle=Open Console test\n"
            "description=Open Console test port\nports=28984/tcp\n"
        )
    try:
        ufw_reset()
        run(["ufw", "deny", "oc-console-test"])
        before = run(["ufw", "status", "numbered"]).stdout
        expect_status(("ufw", "blocked"))
        proc = helper_run(["open", "1"])
        assert proc.returncode == 5, (proc.returncode, proc.stdout, proc.stderr)
        assert "conflict with a user rule" in proc.stderr, proc.stderr
        assert run(["ufw", "status", "numbered"]).stdout == before
    finally:
        os.unlink(app_profile)
    print("PASS ufw lead 1: bare port, range, list, app profile, destination and interface deny forms conflict")

    # Grammar: a source port/app restricts an allow and never satisfies a
    # destination port; a deny matches by its destination ports (any when
    # absent), including source/destination port together and app sides.
    ufw_reset()
    source_port_allow = f"ufw allow from {NET} port 49284 to any port 28989 proto tcp"
    run(["ufw", "allow", "from", NET, "port", "49284", "to", "any", "port", "28989", "proto", "tcp"])
    assert source_port_allow in run(["ufw", "show", "added"]).stdout
    expect_status(("ufw", "closed"))
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    added = run(["ufw", "show", "added"]).stdout
    assert source_port_allow in added, added
    assert added.count(TAG1) == 7, added
    expect_status(("ufw", "open"))
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    added = run(["ufw", "show", "added"]).stdout
    assert source_port_allow in added and TAG1 not in added, added
    expect_status(("ufw", "closed"))

    for label, cmd, expected_line in [
        (
            "source port only, destination any",
            ["ufw", "deny", "from", "any", "port", "53"],
            "ufw deny from any port 53",
        ),
        (
            "source and destination port",
            ["ufw", "deny", "from", NET, "port", "53", "to", "any", "port", "28989", "proto", "tcp"],
            f"ufw deny from {NET} port 53 to any port 28989 proto tcp",
        ),
    ]:
        ufw_reset()
        run(cmd)
        before = run(["ufw", "show", "added"]).stdout
        assert expected_line in before, (label, before)
        expect_status(("ufw", "blocked"))
        proc = helper_run(["open", "1"])
        assert proc.returncode == 5, (label, proc.returncode, proc.stdout, proc.stderr)
        assert proc.stdout == "", (label, proc.stdout)
        assert "conflict with a user rule" in proc.stderr, (label, proc.stderr)
        assert run(["ufw", "show", "added"]).stdout == before, label

    ufw_reset()
    unrelated_deny = f"ufw deny from {NET} port 53 to any port 30000 proto tcp"
    run(["ufw", "deny", "from", NET, "port", "53", "to", "any", "port", "30000", "proto", "tcp"])
    assert unrelated_deny in run(["ufw", "show", "added"]).stdout
    expect_status(("ufw", "closed"))
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    assert unrelated_deny in run(["ufw", "show", "added"]).stdout
    assert TAG1 not in run(["ufw", "show", "added"]).stdout

    app_dest = "/etc/ufw/applications.d/oc-console-test"
    app_src = "/etc/ufw/applications.d/oc-source-test"
    with open(app_dest, "w") as f:
        f.write(
            "[oc-console-test]\ntitle=Open Console test\n"
            "description=Open Console test port\nports=28984/tcp\n"
        )
    with open(app_src, "w") as f:
        f.write(
            "[oc-source-test]\ntitle=Open Console source\n"
            "description=Open Console source port\nports=49284/tcp\n"
        )
    try:
        for label, cmd, expected_line in [
            (
                "allow source app",
                ["ufw", "allow", "from", NET, "app", "oc-source-test"],
                f"ufw allow from {NET} app oc-source-test",
            ),
            (
                "allow destination app",
                ["ufw", "allow", "from", NET, "to", "any", "app", "oc-console-test"],
                f"ufw allow from {NET} to any app oc-console-test",
            ),
        ]:
            ufw_reset()
            run(cmd)
            assert expected_line in run(["ufw", "show", "added"]).stdout, label
            expect_status(("ufw", "closed"))
            expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
            added = run(["ufw", "show", "added"]).stdout
            assert expected_line in added and added.count(TAG1) == 7, (label, added)
            expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
            added = run(["ufw", "show", "added"]).stdout
            assert expected_line in added and TAG1 not in added, (label, added)
            expect_status(("ufw", "closed"))

        for label, cmd, expected_line in [
            (
                "deny source app",
                ["ufw", "deny", "from", NET, "app", "oc-source-test"],
                f"ufw deny from {NET} app oc-source-test",
            ),
            (
                "deny destination app",
                ["ufw", "deny", "from", NET, "to", "any", "app", "oc-console-test"],
                f"ufw deny from {NET} to any app oc-console-test",
            ),
        ]:
            ufw_reset()
            run(cmd)
            before = run(["ufw", "show", "added"]).stdout
            assert expected_line in before, (label, before)
            expect_status(("ufw", "blocked"))
            proc = helper_run(["open", "1"])
            assert proc.returncode == 5, (label, proc.returncode, proc.stdout, proc.stderr)
            assert proc.stdout == "", (label, proc.stdout)
            assert "conflict with a user rule" in proc.stderr, (label, proc.stderr)
            assert run(["ufw", "show", "added"]).stdout == before, label
    finally:
        os.unlink(app_dest)
        os.unlink(app_src)
    print("PASS ufw grammar: source/destination ports and apps are side-sensitive and conservative")

    # Lead 2: a LAN-wide allow satisfies all seven ports; rules for other
    # subnets or ports never cause partial.
    ufw_reset()
    run(["ufw", "allow", "from", NET])
    expect_status(("ufw", "open"))
    expect_helper(
        ["open", "1"],
        "console 1: open (ufw, unchanged, 7 already allowed by a user rule)\n",
    )
    expect_helper(["close", "1"], "console 1: closed (ufw, unchanged)\n")
    expect_status(("ufw", "open"))
    ufw_reset()
    run(["ufw", "allow", "from", "10.0.0.0/24", "to", "any", "port", "28984", "proto", "tcp", "comment", "other"])
    expect_status(("ufw", "closed"))
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    expect_status(("ufw", "open"))
    assert any(
        r["port"] == 28984 and r["source"] == "10.0.0.0/24" for r in parse_ufw_rules()
    )
    print("PASS ufw lead 2: LAN-wide allow satisfies; unrelated rules ignored")

    # Lead 3: real ufw delete matches the exact comment, and a user's identical
    # tuple rule survives open and close untouched.
    ufw_reset()
    ufw_allow(28989, "tcp", "user comment")
    proc = run(
        [
            "ufw",
            "--force",
            "delete",
            "allow",
            "from",
            NET,
            "to",
            "any",
            "port",
            "28989",
            "proto",
            "tcp",
            "comment",
            "wrong comment",
        ],
        check=False,
    )
    assert proc.returncode == 0, (proc.returncode, proc.stdout, proc.stderr)
    assert "Could not delete non-existent rule" in proc.stdout, proc.stdout
    assert any(
        r["port"] == 28989 and r["comment"] == "user comment" for r in parse_ufw_rules()
    )
    ufw_reset()
    ufw_allow(28989, "tcp", "user identical")
    expect_helper(
        ["open", "1"],
        "console 1: open (ufw, added 6, removed 0, 1 already allowed by a user rule)\n",
    )
    state = parse_ufw_rules()
    assert [r["comment"] for r in state if r["port"] == 28989 and r["proto"] == "tcp"] == [
        "user identical"
    ], state
    assert ufw_by_tag(state, TAG1) == sorted(
        (p, pr, NET) for p, pr in EXPECTED_PORTS if not (p == 28989 and pr == "tcp")
    ), state
    expect_status(("ufw", "open"))
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 6)\n")
    state = parse_ufw_rules()
    assert [r["comment"] for r in state if r["port"] == 28989 and r["proto"] == "tcp"] == [
        "user identical"
    ], state
    assert ufw_by_tag(state, TAG1) == [], state
    print("PASS ufw lead 3: delete matches comment; user identical rule survives open/close")

    # Lead 4: close with ufw installed but disabled removes stored tagged rules
    # without enabling ufw; enabling afterwards does not restore them.
    ufw_reset()
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    run(["ufw", "disable"])
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    assert "Status: inactive" in run(["ufw", "status"]).stdout
    assert TAG1 not in run(["ufw", "show", "added"]).stdout
    run(["ufw", "--force", "enable"])
    assert TAG1 not in run(["ufw", "show", "added"]).stdout
    expect_status(("ufw", "closed"))
    print("PASS ufw lead 4: disabled close removes stored rules without enabling")

    # Ordering: a deny before the effective allow conflicts; a deny after an
    # effective allow does not block and is left untouched by close.
    ufw_reset()
    run(["ufw", "deny", "from", "any", "to", "any", "port", "28984", "proto", "tcp"])
    before = run(["ufw", "status", "numbered"]).stdout
    expect_status(("ufw", "blocked"))
    proc = helper_run(["open", "1"])
    assert proc.returncode == 5, (proc.returncode, proc.stdout, proc.stderr)
    assert "conflict with a user rule" in proc.stderr, proc.stderr
    assert run(["ufw", "status", "numbered"]).stdout == before
    ufw_reset()
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    run(["ufw", "deny", "from", "any", "to", "any", "port", "28989", "proto", "tcp"])
    added = run(["ufw", "show", "added"]).stdout.splitlines()
    allow_idx = next(
        i
        for i, line in enumerate(added)
        if "allow from " + NET in line and "to any port 28989 proto tcp" in line
    )
    deny_idx = next(i for i, line in enumerate(added) if line.strip() == "ufw deny 28989/tcp")
    assert allow_idx < deny_idx, added
    expect_status(("ufw", "open"))
    expect_helper(["open", "1"], "console 1: open (ufw, unchanged)\n")
    before_close = run(["ufw", "show", "added"]).stdout
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    after_close = run(["ufw", "show", "added"]).stdout
    assert "ufw deny 28989/tcp" in after_close, after_close
    assert TAG1 not in after_close, after_close
    assert before_close != after_close
    print("PASS ufw ordering: deny before conflicts; deny after effective allow is harmless")

    # F1: source-less IPv6-only leftovers never satisfy an allow; open adds
    # explicit IPv4 rules visible in ufw-user-input, and leaves user rules alone.
    for label, seed in [
        (
            "range v6 twins",
            [
                ["ufw", "allow", "28000:30000/tcp"],
                ["ufw", "allow", "28000:30000/udp"],
                ["ufw", "--force", "delete", "2"],
                ["ufw", "--force", "delete", "1"],
            ],
        ),
        (
            "port v6 twin",
            [
                ["ufw", "allow", "28989/tcp"],
                ["ufw", "--force", "delete", "1"],
            ],
        ),
    ]:
        ufw_reset()
        for cmd in seed:
            run(cmd)
        before = run(["ufw", "show", "added"]).stdout
        assert any(line.startswith("ufw allow ") for line in before.splitlines()), (label, before)
        expect_status(("ufw", "closed"))
        expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
        v4 = run(["iptables", "-S", "ufw-user-input"]).stdout
        for port, proto in EXPECTED_PORTS:
            assert any(
                f"-s {NET}" in line
                and f"-p {proto}" in line
                and f"--dport {port}" in line
                and "-j ACCEPT" in line
                for line in v4.splitlines()
            ), (label, port, proto, v4)
        after_open = run(["ufw", "show", "added"]).stdout
        for line in before.splitlines():
            if line.startswith("ufw "):
                assert line in after_open, (label, line, after_open)
        expect_status(("ufw", "open"))
        expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
        after_close = run(["ufw", "show", "added"]).stdout
        for line in before.splitlines():
            if line.startswith("ufw "):
                assert line in after_close, (label, line, after_close)
        assert TAG1 not in after_close, after_close
        expect_status(("ufw", "closed"))
    print("PASS ufw F1: source-less IPv6 leftovers never satisfy; IPv4 rules added")

    # F2: close clears stored ufw rules despite an unmanaged raw drop firewall.
    ufw_reset()
    expect_helper(["open", "1"], "console 1: open (ufw, added 7, removed 0)\n")
    run(["ufw", "disable"])
    for cmd in [
        ["iptables", "-N", "ts-input"],
        ["iptables", "-A", "ts-input", "-s", "100.64.0.0/10", "-j", "DROP"],
        ["iptables", "-A", "INPUT", "-j", "ts-input"],
    ]:
        run(cmd)
    assert "Status: inactive" in run(["ufw", "status"]).stdout
    expect_helper(["close", "1"], "console 1: closed (ufw, removed 7)\n")
    assert TAG1 not in run(["ufw", "show", "added"]).stdout
    expect_helper(["close", "1"], "console 1: closed (ufw, unchanged)\n")
    print("PASS ufw F2: close clears stored rules despite unmanaged raw firewall")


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
    return sorted(line.strip() for line in out.splitlines() if line.strip())


def fw_add(rule, permanent=True):
    args = ["firewall-cmd"]
    if permanent:
        args.append("--permanent")
    args += ["--zone=public", f"--add-rich-rule={rule}"]
    run(args)


def fw_direct_rules(permanent):
    args = ["firewall-cmd"]
    if permanent:
        args.append("--permanent")
    args += ["--direct", "--get-all-rules"]
    out = run(args).stdout
    return sorted(line.strip() for line in out.splitlines() if line.strip())


def fw_direct_add(net, port, proto, tag, permanent):
    args = ["firewall-cmd"]
    if permanent:
        args.append("--permanent")
    args += [
        "--direct",
        "--add-rule",
        "ipv4",
        "filter",
        "INPUT",
        "0",
        "-s",
        net,
        "-p",
        proto,
        "--dport",
        str(port),
        "-m",
        "comment",
        "--comment",
        tag,
        "-j",
        "ACCEPT",
    ]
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

        user_rule = rich(30000, "tcp")
        other_subnet = rich(28984, "tcp", net=OLD_NET)
        neighbor10 = rich(29889, "tcp")
        neighbor11 = rich(29989, "tcp")
        seeds = [user_rule, other_subnet, neighbor10, neighbor11]
        for permanent in (False, True):
            for rule in seeds:
                fw_add(rule, permanent=permanent)
        # A user direct rule with another comment is also never touched.
        fw_direct_add(NET, 28985, "tcp", "user direct", permanent=False)
        fw_direct_add(NET, 28985, "tcp", "user direct", permanent=True)

        for permanent in (False, True):
            before = fw_rules(permanent)
            assert sorted(seeds) == before, (permanent, before)
        assert "28990" not in "\n".join(fw_rules(False) + fw_rules(True))
        expect_status(("firewalld", "closed"))

        expect_helper(["open", "1"], "console 1: open (firewalld, added 7, removed 0)\n")
        for permanent in (False, True):
            direct = fw_direct_rules(permanent)
            for port, proto in EXPECTED_PORTS:
                assert any(
                    f"dpt" not in line
                    and f"--dport {port}" in line
                    and f"-p {proto}" in line
                    and f"-s {NET}" in line
                    and f"'{TAG1}'" in line
                    and "-j ACCEPT" in line
                    for line in direct
                ), (permanent, port, proto, direct)
            assert all("28990" not in line for line in direct), direct
            assert sorted(seeds) == fw_rules(permanent), (permanent, fw_rules(permanent))
            assert any(
                "--dport 28985" in line and "'user direct'" in line for line in direct
            ), direct
        expect_status(("firewalld", "open"))
        expect_helper(["open", "1"], "console 1: open (firewalld, unchanged)\n")

        # B6: open/close never remove the user's rich rules, for any subnet.
        expect_helper(["close", "1"], "console 1: closed (firewalld, removed 7)\n")
        for permanent in (False, True):
            direct = fw_direct_rules(permanent)
            assert not any(TAG1 in line for line in direct), direct
            assert sorted(seeds) == fw_rules(permanent), (permanent, fw_rules(permanent))
            assert any(
                "--dport 28985" in line and "'user direct'" in line for line in direct
            ), direct
        expect_status(("firewalld", "closed"))
        print("PASS firewalld B6: direct tagged rules managed; rich rules for other subnets kept")

        # F2: with firewalld active and ufw installed disabled, close clears
        # stored ufw tagged rules too.
        run(["ufw", "--force", "reset"])
        for port, proto in EXPECTED_PORTS:
            ufw_allow(port, proto, TAG1)
        assert TAG1 in run(["ufw", "show", "added"]).stdout
        expect_status(("firewalld", "closed"))
        expect_helper(["open", "1"], "console 1: open (firewalld, added 7, removed 0)\n")
        expect_helper(["close", "1"], "console 1: closed (firewalld, removed 7)\n")
        assert TAG1 not in run(["ufw", "show", "added"]).stdout
        expect_status(("firewalld", "closed"))
        print("PASS firewalld F2: active close also removes stored disabled-ufw rules")

        # B5: a firewalld drop/reject rich rule blocks status and refuses open.
        for action in ("drop", "reject"):
            drop_rule = rich(28984, "tcp", action=action)
            fw_add(drop_rule, permanent=False)
            fw_add(drop_rule, permanent=True)
            expect_status(("firewalld", "blocked"))
            before = fw_rules(False) + fw_rules(True)
            proc = helper_run(["open", "1"])
            assert proc.returncode == 5, (action, proc.returncode, proc.stdout, proc.stderr)
            assert "conflict with a user rule" in proc.stderr, proc.stderr
            assert action in proc.stderr, proc.stderr
            assert before == fw_rules(False) + fw_rules(True)
            assert not any(TAG1 in line for mode in (False, True) for line in fw_direct_rules(mode))
            run(["firewall-cmd", "--zone=public", f"--remove-rich-rule={drop_rule}"])
            run(["firewall-cmd", "--permanent", "--zone=public", f"--remove-rich-rule={drop_rule}"])
        print("PASS firewalld B5: drop/reject rich rules reported blocked and refused")
    finally:
        firewalld.terminate()
        try:
            firewalld.wait(timeout=5)
        except subprocess.TimeoutExpired:
            firewalld.kill()
            firewalld.wait()
        log.close()


def check_raw():
    run(["nft", "add", "table", "inet", "filter"])
    run(
        [
            "nft",
            "add",
            "chain",
            "inet",
            "filter",
            "input",
            "{",
            "type",
            "filter",
            "hook",
            "input",
            "priority",
            "filter",
            ";",
            "policy",
            "accept",
            ";",
            "}",
        ]
    )
    run(["nft", "add", "rule", "inet", "filter", "input", "tcp", "dport", "28984", "drop"])
    # Simulate a host with no managed firewall package installed so the
    # raw-only contract is checked even though this image ships ufw/firewalld.
    raw_only = {
        "OCF_TEST_UFW": "/nonexistent/ufw",
        "OCF_TEST_FIREWALLD": "/nonexistent/firewall-cmd",
    }
    expect_status(("nftables", "unmanaged"), env_overrides=raw_only)
    before = run(["nft", "list", "ruleset"]).stdout
    proc = helper_run(["open", "1"], env_overrides=raw_only)
    assert proc.returncode == 3, (proc.returncode, proc.stdout, proc.stderr)
    assert "unmanaged" in proc.stderr and "nftables" in proc.stderr, proc.stderr
    assert run(["nft", "list", "ruleset"]).stdout == before
    proc = helper_run(["close", "1"], env_overrides=raw_only)
    assert proc.returncode == 3, (proc.returncode, proc.stdout, proc.stderr)
    print("PASS raw B5: nftables policy accept with drop rule is unmanaged")


if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1] not in ("ufw", "firewalld", "raw"):
        print("usage: check.py ufw|firewalld|raw", file=sys.stderr)
        sys.exit(2)
    if sys.argv[1] == "ufw":
        check_ufw()
    elif sys.argv[1] == "firewalld":
        check_firewalld()
    else:
        check_raw()
