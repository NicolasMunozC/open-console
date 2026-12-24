#!/usr/bin/env python3
# Spike 07 checks: run inside the slot container as root (the slot's root
# mount namespace), driving the real session/profile namespaces. Prints
# PASS/FAIL per point and exits non-zero on any failure.
import json
import os
import re
import shutil
import signal
import struct
import subprocess
import sys
import time

LAUNCHER_LOG = "/var/lib/oc-slot/session/launcher.log"
SESSION_DIR = "/var/lib/oc-slot/session"
PROFILE_HOME = "/run/oc-profiles/a/home"
PAD1 = "/dev/input/event90"
PAD2 = "/dev/input/event91"

EV_SYN, EV_KEY, EV_ABS = 0, 1, 3
BTN_SOUTH, BTN_SELECT, BTN_START = 304, 314, 315
ABS_HAT0X = 16

procs = []
results = []


class Fail(Exception):
    pass


def logtail():
    try:
        with open(LAUNCHER_LOG, "rb") as f:
            data = f.read().decode("utf-8", "replace").splitlines()
        return "\n".join(data[-60:])
    except OSError:
        return "(no launcher log)"


def report(point, ok, msg):
    tag = "PASS" if ok else "FAIL"
    line = f"{tag}: point {point}: {msg}"
    print(line, flush=True)
    results.append((point, ok, msg))
    if not ok:
        print("--- launcher log tail ---", flush=True)
        print(logtail(), flush=True)
        raise Fail(line)


def check(desc, ok, detail=""):
    tag = "PASS" if ok else "FAIL"
    line = f"{tag}: {desc}" + (f" ({detail})" if detail else "")
    print(line, flush=True)
    results.append((desc, ok, detail))
    if not ok:
        print("--- launcher log tail ---", flush=True)
        print(logtail(), flush=True)
        raise Fail(line)


def wait_until(desc, pred, timeout=10.0, interval=0.05):
    end = time.monotonic() + timeout
    last = None
    while time.monotonic() < end:
        try:
            v = pred()
        except Exception as e:  # noqa
            last = e
            v = None
        if v:
            return v
        time.sleep(interval)
    print(f"TIMEOUT waiting for {desc} (last={last})", flush=True)
    print("--- launcher log tail ---", flush=True)
    print(logtail(), flush=True)
    raise Fail(f"timeout: {desc}")


def launcher_lines():
    try:
        with open(LAUNCHER_LOG, "r", errors="replace") as f:
            return f.read().splitlines()
    except OSError:
        return []


def segment_lines():
    lines = launcher_lines()
    start = 0
    for i, ln in enumerate(lines):
        if "] start " in ln:
            start = i
    return lines[start:]


def parse_toplevels():
    tls = {}
    for ln in segment_lines():
        m = re.search(r"toplevel id=(\d+) event=done app_id=(\S*) class=(\S+) hint=(\S+) title=(.*) activated=([01]) fullscreen=([01])$", ln)
        if m:
            tid = int(m.group(1))
            tls[tid] = {
                "id": tid,
                "app_id": m.group(2),
                "class": m.group(3),
                "hint": m.group(4),
                "title": m.group(5),
                "activated": m.group(6) == "1",
                "fullscreen": m.group(7) == "1",
            }
            continue
        m = re.search(r"toplevel id=(\d+) event=closed", ln)
        if m:
            tls.pop(int(m.group(1)), None)
    return tls


def active_toplevel():
    active = [tl for tl in parse_toplevels().values() if tl["activated"]]
    if not active:
        return None
    active.sort(key=lambda t: t["id"])
    return active[-1]


def wait_active_title(title, timeout=10.0):
    return wait_until(
        f"active toplevel title {title!r}",
        lambda: (lambda a: a if a and a["title"] == title else None)(active_toplevel()),
        timeout,
    )


def wait_active_app(app_id, timeout=10.0):
    return wait_until(
        f"active toplevel app_id {app_id!r}",
        lambda: (lambda a: a if a and a["app_id"] == app_id else None)(active_toplevel()),
        timeout,
    )


def wait_title_gone(title, timeout=10.0):
    return wait_until(
        f"toplevel {title!r} closed",
        lambda: all(t["title"] != title for t in parse_toplevels().values()),
        timeout,
    )


