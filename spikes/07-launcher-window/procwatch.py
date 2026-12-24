#!/usr/bin/env python3
# Spike 07: source-neutral launch process tracking inside the profile PID
# namespace. Starts before a launch; when the launch marker file appears it
# snapshots the existing PIDs and treats every PID that appears afterwards as
# the launched game (works when the wrapper exits early and when an existing
# daemon spawns the game, with no dependence on window class or Steam names).
import os
import sys
import time

go_file = sys.argv[1]
logpath = sys.argv[2]
timeout = float(sys.argv[3]) if len(sys.argv) > 3 else 20.0


def log(msg):
    with open(logpath, "a") as f:
        f.write(msg + "\n")
        f.flush()


def pids():
    return {int(n) for n in os.listdir("/proc") if n.isdigit()}


log(f"event=watch-start uid={os.getuid()} pids={','.join(map(str, sorted(pids())))}")
baseline = None
started = False
seen = set()
empty_since = None
deadline = time.monotonic() + timeout
while time.monotonic() < deadline:
    if baseline is None:
        if os.path.exists(go_file):
            baseline = pids()
            log(f"event=launch-go baseline={','.join(map(str, sorted(baseline)))}")
    else:
        now = pids()
        new = now - baseline
        if new:
            if not started:
                started = True
                log(f"event=game-start pids={','.join(map(str, sorted(new)))} count={len(new)}")
            seen |= new
            empty_since = None
        elif started:
            if empty_since is None:
                empty_since = time.monotonic()
            elif time.monotonic() - empty_since > 0.3:
                log(f"event=game-end seen={','.join(map(str, sorted(seen)))} count={len(seen)}")
                log("event=watch-end")
                sys.exit(0)
    time.sleep(0.02)
log("event=watch-timeout started=%d" % (1 if started else 0))
sys.exit(1)
