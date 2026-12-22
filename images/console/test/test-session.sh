#!/bin/bash
# Test stand-in for the console session (replaces only oc-slot-session).
# Runs as uid 1000 in the session mount+PID namespace P, without Sunshine,
# labwc, PipeWire or any GPU use. It creates real Unix sockets for Wayland,
# PipeWire, pulse and X11, writes the root-only readiness marker through the
# inherited fd 3, spawns a nested pid-namespace child (WebKit-sandbox-like)
# and keeps long-lived children so the test can prove profile switches do not
# restart the session.
set -eu

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/oc-session/run}"
mkdir -p "$XDG_RUNTIME_DIR/pulse"

python3 - <<'PY' &
import os, socket, time
rt = os.environ["XDG_RUNTIME_DIR"]
paths = [
    os.path.join(rt, "wayland-0"),
    os.path.join(rt, "pipewire-0"),
    os.path.join(rt, "pulse", "native"),
    "/tmp/.X11-unix/X0",
]
socks = []
for p in paths:
    try:
        os.unlink(p)
    except FileNotFoundError:
        pass
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(p)
    s.listen(1)
    socks.append(s)
try:
    os.write(3, b"ready\n")
except OSError:
    pass
marker = os.path.join(os.environ.get("HOME", "/var/lib/oc-slot"), "crash-session")
deadline = time.time() + 86400
while time.time() < deadline:
    if os.path.exists(marker):
        os._exit(7)
    time.sleep(0.1)
PY
sockpid=$!

sleep 3600 &
child=$!
printf '%s\n' "$child" > "$XDG_RUNTIME_DIR/session-child.pid"

# A nested pid namespace child of the session (like a WebKit sandbox), if
# unprivileged user namespaces are available in the container.
unshare --user --map-root-user --pid --fork sleep 3600 >/dev/null 2>&1 &
nested=$! || true
printf '%s %s %s\n' "$sockpid" "$child" "${nested:-0}" > "$XDG_RUNTIME_DIR/session-pids"

# A crashed-session test drops this marker in session state; the socket
# process exits 7 and the session must propagate that failure out of the
# container. No extra short-lived child is spawned inside the session
# namespace, so stray-process checks stay deterministic.
rc=0
wait -n "$sockpid" "$child" || rc=$?
exit "$rc"