def read_text(path):
    try:
        with open(path, "r", errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def wait_file_text(path, pattern, timeout=10.0, regex=False):
    def pred():
        txt = read_text(path)
        if regex:
            return re.search(pattern, txt)
        return pattern in txt
    wait_until(f"{path} contains {pattern!r}", pred, timeout)
    return read_text(path)


def profile_path(name):
    return os.path.join(PROFILE_HOME, name)


def wait_game_log(role, pattern, timeout=10.0, regex=False):
    return wait_file_text(profile_path(f"game-{role}.log"), pattern, timeout, regex)


def profile_cmd(argv, extra_env=None):
    groups = read_text("/run/oc-ctl/groups").strip()
    base = [
        "nsenter", "--mount=/run/oc-ctl/profile.mnt", "--pid=/run/oc-ctl/profile.pidns", "--",
        "setpriv", "--reuid=1000", "--regid=1000", groups, "--inh-caps=-all",
        "--bounding-set=-all", "--no-new-privs", "--",
        "env", "-i", "HOME=/home/player", "USER=player", "LOGNAME=player",
        "PATH=/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin",
        "LANG=en_US.UTF-8", "DISPLAY=:0", "WAYLAND_DISPLAY=wayland-0",
        "XDG_RUNTIME_DIR=/tmp/xdg-player",
        "DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/xdg-player/bus",
        "PRESSURE_VESSEL_VARIABLE_DIR=/home/player/.local/share/open-console/pressure-vessel",
        "OC_PROFILE=a",
    ]
    if extra_env:
        base += extra_env
    return base + argv


def spawn_win(role, app_id, title, backend="x11", width=640, height=480,
              hold_ms=0, delay_ms=0, kind="normal", pad=None):
    logname = f"game-{role}.log"
    try:
        os.unlink(profile_path(logname))
    except FileNotFoundError:
        pass
    argv = [
        "/usr/local/bin/oc-testwin", "--role", role, "--app-id", app_id,
        "--title", title, "--backend", backend, "--width", str(width),
        "--height", str(height), "--hold-ms", str(hold_ms),
        "--delay-ms", str(delay_ms), "--kind", kind,
        "--log", f"/home/player/{logname}",
    ]
    if pad:
        argv += ["--pad", pad]
    p = subprocess.Popen(profile_cmd(argv), stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    procs.append(p)
    wait_until(f"game {role} started", lambda: os.path.exists(profile_path(logname)), 8)
    wait_until(f"game {role} logged start", lambda: "event=start" in read_text(profile_path(logname)), 8)
    return p


def spawn_wrapped_win(role, app_id, title, backend="x11", width=820, height=560):
    """Start via a wrapper that exits immediately; a watcher inside the
    profile PID namespace snapshots PIDs after a launch marker and tracks the
    new game process set (no environment token / Steam name dependency)."""
    logname = f"game-{role}.log"
    watchname = f"watch-{role}.log"
    goname = f"go-{role}"
    for n in (logname, watchname, goname):
        try:
            os.unlink(profile_path(n))
        except FileNotFoundError:
            pass
    watch_host = profile_path(watchname)
    go_host = profile_path(goname)
    pwatch = subprocess.Popen(profile_cmd(["/usr/local/bin/oc-procwatch", f"/home/player/{goname}", f"/home/player/{watchname}", "20"]),
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL)
    procs.append(pwatch)
    wait_file_text(watch_host, "event=watch-start", 5)
    # The launch marker is written just before the wrapper starts the game.
    with open(go_host, "w") as f:
        f.write("go\n")
    args = [
        "/usr/local/bin/oc-testwin", "--role", role, "--app-id", app_id,
        "--title", title, "--backend", backend, "--width", str(width),
        "--height", str(height), "--hold-ms", "0", "--delay-ms", "0",
        "--kind", "normal", "--log", f"/home/player/{logname}",
    ]
    p = subprocess.Popen(profile_cmd(["/usr/local/bin/oc-test-wrapper"] + args),
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL)
    procs.append(p)
    return p, watch_host


def find_pids(role):
    out = []
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            with open(f"/proc/{name}/cmdline", "rb") as f:
                args = f.read().split(b"\0")
        except OSError:
            continue
        if not any(b"oc-testwin" in a for a in args):
            continue
        for i, a in enumerate(args):
            if a == b"--role" and i + 1 < len(args) and args[i + 1].decode() == role:
                out.append(int(name))
    return out


def kill_role(role, sig):
    pids = wait_until(f"pid for role {role}", lambda: find_pids(role) or None, 5)
    for pid in pids:
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            pass
    return pids


def append_pad(path, typ, code, value):
    now = time.time()
    sec = int(now)
    usec = int((now - sec) * 1_000_000)
    with open(path, "ab", buffering=0) as f:
        f.write(struct.pack("<qqHHi", sec, usec, typ, code, value))


def send_key(path, code, value):
    append_pad(path, EV_KEY, code, value)


def send_key_tap(path, code):
    send_key(path, code, 1)
    time.sleep(0.05)
    send_key(path, code, 0)


def send_chord(path):
    send_key(path, BTN_SELECT, 1)
    time.sleep(0.05)
    send_key(path, BTN_START, 1)
    time.sleep(0.08)
    send_key(path, BTN_START, 0)
    send_key(path, BTN_SELECT, 0)
    time.sleep(0.08)


def launcher_pid():
    txt = read_text(os.path.join(SESSION_DIR, "launcher.pid")).strip()
    return int(txt) if txt.isdigit() else 0


def session_nsenter(argv):
    return subprocess.run(
        ["nsenter", "--mount=/run/oc-ctl/session.mnt",
         "--pid=/run/oc-ctl/session.pidns", "--"] + argv,
        capture_output=True, text=True)


def session_launcher_alive(pid):
    if pid <= 0:
        return False
    return session_nsenter(["kill", "-0", str(pid)]).returncode == 0


def session_labwc_pids():
    out = session_nsenter(["pgrep", "-x", "labwc"]).stdout.split()
    return sorted(out)


def session_kill(pid, sig):
    return session_nsenter(["kill", f"-{int(sig)}", str(pid)]).returncode


def wait_segment(pattern, timeout=8.0):
    def pred():
        return any(pattern in ln for ln in segment_lines())
    return wait_until(f"current launcher segment contains {pattern!r}", pred, timeout)


def start_count():
    return sum(1 for ln in launcher_lines() if "] start " in ln)


def make_pad_node(path):
    os.makedirs("/dev/input", exist_ok=True)
    with open(path, "wb"):
        pass
    os.chmod(path, 0o666)


def main():
    # Wait for launcher first map/focus and page render without any input.
    wait_until("launcher process", lambda: session_launcher_alive(launcher_pid()), 10)
    wait_until("launcher window active", lambda: (active_toplevel() or {}).get("app_id") == "open-console-launcher", 15)

    # Point 1: launcher focused after start with no input event.
    wait_until("launcher page first frame", lambda: any("page: first-frame" in ln for ln in launcher_lines()), 10)
    wait_until("launcher GTK focus", lambda: any(("ui: focus-check active=1 toplevel_focus=1" in ln) or ("ui: gtk is-active=1" in ln) for ln in launcher_lines()), 5)
    time.sleep(0.3)
    active = active_toplevel()
    lines = segment_lines()
    have_page = any("page: first-frame" in ln for ln in lines)
    have_focus = any("ui: focus-check active=1 toplevel_focus=1" in ln for ln in lines) \
                 or any("ui: gtk is-active=1" in ln for ln in lines)
    no_pad = not any("pad: key" in ln for ln in lines)
    timing = {}
    for ln in lines:
        m = re.search(r"\+(\d+)ms\] (.*)$", ln)
        if not m:
            continue
        t, msg = int(m.group(1)), m.group(2)
        if "start wd=" in msg: timing.setdefault("start", t)
        if msg.startswith("ui: show window fullscreen"): timing.setdefault("show", t)
        if msg.startswith("wayland: own first done"): timing.setdefault("own_done", t)
        if msg.startswith("page: first-frame"): timing.setdefault("first_frame", t)
        if msg.startswith("ui: gtk focus-in"): timing.setdefault("focus", t)
    base = timing.get("start", 0)
    lat = ", ".join(f"{k}=+{timing[k]-base}ms" for k in ("show", "own_done", "first_frame", "focus") if k in timing)
    report(1, bool(active and active["app_id"] == "open-console-launcher"
                   and active["fullscreen"] and have_page and have_focus and no_pad),
           f"active app_id=open-console-launcher fullscreen=True webkit_first_frame={have_page} "
           f"gtk_focus={have_focus} no_input={no_pad} ({lat})")

    # Profile pick: game runs in the product's profile mount+PID namespace.
    pick = subprocess.run(["/usr/local/bin/oc-profile", "pick", "a"],
                          capture_output=True, text=True)
    check("profile pick a", pick.returncode == 0, pick.stderr.strip() or pick.stdout.strip())
    st = json.loads(subprocess.run(["/usr/local/bin/oc-profile", "status", "--json"],
                                   capture_output=True, text=True, check=True).stdout)
    check("profile a active", st.get("profile") == "a" and st.get("running") is True, str(st))

    # Hotplug pad: created after the launcher is already running.
    make_pad_node(PAD1)
    wait_file_text(LAUNCHER_LOG, f"pad: connected path={PAD1}", 8)

    # Point 2/3 setup: Steam-like sequence (splash, game splash, main, own
    # dialog, game dialog, late window after 30 s), all in profile namespace.
    spawn_win("steam-splash", "Steam", "Steam Splash", "x11", 400, 300, hold_ms=1200)
    wait_active_title("Steam Splash", 8)
    wait_title_gone("Steam Splash", 8)
    wait_active_app("open-console-launcher", 8)
    lines = segment_lines()
    check("launcher learns Steam splash appears/focus/closes",
          any("app_id=Steam class=game hint=steam-own title=Steam Splash activated=1" in ln for ln in lines)
          and any("event=closed app_id=Steam class=game hint=steam-own title=Steam Splash" in ln for ln in lines),
          "foreign-toplevel app_id=Steam")

    spawn_win("game-splash", "steam_app_332310", "Game Splash", "x11", 800, 600, hold_ms=800)
    wait_active_title("Game Splash", 8)
    wait_title_gone("Game Splash", 8)
    wait_active_app("open-console-launcher", 8)

    spawn_win("game-main", "steam_app_332310", "LEGO Worlds", "x11", 1280, 720,
              hold_ms=0, pad=PAD1)
    wait_active_title("LEGO Worlds", 8)
    mainlog = wait_game_log("game-main", "event=pad-open", 5)
    check("game main runs as profile uid 1000",
          "uid=1000" in mainlog and "HOME=/home/player" in mainlog
          and "OC_PROFILE=a" in mainlog and "DISPLAY=:0" in mainlog,
          mainlog.splitlines()[0])

    # Late window scheduled now (30 s) while we run dialogs, pad and restart.
    late_spawn_t = time.monotonic()
    spawn_win("game-late", "steam_app_332310", "LEGO Late", "x11", 640, 480,
              delay_ms=30000, hold_ms=1200)

    # Small Steam-own dialog and game dialog over the running main window.
    spawn_win("steam-dialog", "steamwebhelper", "Steam Dialog", "x11", 360, 200,
              delay_ms=600, hold_ms=1000)
    wait_active_title("Steam Dialog", 8)
    wait_title_gone("Steam Dialog", 8)
    wait_active_title("LEGO Worlds", 8)
    check("Steam source hint kept diagnostic only (control class=game)",
          any("app_id=steamwebhelper class=game hint=steam-own title=Steam Dialog activated=1" in ln
              for ln in segment_lines()), "hint=steam-own")

    spawn_win("game-dialog", "steam_app_332310", "Game Dialog", "x11", 320, 180,
              delay_ms=700, hold_ms=1200, kind="dialog")
    wait_active_title("Game Dialog", 8)
    wait_title_gone("Game Dialog", 8)
    wait_active_title("LEGO Worlds", 8)

    # Point 6: while game is in front, launcher ignores A/D-pad and game gets
    # the shared pad events.
    nav_before = sum(1 for ln in launcher_lines() if "ui: nav" in ln)
    # game main log may already contain no keys
    send_key_tap(PAD1, BTN_SOUTH)
    append_pad(PAD1, EV_ABS, ABS_HAT0X, 1)
    append_pad(PAD1, EV_ABS, ABS_HAT0X, 0)
    wait_game_log("game-main", "event=pad-key code=304 value=1", 5)
    wait_game_log("game-main", "event=pad-abs code=16 value=1", 5)
    time.sleep(0.4)
    nav_after = sum(1 for ln in launcher_lines() if "ui: nav" in ln)
    check("launcher ignores non-chord pad while game front and game receives it",
          nav_after == nav_before and active_toplevel()["title"] == "LEGO Worlds",
          f"launcher_nav_delta={nav_after-nav_before} game_got_A_and_hat")

    # Point 5: chord SELECT+START brings launcher over the running game.
    send_chord(PAD1)
    wait_active_app("open-console-launcher", 6)
    wait_file_text(LAUNCHER_LOG, "chord: action=to-launcher", 5)
    wait_file_text(LAUNCHER_LOG, "grab want=1", 5)
    check("chord brings launcher over running game",
          active_toplevel()["app_id"] == "open-console-launcher",
          "SELECT+START, grab wanted while launcher front")
    # Game also saw the chord (no kernel grab on fake node); A from launcher
    # side is also seen by game, showing why EVIOCGRAB is recommended.
    wait_game_log("game-main", "event=pad-key code=315 value=1", 3)
    check("game received chord event too (focus-based sharing)",
          "event=pad-key code=315 value=1" in read_text(profile_path("game-game-main.log")),
          "fake node broadcasts to both readers")
    nav_before = sum(1 for ln in launcher_lines() if "ui: nav" in ln)
    send_key_tap(PAD1, BTN_SOUTH)
    wait_until("launcher nav while front", lambda: sum(1 for ln in launcher_lines() if "ui: nav") > nav_before, 5)
    wait_game_log("game-main", "event=pad-key code=304 value=1", 3)
    check("focus-only comparison: game also sees launcher navigation",
          "event=pad-key code=304 value=1" in read_text(profile_path("game-game-main.log")),
          "both readers on fake node; EVIOCGRAB kernel check is a gap")

    # Chord back to the game.
    send_chord(PAD1)
    wait_active_title("LEGO Worlds", 6)
    wait_file_text(LAUNCHER_LOG, "chord: action=to-game", 5)
    wait_file_text(LAUNCHER_LOG, "grab want=0", 5)
    check("chord returns focus to running game", active_toplevel()["title"] == "LEGO Worlds")

    # Hotplug / late pad works for chord.
    make_pad_node(PAD2)
    wait_file_text(LAUNCHER_LOG, f"pad: connected path={PAD2}", 8)
    nav_before = sum(1 for ln in launcher_lines() if "ui: nav" in ln)
    send_key_tap(PAD2, BTN_SOUTH)
    time.sleep(0.3)
    check("hotplugged pad ignored while game front",
          sum(1 for ln in launcher_lines() if "ui: nav" in ln) == nav_before)
    send_chord(PAD2)
    wait_active_app("open-console-launcher", 6)
    send_chord(PAD2)
    wait_active_title("LEGO Worlds", 6)
    check("hotplugged pad chord toggles launcher/game",
          active_toplevel()["title"] == "LEGO Worlds")
    report(5, True, "SELECT+START chord raises launcher over game and returns to game (event-only pads)")
    report(6, True, "launcher ignored A/hat while game front, game received all; focus-only proved, EVIOCGRAB kernel exclusivity untested without real evdev")

    # Point 7: kill -9 launcher while game is active; supervisor restarts it
    # hidden and the game/session stays undisturbed.
    old_lpid = launcher_pid()
    old_spid = read_text("/run/oc-ctl/session.pid").strip()
    labwc_pids = session_labwc_pids()
    game_main_pids = wait_until("game main pid", lambda: find_pids("game-main") or None, 5)
    starts_before = start_count()
    check("launcher kill -9", session_kill(old_lpid, 9) == 0, f"pid {old_lpid}")
    wait_until("new launcher pid", lambda: launcher_pid() != old_lpid and session_launcher_alive(launcher_pid()), 10)
    new_lpid = launcher_pid()
    wait_until("new launcher start log", lambda: start_count() > starts_before, 6)
    wait_segment("startup hidden because 1 existing toplevel", 8)
    wait_segment("event=done app_id=steam_app_332310 class=game hint=steam-appid title=LEGO Worlds activated=1", 8)
    time.sleep(0.4)
    check("restart after crash keeps game active and launcher hidden",
          active_toplevel()["title"] == "LEGO Worlds"
          and find_pids("game-main") == game_main_pids
          and read_text("/run/oc-ctl/session.pid").strip() == old_spid
          and session_labwc_pids() == labwc_pids,
          f"launcher {old_lpid}->{new_lpid}, game pid {game_main_pids}, session {old_spid}")
    # New launcher on the shared pad still ignores game input and chord works.
    send_key_tap(PAD1, BTN_SOUTH)
    wait_game_log("game-main", "event=pad-key code=304 value=1", 3)
    time.sleep(0.2)
    send_chord(PAD1)
    wait_active_app("open-console-launcher", 6)
    wait_segment("ui: show window fullscreen", 5)
    send_chord(PAD1)
    wait_active_title("LEGO Worlds", 6)
    check("restarted launcher tracks game and answers chord",
          active_toplevel()["title"] == "LEGO Worlds")

    # Point 2: late window 30 s after start still comes to the front.
    remaining = max(0.0, 35.0 - (time.monotonic() - late_spawn_t))
    late_active = wait_active_title("LEGO Late", remaining + 8)
    later = time.monotonic() - late_spawn_t
    wait_title_gone("LEGO Late", 8)
    wait_active_title("LEGO Worlds", 8)
    check("late game window (30 s) came to front and returned focus to main",
          late_active["class"] == "game" and 30.0 <= later <= 42.0,
          f"LEGO Late activated at +{later:.1f}s")

    # Point 4 normal end: closing the game returns launcher to front.
    kill_role("game-main", signal.SIGTERM)
    wait_until("game main window closed", lambda: all(t["title"] != "LEGO Worlds" for t in parse_toplevels().values()), 8)
    wait_active_app("open-console-launcher", 8)
    check("normal game end returns launcher to front without session loss",
          active_toplevel()["app_id"] == "open-console-launcher"
          and read_text("/run/oc-ctl/session.pid").strip() == old_spid
          and session_launcher_alive(launcher_pid())
          and session_labwc_pids() == labwc_pids,
          "SIGTERM game main")

    # Native Wayland game: comes front, seen by launcher, pad chord works.
    spawn_win("native-game", "steam_app_332311", "Native Game", "wayland", 1024, 640)
    wait_active_title("Native Game", 8)
    nl = wait_game_log("native-game", "event=shown", 5)
    check("native Wayland game window comes front in profile namespace",
          "backend=wayland" in read_text(profile_path("game-native-game.log"))
          and "WAYLAND_DISPLAY=wayland-0" in read_text(profile_path("game-native-game.log")),
          "native Wayland xdg_toplevel")
    time.sleep(0.2)
    send_chord(PAD1)
    wait_active_app("open-console-launcher", 6)
    send_chord(PAD1)
    wait_active_title("Native Game", 6)

    # Restart launcher while native game active (still hidden), then kill -9
    # the game: launcher must recover and show itself; session survives.
    old_lpid2 = launcher_pid()
    native_pids = wait_until("native pid", lambda: find_pids("native-game") or None, 5)
    starts_before2 = start_count()
    check("launcher kill -9 (2)", session_kill(old_lpid2, 9) == 0, f"pid {old_lpid2}")
    wait_until("new launcher 2", lambda: launcher_pid() != old_lpid2 and session_launcher_alive(launcher_pid()), 10)
    wait_until("new launcher 2 start log", lambda: start_count() > starts_before2, 6)
    wait_segment("startup hidden because 1 existing toplevel", 8)
    wait_until("game still active after restart 2", lambda: active_toplevel() and active_toplevel()["title"] == "Native Game", 5)
    for pid in native_pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    wait_until("native window closed", lambda: all(t["title"] != "Native Game" for t in parse_toplevels().values()), 8)
    wait_active_app("open-console-launcher", 8)
    check("kill -9 game returns launcher to front; hidden restart recovers; session survives",
          active_toplevel()["app_id"] == "open-console-launcher"
          and read_text("/run/oc-ctl/session.pid").strip() == old_spid
          and session_labwc_pids() == labwc_pids
          and session_launcher_alive(launcher_pid()),
          "native game SIGKILL after launcher restart")

    # Source-neutral (S13): arbitrary class is a game window for control,
    # independent of Steam names; chord and return work.
    spawn_win("manual-game", "MyGame", "My Game", "x11", 900, 600)
    wait_active_title("My Game", 8)
    wait_segment("event=done app_id=MyGame class=game hint=other title=My Game activated=1", 8)
    send_chord(PAD1)
    wait_active_app("open-console-launcher", 6)
    send_chord(PAD1)
    wait_active_title("My Game", 6)
    kill_role("manual-game", signal.SIGTERM)
    wait_title_gone("My Game", 8)
    wait_active_app("open-console-launcher", 8)
    check("source-neutral arbitrary-class game is treated as the game window",
          True, "MyGame class=game hint=other; chord toggled and normal end returned launcher")

    # Source-neutral process tracking: factory wrapper exits immediately;
    # watcher snapshots profile PIDs at launch marker and tracks new processes
    # without any environment token or Steam name.
    wp, watch_host = spawn_wrapped_win("wrapper-game", "WrappedGame", "Wrapped Game")
    wait_until("wrapper process exits early", lambda: wp.poll() is not None, 5)
    wrap_rc = wp.poll()
    wait_file_text(watch_host, "event=game-start", 8)
    wait_active_title("Wrapped Game", 8)
    wait_segment("event=done app_id=WrappedGame class=game hint=other title=Wrapped Game activated=1", 8)
    watch_start = read_text(watch_host)
    check("early-exit wrapper: watcher sees game process after wrapper exits",
          wrap_rc == 0 and "event=game-start" in watch_start,
          f"wrapper_rc={wrap_rc} watcher_log={watch_start.strip().replace(chr(10), ' | ')}")
    send_chord(PAD1)
    wait_active_app("open-console-launcher", 6)
    send_chord(PAD1)
    wait_active_title("Wrapped Game", 6)
    kill_role("wrapper-game", signal.SIGKILL)
    wait_title_gone("Wrapped Game", 8)
    wait_active_app("open-console-launcher", 8)
    wait_file_text(watch_host, "event=game-end", 6)
    watch_end = read_text(watch_host)
    check("early-exit wrapper: watcher sees game end on kill, launcher returns",
          "event=game-end" in watch_end and active_toplevel()["app_id"] == "open-console-launcher",
          "event=game-end after WrappedGame SIGKILL")

    # Point 3: launcher observed every appear/focus/close + classification.
    raw = read_text(LAUNCHER_LOG)
    expected = [
        ("Steam", "game", "steam-own", "Steam Splash"),
        ("steam_app_332310", "game", "steam-appid", "Game Splash"),
        ("steam_app_332310", "game", "steam-appid", "LEGO Worlds"),
        ("steamwebhelper", "game", "steam-own", "Steam Dialog"),
        ("steam_app_332310", "game", "steam-appid", "Game Dialog"),
        ("steam_app_332310", "game", "steam-appid", "LEGO Late"),
        ("steam_app_332311", "game", "steam-appid", "Native Game"),
        ("MyGame", "game", "other", "My Game"),
        ("WrappedGame", "game", "other", "Wrapped Game"),
    ]
    missing = []
    for app_id, cls, hint, title in expected:
        done_pat = f"event=done app_id={app_id} class={cls} hint={hint} title={title} activated=1 fullscreen=0"
        closed_pat = f"event=closed app_id={app_id} class={cls} hint={hint} title={title}"
        if done_pat not in raw or closed_pat not in raw:
            missing.append(title)
    check("launcher learned appear/focus/disappear for Steam, arbitrary-class and wrapped games",
          not missing, f"missing={missing}; all non-launcher toplevels class=game; hints diagnostic only")

    report(2, True,
           "X11 splash, game splash, game main, Steam dialog, game dialog, 30 s late window, arbitrary-class MyGame and wrapper-launched WrappedGame each activated when shown; native Wayland game also came front")
    report(3, True,
           "wlr-foreign-toplevel-management delivered app_id/title/state/closed for all windows; control is source-neutral (any non-launcher/helper toplevel is game), Steam names only diagnostic hint; baseline process watcher in profile namespace sees wrapper-launched game start after wrapper exit and end on kill")
    report(4, True,
           "launcher came to front on SIGTERM and on kill -9 (X11 and native Wayland), also after hidden restart; session/labwc pids unchanged")
    report(7, True,
           "launcher killed twice (-9), restarted by supervisor hidden while games kept running; game/session PIDs unchanged; chord still worked after restart")
    print(f"ALL CHECKS PASSED ({len(results)} checks)", flush=True)
    return 0


if __name__ == "__main__":
    try:
        rc = main()
    except Fail as e:
        print(f"STOPPED AT: {e}", flush=True)
        rc = 1
    except Exception as e:  # noqa
        import traceback
        traceback.print_exc()
        print("--- launcher log tail ---", flush=True)
        print(logtail(), flush=True)
        rc = 1
    finally:
        for p in procs:
            try:
                if p.poll() is None:
                    p.terminate()
            except Exception:
                pass
    sys.exit(rc)
