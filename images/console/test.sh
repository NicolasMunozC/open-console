#!/usr/bin/env bash
# Automated product test for images/console (T5d1).
# Uses real rootless podman, no GPU, no Steam client, no Moonlight and no host
# /dev/uhid. A thin test image replaces only the console session and the
# /usr/bin/steam binary with stand-ins; every product script is exercised.
# All containers and temp data created here are removed on exit.
set -euo pipefail

DIR=$(cd "$(dirname "$0")" && pwd)
PRODUCT_IMAGE=${OC_CONSOLE_IMAGE:-localhost/open-console:dev}
PREFIX="oc-test-$$-${RANDOM}"
TEST_IMAGE="localhost/open-console-test:${PREFIX}"
E2E_IMAGE="localhost/open-console-e2e-test:${PREFIX}"
TMP=$(mktemp -d)
CONTAINERS=()
EXTRA_PIDS=()

cleanup() {
    set +e
    local c p
    if [ "${#EXTRA_PIDS[@]}" -gt 0 ]; then
        for p in "${EXTRA_PIDS[@]}"; do kill "$p" 2>/dev/null || true; done
    fi
    if [ "${#CONTAINERS[@]}" -gt 0 ]; then
        for c in "${CONTAINERS[@]}"; do podman rm -f "$c" >/dev/null 2>&1 || true; done
        for c in "${CONTAINERS[@]}"; do
            for _ in $(seq 1 30); do podman container exists "$c" 2>/dev/null || break; sleep 0.1; done
        done
    fi
    [ -n "${TEST_IMAGE:-}" ] && podman rmi -f "$TEST_IMAGE" >/dev/null 2>&1 || true
    [ -n "${E2E_IMAGE:-}" ] && podman rmi -f "$E2E_IMAGE" >/dev/null 2>&1 || true
    if [ -n "${TMP:-}" ]; then
        # Overlay work dirs are created by container root and are owned by a
        # host subuid; unshare the removal in the same user namespace.
        podman unshare rm -rf "$TMP" >/dev/null 2>&1 || rm -rf "$TMP" >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT

fail() { printf '[test] FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf '[test] ok: %s\n' "$*"; }

assert_eq() { # got want message
    [ "$1" = "$2" ] || fail "${3:-assertion}: expected '$2', got '$1'"
}
assert_grep() { # text regex message
    grep -qE -- "$2" <<<"$1" || fail "${3:-missing pattern /$2/}: $1"
}
assert_not_grep() { # text regex message
    local rc=0
    grep -qE -- "$2" <<<"$1" || rc=$?
    case $rc in
        0) fail "${3:-unexpected pattern /$2/}" ;;
        1) ;;
        *) fail "${3:-grep error (rc $rc) for pattern /$2/}: $1" ;;
    esac
}

# Image label and ocd's production constant must agree before any podman work.
contract_const=$(sed -n 's/^pub const CONTAINER_CONTRACT_VERSION: &str = "\([0-9][0-9]*\)";$/\1/p' "$DIR/../../crates/ocd/src/runtime.rs")
contract_label=$(sed -n 's/^LABEL open-console\.contract="\([0-9][0-9]*\)"$/\1/p' "$DIR/Containerfile")
[ -n "$contract_const" ] || fail "cannot read CONTAINER_CONTRACT_VERSION from crates/ocd/src/runtime.rs"
[ -n "$contract_label" ] || fail "cannot read the open-console.contract label from images/console/Containerfile"
[ "$contract_label" = "$contract_const" ] || fail "Containerfile open-console.contract='$contract_label' differs from ocd CONTAINER_CONTRACT_VERSION='$contract_const'"

run_ok() { # container args...
    local c=$1; shift
    local rc=0 out err
    out=$(podman exec -u 0 "$c" "$@" 2>"$TMP/stderr") || rc=$?
    err=$(cat "$TMP/stderr")
    [ "$rc" = 0 ] || fail "command failed (rc $rc): $*; stderr: $err; stdout: $out"
    LAST_OUT=$out
    LAST_ERR=$err
}

expect_rc() { # want container args...
    local want=$1 c=$2; shift 2
    local rc=0 out err
    out=$(podman exec -u 0 "$c" "$@" 2>"$TMP/stderr") || rc=$?
    err=$(cat "$TMP/stderr")
    [ "$rc" = "$want" ] || fail "expected rc $want, got $rc for 'oc-profile $*'; stderr: $err; stdout: $out"
    [ -n "$err" ] || fail "expected one error line on stderr for 'oc-profile $*', got nothing"
    local lines
    lines=$(printf '%s\n' "$err" | grep -c . || true)
    [ "$lines" = 1 ] || fail "expected exactly one stderr line for 'oc-profile $*', got $lines: $err"
    LAST_OUT=$out
    LAST_ERR=$err
    LAST_RC=$rc
}

parse_status() { # container; sets S_PROFILE (or -), S_RUNNING, S_READY, S_BUSY
    local c=$1 json line
    json=$(podman exec -u 0 "$c" oc-profile status --json 2>"$TMP/stderr") \
        || fail "status --json failed in $c: $(cat "$TMP/stderr")"
    STATUS_JSON=$json
    line=$(printf '%s' "$json" | python3 -c '
import json,sys
d=json.load(sys.stdin)
assert isinstance(d, dict)
assert "profile" in d and (d["profile"] is None or isinstance(d["profile"], str))
assert isinstance(d.get("running"), bool)
assert isinstance(d.get("session_ready"), bool)
assert isinstance(d.get("busy"), bool)
print("%s %s %s %s" % (d["profile"] if d["profile"] is not None else "-",
                       "true" if d["running"] else "false",
                       "true" if d["session_ready"] else "false",
                       "true" if d["busy"] else "false"))
') || fail "status --json is not valid JSON with the contract keys: $json"
    read -r S_PROFILE S_RUNNING S_READY S_BUSY <<<"$line"
}

game_state_of() { # container; sets GAME_SOURCE GAME_ID GAME_STATE
    local c=$1 json line
    json=$(podman exec -u 0 "$c" oc-profile status --json 2>"$TMP/stderr") \
        || fail "status --json failed in $c: $(cat "$TMP/stderr")"
    line=$(printf '%s' "$json" | python3 -c '
import json,sys
d=json.load(sys.stdin)
assert d.get("game_state_known") is True, "game_state_known missing"
g=d.get("game")
if g is None:
    print("- - -")
else:
    assert isinstance(g, dict)
    assert isinstance(g.get("source"), str) and g["source"]
    assert isinstance(g.get("id"), str) and g["id"]
    assert g.get("state") in ("opening","running","closing"), g
    print("%s %s %s" % (g["source"], g["id"], g["state"]))
') || fail "status --json has invalid game field: $json"
    read -r GAME_SOURCE GAME_ID GAME_STATE <<<"$line"
}

wait_game_state() { # container source id state ticks
    local c=$1 want_s=$2 want_id=$3 want_state=$4 ticks=${5:-100} i
    for i in $(seq 1 "$ticks"); do
        game_state_of "$c"
        if [ "$GAME_SOURCE" = "$want_s" ] && [ "$GAME_ID" = "$want_id" ] && [ "$GAME_STATE" = "$want_state" ]; then
            return 0
        fi
        sleep 0.1
    done
    fail "game state in $c did not become '$want_s $want_id $want_state' (last '$GAME_SOURCE $GAME_ID $GAME_STATE')"
}

wait_game_absent() { # container ticks
    local c=$1 ticks=${2:-100} i
    for i in $(seq 1 "$ticks"); do
        game_state_of "$c"
        if [ "$GAME_SOURCE" = "-" ] && [ "$GAME_ID" = "-" ] && [ "$GAME_STATE" = "-" ]; then
            return 0
        fi
        sleep 0.1
    done
    fail "game state in $c did not clear (last '$GAME_SOURCE $GAME_ID $GAME_STATE')"
}

game_stage_now() { # container; sets G_STAGE G_PROGRESS (or - for absent)
    local c=$1 json
    json=$(podman exec -u 0 "$c" oc-profile status --json 2>"$TMP/stderr") \
        || fail "status --json failed in $c: $(cat "$TMP/stderr")"
    printf '%s' "$json" | python3 -c '
import json,sys
d=json.load(sys.stdin)
g=d.get("game")
if g is None:
    print("- -")
else:
    st=g.get("stage")
    pr=g.get("progress")
    if st is not None:
        assert st in ("starting_client","updating_client","signing_in","syncing",
                      "installing","preparing_graphics","launching",
                      "closing_game","closing_client"), g
    if pr is not None:
        assert isinstance(pr,int) and not isinstance(pr,bool) and 0 <= pr <= 100, g
        assert st is not None, g
    print("%s %s" % (st if st is not None else "-",
                     str(pr) if pr is not None else "-"))
' > "$TMP/game-stage.out" || fail "status --json has invalid stage/progress: $json"
    read -r G_STAGE G_PROGRESS < "$TMP/game-stage.out"
}

wait_game_stage() { # container stage [ticks] [progress|-]
    local c=$1 want=$2 ticks=${3:-100} wantp=${4:-} i
    for i in $(seq 1 "$ticks"); do
        game_stage_now "$c"
        if [ "$G_STAGE" = "$want" ] && { [ -z "$wantp" ] || [ "$G_PROGRESS" = "$wantp" ]; }; then
            return 0
        fi
        sleep 0.05
    done
    fail "game stage in $c did not become '$want' (last '$G_STAGE $G_PROGRESS')"
}

wait_session() {
    local c=$1 running
    for _ in $(seq 1 150); do
        if podman exec -u 0 "$c" test -s /run/oc-ctl/session.ready 2>/dev/null \
            && podman exec -u 0 "$c" test -e /run/oc-ctl/session.pinned 2>/dev/null \
            && podman exec -u 0 "$c" test -e /run/oc-ctl/session.pidns 2>/dev/null \
            && podman exec -u 0 "$c" sh -c 'p=$(cat /run/oc-ctl/session.pid 2>/dev/null || true); [ -n "$p" ] && kill -0 "$p" 2>/dev/null' 2>/dev/null; then
            return 0
        fi
        running=$(podman inspect -f '{{.State.Running}}' "$c" 2>/dev/null || echo false)
        if [ "$running" != true ]; then
            podman logs "$c" >&2 || true
            fail "container $c exited before the session was ready"
        fi
        sleep 0.1
    done
    podman logs "$c" >&2 || true
    fail "session did not become ready in $c"
}

start_console() { # name state profiles library hostdev console_num port [api_dir] [games_dir]
    local name=$1 state=$2 profiles=$3 library=$4 hostdev=$5 num=$6 port=$7 api=${8:-}
    local games=${9:-}
    CONTAINERS+=("$name")
    local extra_mounts=()
    [ -n "$api" ] && extra_mounts+=(-v "$api:/run/oc-api:ro")
    if [ -n "$games" ]; then
        extra_mounts+=(-v "$games:/run/oc-games:ro")
        extra_mounts+=(-v "$LOCAL_META:/run/oc-games-meta:ro")
        extra_mounts+=(-v "$COMPAT_TOOLS:/run/oc-compat-tools:ro")
    fi
    podman run -d --name "$name" \
        --userns=keep-id --user 0 --security-opt no-new-privileges \
        --cap-add SYS_ADMIN --init --network=none \
        -e OC_CONSOLE="$num" -e OC_PORT="$port" -e OC_NAME="Open Console $num" \
        -e "OC_SLOT_TAG=oc-console-$num" -e "OC_SLOT_GID=$((2010 + num))" -e OC_CONTRACT=5 \
        -v "$state:/var/lib/oc-slot" \
        -v "$profiles:/run/oc-profiles" \
        -v "$HOME_A:/run/oc-profiles/a/home" \
        -v "$library:/run/oc-library:ro" \
        -v "$hostdev:/run/oc-host-dev:ro" \
        "${extra_mounts[@]}" \
        "$TEST_IMAGE" >/dev/null
    wait_session "$name"
}

nested_outside_session_script='
    sp=$(cat /run/oc-ctl/session.pid 2>/dev/null || echo 0)
    for p in /proc/[0-9]*; do
        pid=${p#/proc/}
        st=$(awk "/^State:/{print \$2; exit}" "$p/status" 2>/dev/null || true)
        [ -n "$st" ] && [ "$st" != Z ] || continue
        nested=$(awk "/^NSpid:/{n=NF} END{print (n>=3)?1:0}" "$p/status" 2>/dev/null)
        [ "$nested" = 1 ] || continue
        cur=$pid; found=0; depth=0
        while [ "$cur" -gt 1 ] 2>/dev/null; do
            if [ "$cur" = "$sp" ]; then found=1; break; fi
            ppid=$(sed "s/^.*) //" "/proc/$cur/stat" 2>/dev/null | awk "{print \$2}")
            [ -n "$ppid" ] || break
            [ "$ppid" = "$cur" ] && break
            cur=$ppid; depth=$((depth + 1))
            [ "$depth" -gt 64 ] && break
        done
        if [ "$found" = 1 ]; then continue; fi
        STRAY_PID=$pid
        STRAY_CMDS=$(tr "\000" " " < "$p/cmdline" 2>/dev/null || true)
        break
    done
'

no_profile_pids() {
    podman exec -u 0 "$1" sh -c "$nested_outside_session_script"'
        if [ -n "${STRAY_PID:-}" ]; then echo "$STRAY_PID $STRAY_CMDS"; exit 0; fi
        exit 1'
}

clean_stray() {
    podman exec -u 0 "$1" sh -c "$nested_outside_session_script"'
        for p in /proc/[0-9]*; do
            pid=${p#/proc/}
            st=$(awk "/^State:/{print \$2; exit}" "$p/status" 2>/dev/null || true)
            [ -n "$st" ] && [ "$st" != Z ] || continue
            nested=$(awk "/^NSpid:/{n=NF} END{print (n>=3)?1:0}" "$p/status" 2>/dev/null)
            [ "$nested" = 1 ] || continue
            cur=$pid; found=0; depth=0
            while [ "$cur" -gt 1 ] 2>/dev/null; do
                if [ "$cur" = "$sp" ]; then found=1; break; fi
                ppid=$(sed "s/^.*) //" "/proc/$cur/stat" 2>/dev/null | awk "{print \$2}")
                [ -n "$ppid" ] || break
                [ "$ppid" = "$cur" ] && break
                cur=$ppid; depth=$((depth + 1))
                [ "$depth" -gt 64 ] && break
            done
            if [ "$found" = 1 ]; then continue; fi
            kill -KILL "$pid" 2>/dev/null || true
        done
    ' || true
    for _ in $(seq 1 50); do no_profile_pids "$1" >/dev/null 2>&1 || return 0; sleep 0.1; done
    fail "could not clean stray nested pid namespace processes"
}

spawn_stray_pidns() {
    podman exec -u 0 "$1" sh -c 'rm -f /run/oc-ctl/stray-*.pid'
    podman exec -d -u 0 "$1" sh -c \
        'setsid unshare --mount --propagation slave --pid --fork -- sleep 300 >/dev/null 2>&1 & echo $! > /run/oc-ctl/stray-outer.pid' >/dev/null 2>&1
    for _ in $(seq 1 80); do
        if no_profile_pids "$1" >/dev/null 2>&1; then return 0; fi
        sleep 0.1
    done
    fail "stray nested pid namespace process did not appear"
}

run_killed_pick() { # container profile mode pending|ready|pinned
    local c=$1 profile=$2 mode=$3
    local cond
    case "$mode" in
        pending) cond='[ -f /run/oc-ctl/pending ] && [ ! -f /run/oc-ctl/active ]' ;;
        ready)   cond='[ -f /run/oc-ctl/pending ] && [ -f /run/oc-ctl/ready ] && [ ! -f /run/oc-ctl/pinned ] && [ ! -f /run/oc-ctl/active ]' ;;
        pinned)  cond='[ -f /run/oc-ctl/pending ] && [ -f /run/oc-ctl/pinned ] && [ ! -f /run/oc-ctl/active ]' ;;
        *) fail "bad kill-pick mode $mode" ;;
    esac
    podman exec -u 0 "$c" sh -c 'rm -f /run/oc-ctl/kill-result /run/oc-ctl/stop-watch'
    podman exec -d -u 0 "$c" sh -c "i=0; while [ \$i -lt 300000 ]; do if $cond; then p=\$(pgrep -f '^(/bin/bash )?/usr/local/bin/oc-profile pick' | head -n1); if [ -n \"\$p\" ]; then kill -KILL \"\$p\"; echo \"\$p\" > /run/oc-ctl/kill-result; exit 0; fi; fi; [ -f /run/oc-ctl/active ] && exit 1; [ -f /run/oc-ctl/stop-watch ] && exit 1; i=\$((i+1)); done; exit 1" >/dev/null 2>&1
    sleep 0.05
    podman exec -u 0 "$c" oc-profile pick "$profile" >"$TMP/p2-pick.out" 2>"$TMP/p2-pick.err" &
    local client=$!
    local killed=0
    for _ in $(seq 1 200); do
        if podman exec -u 0 "$c" test -e /run/oc-ctl/kill-result 2>/dev/null; then killed=1; break; fi
        if ! kill -0 "$client" 2>/dev/null; then break; fi
        sleep 0.02
    done
    podman exec -u 0 "$c" sh -c 'touch /run/oc-ctl/stop-watch' 2>/dev/null || true
    wait "$client" 2>/dev/null || true
    sleep 0.05
    [ "$killed" = 1 ]
}

wait_for_file() { # path message
    for _ in $(seq 1 80); do [ -e "$1" ] && return 0; sleep 0.1; done
    fail "$2 (missing $1)"
}

wait_report() { # path message
    for _ in $(seq 1 180); do
        [ -f "$1" ] && grep -q '^=== end ===$' "$1" && return 0
        sleep 0.1
    done
    fail "$2 (incomplete $1)"
}

wait_log_grep() { # file pattern message
    for _ in $(seq 1 80); do
        [ -f "$1" ] && grep -qE -- "$2" "$1" && return 0
        sleep 0.1
    done
    fail "$3 (pattern /$2/ not in $1)"
}

wait_log_grep_after() { # file start-line pattern message [ticks]
    local f=$1 from=$2 pat=$3 msg=$4 ticks=${5:-80} i out
    for i in $(seq 1 "$ticks"); do
        if [ -f "$f" ]; then
            out=$(tail -n +"$from" "$f" 2>/dev/null || true)
            if grep -qE -- "$pat" <<<"$out"; then return 0; fi
        fi
        sleep 0.1
    done
    fail "$msg (pattern /$pat/ after line $from not in $f)"
}

lib_snapshot() {
    (cd "$1" && find . -mindepth 0 -printf '%y %m %s %T@ %p -> %l\n' | LC_ALL=C sort \
        && find . -type f -exec sha256sum {} + | LC_ALL=C sort -k2)
}

layer_snapshot() { # directory: tree, contents and xattrs
    (cd "$1" && find . -mindepth 0 -printf '%y %m %s %T@ %p -> %l\n' | LC_ALL=C sort \
        && find . -type f -exec sha256sum {} + | LC_ALL=C sort -k2 \
        && getfattr --absolute-names -R -d -m - "$1" 2>/dev/null | LC_ALL=C sort)
}

gen_file() { # path pattern size
    yes "$2" 2>/dev/null | head -c "$3" > "$1" || true
}

in_session() { # container shell-command
    local c=$1 cmd=$2
    podman exec -u 0 "$c" sh -c '
        cmd=$1
        if [ -e /run/oc-ctl/session.pidns ]; then
            exec nsenter --mount=/run/oc-ctl/session.mnt --pid=/run/oc-ctl/session.pidns -- \
                setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs -- sh -c "$cmd"
        else
            exec nsenter --mount=/run/oc-ctl/session.mnt -- \
                setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs -- sh -c "$cmd"
        fi
    ' sh "$cmd"
}

API_PID=""
start_api_server() { # socket reply
    local sock=$1 reply=$2
    rm -f -- "$sock"
    python3 "$TMP/api-server.py" "$sock" "$reply" >/dev/null 2>&1 &
    API_PID=$!
    EXTRA_PIDS+=("$API_PID")
    for _ in $(seq 1 80); do [ -S "$sock" ] && return 0; sleep 0.05; done
    fail "API test server did not create $sock"
}
stop_api_server() { # socket
    if [ -n "${API_PID:-}" ]; then
        kill "$API_PID" 2>/dev/null || true
        wait "$API_PID" 2>/dev/null || true
        API_PID=""
    fi
    rm -f -- "$1"
}

# --- fixture: fake library, fake profiles, fake host /dev ------------------
cat > "$TMP/api-server.py" <<'PY'
import os, socket, sys
path, reply = sys.argv[1], sys.argv[2].encode()
try:
    os.unlink(path)
except FileNotFoundError:
    pass
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(path)
os.chmod(path, 0o666)
s.listen(16)
while True:
    c, _ = s.accept()
    try:
        c.sendall(reply)
    finally:
        c.close()
PY
STATE1="$TMP/state1"
STATE2="$TMP/state2"
PROFILES="$TMP/profiles"
HOME_A="$TMP/Steam Account A/home dir"
LIB="$TMP/library"
HOSTDEV="$TMP/hostdev"
COMPAT_TOOLS="$TMP/compat-tools"
LOCAL_META="$TMP/local-games-meta"
mkdir -p "$STATE1" "$STATE2" "$HOSTDEV/input" "$LOCAL_META" \
    "$COMPAT_TOOLS/GE-Proton11-14"
STATE1_META=$(stat -c '%u:%g %a' "$STATE1")
STATE2_META=$(stat -c '%u:%g %a' "$STATE2")
WEIRD_NL=$'\n' 
printf 'HOST-DEV-SENTINEL\n' > "$HOSTDEV/SENTINEL"

# T9 stand-in Proton tool (compatibilitytools.d), host-side fake only.
cat > "$COMPAT_TOOLS/GE-Proton11-14/toolmanifest.vdf" <<'EOF'
"manifest"
{
  "version" "2"
  "commandline" "/proton %verb%"
  "require_tool_appid" "4183110"
}
EOF
cat > "$COMPAT_TOOLS/GE-Proton11-14/proton" <<'EOF'
#!/bin/bash
set -u
log="$HOME/.oc-test/local-proton.log"
mkdir -p "$HOME/.oc-test"
{
    printf 'invoke'
    for a in "$@"; do printf ' %s' "$a"; done
    printf '\n'
    printf 'uid=%s\n' "$(id -u)"
    printf 'HOME=%s\n' "$HOME"
    printf 'DATA=%s\n' "${STEAM_COMPAT_DATA_PATH:-}"
    printf 'MOUNTS=%s\n' "${STEAM_COMPAT_MOUNTS:-}"
    printf 'LIB=%s\n' "${STEAM_COMPAT_LIBRARY_PATHS:-}"
    printf 'INSTALL=%s\n' "${STEAM_COMPAT_INSTALL_PATH:-}"
    printf 'TOOLS=%s\n' "${STEAM_COMPAT_TOOL_PATHS:-}"
    printf 'PV=%s\n' "${PRESSURE_VESSEL_VARIABLE_DIR:-}"
    printf 'WINEDLLOVERRIDES=%s\n' "${WINEDLLOVERRIDES-}"
} >> "$log"
[ "${1:-}" = "run" ] || { printf 'bad verb\n' >&2; exit 2; }
shift
exe=${1:-}
[ -n "$exe" ] || exit 2
shift
[ -f "$exe" ] || { printf 'missing exe %s\n' "$exe" >&2; exit 3; }
game_dir=${exe%/*}
game=${game_dir##*/}
cd "$game_dir" || exit 4
if [ -f "$HOME/.oc-test/local-fail" ]; then
    printf 'simulated proton failure\n' >&2
    exit 5
fi
if [ -f "$HOME/.oc-test/local-detach" ]; then
    ( exec -a /home/player/.local/share/Steam/ubuntu12_64/steamwebhelper setsid sleep 60 ) &
    sleep 0.3
    exit 5
fi
# Persistent Wine service helper in the same session: it must never keep the
# game running after the game's own processes end.
( exec -a 'C:\windows\system32\winedevice.exe' sleep 300 ) &
{
    printf 'args'
    for a in "$@"; do printf ' %s' "$a"; done
    printf '\n'
} >> "$log"
scr="$HOME/.oc-test/local-game-script"
if [ -x "$scr" ]; then
    ( exec -a "Z:\\games\\$game\\${exe##*/}" bash "$scr" "$@" ) &
else
    ( exec -a "Z:\\games\\$game\\${exe##*/}" sleep 300 ) &
fi
exit 0
EOF
chmod 0755 "$COMPAT_TOOLS/GE-Proton11-14/proton"

mkdir -p "$LIB/common/FakeGame" "$LIB/common/Steamworks Shared" \
    "$LIB/compatdata/100/pfx/drive_c/users/steamuser/Saved Games/fake" \
    "$LIB/shadercache/100" "$LIB/downloading/100" "$LIB/temp/tmpdir" \
    "$LIB/workshop/content/100" "$LIB/sourcemods"
printf 'PC-DOWNLOAD-LEAK\n' > "$LIB/downloading/100/partial.bin"
printf 'PC-TEMP-LEAK\n' > "$LIB/temp/tmpdir/tmpfile"
printf 'PC-WORKSHOP-LEAK\n' > "$LIB/workshop/content/100/item.bin"
printf 'PC-SOURCEMOD-LEAK\n' > "$LIB/sourcemods/mod.vdf"
printf '%s\n' '"libraryfolders"' '{' '	"0"' '	{' '		"path"		"/library"' '	}' '}' > "$LIB/libraryfolders.vdf"
cat > "$LIB/appmanifest_100.acf" <<'EOF'
"AppState"
{
	"appid"		"100"
	"name"		"FakeGame"
	"StateFlags"	"4"
	"buildid"	"1"
	"BytesToDownload"	"1048576"
}
EOF
cat > "$LIB/appmanifest_200.acf" <<'EOF'
"AppState"
{
	"appid"		"200"
	"name"		"OtherGame"
	"StateFlags"	"4"
	"buildid"	"1"
}
EOF
cat > "$LIB/appmanifest_228980.acf" <<'EOF'
"AppState"
{
	"appid"		"228980"
	"name"		"Steamworks Common Redistributables"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"Steamworks Shared"
}
EOF
cat > "$LIB/appmanifest_111111.acf" <<'EOF'
"AppState"
{
	"appid"		"111111"
	"name"		"Proton 11.0"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"Proton 11.0"
}
EOF
cat > "$LIB/appmanifest_222222.acf" <<'EOF'
"AppState"
{
	"appid"		"222222"
	"name"		"Steam Linux Runtime 4.0"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"SteamLinuxRuntime_4"
}
EOF
cat > "$LIB/appmanifest_4183110.acf" <<'EOF'
"AppState"
{
	"appid"		"4183110"
	"name"		"Steam Linux Runtime 4.0"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"SteamLinuxRuntime_4"
}
EOF
cat > "$LIB/appmanifest_333333.acf" <<'EOF'
"AppState"
{
	"appid"		"333333"
	"name"		"Proton Game"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"Proton Game"
}
EOF
mkdir -p "$LIB/common/Proton 11.0" "$LIB/common/SteamLinuxRuntime_4/steamrt4_platform/files" "$LIB/common/Proton Game"
printf 'proton tool manifest\n' > "$LIB/common/Proton 11.0/toolmanifest.vdf"
printf 'slr tool manifest\n' > "$LIB/common/SteamLinuxRuntime_4/toolmanifest.vdf"
cat > "$LIB/common/SteamLinuxRuntime_4/_v2-entry-point" <<'EOF'
#!/bin/bash
set -u
mkdir -p "$HOME/.oc-test"
{
    printf 'runtime'
    for a in "$@"; do printf ' %s' "$a"; done
    printf '\n'
} >> "$HOME/.oc-test/local-runtime.log"
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
[ $# -gt 0 ] && shift
exec "$@"
EOF
chmod 0755 "$LIB/common/SteamLinuxRuntime_4/_v2-entry-point"
printf 'runtime ref\n' > "$LIB/common/SteamLinuxRuntime_4/steamrt4_platform/files/.ref"
printf 'game data\n' > "$LIB/common/Proton Game/game.dat"
gen_file "$LIB/common/FakeGame/game.bin" 'FAKE-GAME-BUILD-1' 1048576
printf 'a file Steam removes while updating\n' > "$LIB/common/FakeGame/obsolete.txt"
printf 'tool data\n' > "$LIB/common/Steamworks Shared/tool.dat"
# P4: a directory whose name contains a newline followed by another profile's
# path, with a file to white out inside it.
mkdir -p "$LIB/common/Steamworks Shared/$WEIRD_NL/run/oc-profiles/b/home/victim"
printf 'weird lower\n' > "$LIB/common/Steamworks Shared/$WEIRD_NL/run/oc-profiles/b/home/victim/target"
printf 'save from the desktop\n' > "$LIB/compatdata/100/pfx/drive_c/users/steamuser/Saved Games/fake/save.dat"
printf 'cache from the desktop\n' > "$LIB/shadercache/100/pipe_cache.db"

for p in a b; do
    mkdir -p "$PROFILES/$p/home" "$PROFILES/$p/lib-upper" "$PROFILES/$p/lib-work"
    printf 'profile %s\n' "$p" > "$PROFILES/$p/home/IDENTITY"
done
mkdir -p "$HOME_A"
printf 'profile a\n' > "$HOME_A/IDENTITY"
printf 'SECRET-B-PROFILE\n' > "$PROFILES/b/home/SECRET"
mkdir -p "$PROFILES/b/home/victim"
printf 'VICTIM-B-TARGET\n' > "$PROFILES/b/home/victim/target"
: > "$PROFILES/a/.steamapps-v2"
mkdir -p "$PROFILES/a/lib-upper/compatdata/100/pfx" \
    "$PROFILES/a/lib-upper/shadercache/100"
printf 'profile seed\n' > "$PROFILES/a/lib-upper/compatdata/100/pfx/profile-seed.dat"
printf 'profile cache seed\n' > "$PROFILES/a/lib-upper/shadercache/100/profile-seed-cache.dat"
printf 'stale appmanifest 100\n' > "$PROFILES/a/lib-upper/appmanifest_100.acf"
printf 'stale appmanifest 999\n' > "$PROFILES/a/lib-upper/appmanifest_999.acf"
# Legacy lib-upper from the old full-PC-lower layout must fail closed.
mkdir -p "$PROFILES/legacy/home" "$PROFILES/legacy/lib-upper/compatdata/100/pfx" \
    "$PROFILES/legacy/lib-upper/shadercache/100" "$PROFILES/legacy/lib-work"
printf 'profile legacy\n' > "$PROFILES/legacy/home/IDENTITY"
printf 'old PC-derived save\n' > "$PROFILES/legacy/lib-upper/compatdata/100/pfx/old-pc-save.dat"
printf 'old PC-derived cache\n' > "$PROFILES/legacy/lib-upper/shadercache/100/old-pc-cache.dat"
# Profile whose overlay is rejected by the kernel: workdir inside upperdir.
mkdir -p "$PROFILES/bad/home" "$PROFILES/bad/lib-upper/work"
: > "$PROFILES/bad/.steamapps-v2"
ln -s lib-upper/work "$PROFILES/bad/lib-work"
for p in w s s2 a_b m; do
    mkdir -p "$PROFILES/$p/home" "$PROFILES/$p/lib-upper" "$PROFILES/$p/lib-work"
    printf 'profile %s\n' "$p" > "$PROFILES/$p/home/IDENTITY"
done
# w and s exercise cleanup/refusal in the private-lower layout, so they carry
# the marker; an unmarked non-empty layer is legacy and refused untouched.
: > "$PROFILES/w/.steamapps-v2"
for p in cs sh ls; do
    mkdir -p "$PROFILES/$p/home" "$PROFILES/$p/lib-upper" "$PROFILES/$p/lib-work"
    printf 'profile %s\n' "$p" > "$PROFILES/$p/home/IDENTITY"
done
for p in cs sh ls; do : > "$PROFILES/$p/.steamapps-v2"; done
ln -s /etc "$PROFILES/cs/lib-upper/compatdata"
ln -s /etc "$PROFILES/sh/lib-upper/shadercache"
ln -s /etc "$PROFILES/ls/lib-upper/compatdata"
# D7 symlink components in lib-upper and lib-work.
mkdir -p "$PROFILES/s/lib-upper/common"
: > "$PROFILES/s/.steamapps-v2"
ln -s ../../../b/home "$PROFILES/s/lib-upper/common/Steamworks Shared"
mkdir -p "$PROFILES/s2/lib-work"
ln -s ../../../b/home "$PROFILES/s2/lib-work/main"

LIB_BEFORE=$(lib_snapshot "$LIB")

# --- image ----------------------------------------------------------------
# Always rebuild the product image so tests never run stale product code.
OLD_PRODUCT_ID=$(podman image inspect -f '{{.Id}}' "$PRODUCT_IMAGE" 2>/dev/null || true)
podman build -t "$PRODUCT_IMAGE" -f "$DIR/Containerfile" "$DIR/../.." >/dev/null
NEW_PRODUCT_ID=$(podman image inspect -f '{{.Id}}' "$PRODUCT_IMAGE" 2>/dev/null || true)
if [ -n "$OLD_PRODUCT_ID" ] && [ "$OLD_PRODUCT_ID" != "$NEW_PRODUCT_ID" ]; then
    if [ -z "$(podman image inspect -f '{{if .RepoTags}}{{.RepoTags}}{{end}}' "$OLD_PRODUCT_ID" 2>/dev/null || true)" ]; then
        podman rmi "$OLD_PRODUCT_ID" >/dev/null 2>&1 || true
    fi
fi
podman build -q --build-arg "PRODUCT_IMAGE=$PRODUCT_IMAGE" -t "$TEST_IMAGE" -f "$DIR/test/Containerfile" "$DIR" >/dev/null
if ! podman run --rm --entrypoint /bin/sh "$TEST_IMAGE" -c '[ ! -s /etc/machine-id ]' >/dev/null 2>&1; then
    fail "machine-id must not be baked into the image"
fi
pass "test image built (session + Steam stand-ins only)"
cat > "$TMP/game-api.py" <<'GAMEPY'
import os, socket, sys
path, log = sys.argv[1], sys.argv[2]
try:
    os.unlink(path)
except FileNotFoundError:
    pass
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(path)
os.chmod(path, 0o666)
s.listen(16)
while True:
    c, _ = s.accept()
    data = b""
    try:
        while b"\r\n\r\n" not in data:
            chunk = c.recv(4096)
            if not chunk:
                break
            data += chunk
        head, _, rest = data.partition(b"\r\n\r\n")
        length = 0
        for line in head.split(b"\r\n"):
            if line.lower().startswith(b"content-length:"):
                length = int(line.split(b":", 1)[1].strip())
        while len(rest) < length:
            chunk = c.recv(4096)
            if not chunk:
                break
            rest += chunk
        with open(log, "ab") as f:
            f.write(rest[:length] + b"\n")
            f.flush()
        body = b'{"ok":true,"changed":true}'
        c.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: "
                  + str(len(body)).encode() + b"\r\nConnection: close\r\n\r\n" + body)
    finally:
        c.close()
GAMEPY

if [ -z "${OC_TEST_ONLY_T6B2:-}" ] && [ -z "${OC_TEST_ONLY_T11:-}" ] && [ -z "${OC_TEST_ONLY_L126:-}" ]; then

# --- W4: a Steam tool's manifest and its files always come from one side ---
W4_C="${PREFIX}-w4"
W4_LIB="$TMP/w4lib"
W4_PROFILES="$TMP/w4profiles"
W4_STATE="$TMP/w4state"
mkdir -p "$W4_LIB/common/FakeGame" "$W4_LIB/common/Proton 11.0/files" \
    "$W4_LIB/common/Steamworks Shared" "$W4_LIB/common/SteamLinuxRuntime_4/files" \
    "$W4_LIB/compatdata/100/pfx/drive_c/users/steamuser/Saved Games" \
    "$W4_LIB/shadercache/100" "$W4_LIB/downloading/100" "$W4_LIB/temp" \
    "$W4_LIB/workshop" "$W4_LIB/sourcemods" "$W4_PROFILES" "$W4_STATE"
printf 'w4 game data\n' > "$W4_LIB/common/FakeGame/game.bin"
printf 'w4 save\n' > "$W4_LIB/compatdata/100/pfx/drive_c/users/steamuser/Saved Games/save.dat"
printf 'w4 cache\n' > "$W4_LIB/shadercache/100/cache.dat"
printf 'proton tool manifest\n' > "$W4_LIB/common/Proton 11.0/toolmanifest.vdf"
printf 'pc-tool-v1' > "$W4_LIB/common/Proton 11.0/files/lib.so"
printf 'pc-extra' > "$W4_LIB/common/Proton 11.0/files/extra.dat"
printf 'shared-v1' > "$W4_LIB/common/Steamworks Shared/tool.dat"
printf 'slr tool manifest\n' > "$W4_LIB/common/SteamLinuxRuntime_4/toolmanifest.vdf"
printf 'ref-v1' > "$W4_LIB/common/SteamLinuxRuntime_4/files/.ref"
printf '"libraryfolders"\n{\n\t"0"\n\t{\n\t\t"path"\t\t"/library"\n\t}\n}\n' > "$W4_LIB/libraryfolders.vdf"
w4_manifest() { # path appid name dir build flags target depot manifest ...
    local path=$1 appid=$2 name=$3 dir=$4 build=$5 flags=$6 target=$7
    shift 7
    {
        printf '"AppState"\n{\n'
        printf '\t"appid"\t\t"%s"\n' "$appid"
        printf '\t"name"\t\t"%s"\n' "$name"
        printf '\t"StateFlags"\t\t"%s"\n' "$flags"
        printf '\t"installdir"\t\t"%s"\n' "$dir"
        printf '\t"buildid"\t\t"%s"\n' "$build"
        printf '\t"TargetBuildID"\t\t"%s"\n' "$target"
        printf '\t"LastUpdated"\t\t"1700000000"\n'
        printf '\t"SizeOnDisk"\t\t"1234"\n'
        printf '\t"InstalledDepots"\n\t{\n'
        while [ "$#" -ge 2 ]; do
            printf '\t\t"%s"\n\t\t{\n\t\t\t"manifest"\t\t"%s"\n\t\t\t"size"\t\t"123"\n\t\t}\n' "$1" "$2"
            shift 2
        done
        printf '\t}\n}\n'
    } > "$path"
}
w4_manifest "$W4_LIB/appmanifest_100.acf" 100 "FakeGame" "FakeGame" 1 4 1
w4_manifest "$W4_LIB/appmanifest_111111.acf" 111111 "Proton 11.0" "Proton 11.0" 100 4 100 1111111 500 1111112 501
w4_manifest "$W4_LIB/appmanifest_228980.acf" 228980 "Steamworks Common Redistributables" "Steamworks Shared" 10 4 10 228983 800
w4_manifest "$W4_LIB/appmanifest_222222.acf" 222222 "Steam Linux Runtime 4.0" "SteamLinuxRuntime_4" 20 4 20 222223 900
# Hostile odd installdirs in the PC library must be ignored, never used as paths.
w4_manifest "$W4_LIB/appmanifest_444444.acf" 444444 "Proton 12.0" "../w4-escape" 30 4 30 444445 100
w4_manifest "$W4_LIB/appmanifest_444445.acf" 444445 "Steam Linux Runtime 5.0" "." 31 4 31 444446 101
mkdir -p "$W4_PROFILES/old" "$W4_PROFILES/a" "$W4_PROFILES/b"
for p in w1 a b old killed hostile symtool crash; do
    if [ "$p" != old ]; then
        mkdir -p "$W4_PROFILES/$p/home" "$W4_PROFILES/$p/lib-upper" "$W4_PROFILES/$p/lib-work"
        printf 'profile %s\n' "$p" > "$W4_PROFILES/$p/home/IDENTITY"
        : > "$W4_PROFILES/$p/.steamapps-v2"
    fi
done
mkdir -p "$W4_PROFILES/old/home" "$W4_PROFILES/old/lib-upper" "$W4_PROFILES/old/lib-work"
printf 'profile old\n' > "$W4_PROFILES/old/home/IDENTITY"
: > "$W4_PROFILES/old/.steamapps-v2"
printf 'W4-VICTIM-DATA\n' > "$W4_PROFILES/old/home/VICTIM"
cat > "$TMP/w4-view.sh" <<'VIEW'
m=/library/steamapps/appmanifest_111111.acf
printf 'buildid=%s\n' "$(awk -F'"' '$2=="buildid"{print $4; exit}' "$m" 2>/dev/null || true)"
printf 'flags=%s\n' "$(awk -F'"' '$2=="StateFlags"{print $4; exit}' "$m" 2>/dev/null || true)"
printf 'target=%s\n' "$(awk -F'"' '$2=="TargetBuildID"{print $4; exit}' "$m" 2>/dev/null || true)"
printf 'file=%s\n' "$(cat '/library/steamapps/common/Proton 11.0/files/lib.so' 2>/dev/null || true)"
printf 'shared=%s\n' "$(cat '/library/steamapps/common/Steamworks Shared/tool.dat' 2>/dev/null || true)"
VIEW
w4_view() { # active container
    podman exec -i -u 0 "$1" sh -c '
        exec nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- \
            setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
            --bounding-set=-all --no-new-privs -- sh -s
    ' < "$TMP/w4-view.sh"
}
w4_update() { # profile build flags target depot-manifest file-content
    local p=$1 build=$2 flags=$3 target=$4 dm=$5 content=$6
    local d="$W4_PROFILES/$p/lib-upper"
    mkdir -p "$d/common/Proton 11.0/files" "$d/downloading/111111"
    printf '%s' "$content" > "$d/common/Proton 11.0/files/lib.so"
    printf 'profile-extra-%s' "$p" > "$d/common/Proton 11.0/profile-only.txt"
    printf 'partial' > "$d/downloading/111111/part.bin"
    w4_manifest "$d/appmanifest_111111.acf" 111111 "Proton 11.0" "Proton 11.0" "$build" "$flags" "$target" 1111111 "$dm"
}
start_w4_console() {
    CONTAINERS+=("$W4_C")
    podman run -d --name "$W4_C" \
        --userns=keep-id --user 0 --security-opt no-new-privileges \
        --cap-add SYS_ADMIN --init --network=none \
        -e OC_CONSOLE=8 -e OC_PORT=29789 -e OC_NAME="Open Console 8" \
        -e OC_SLOT_TAG=oc-console-8 -e OC_SLOT_GID=2018 -e OC_CONTRACT=5 \
        -v "$W4_STATE:/var/lib/oc-slot" \
        -v "$W4_PROFILES:/run/oc-profiles" \
        -v "$W4_LIB:/run/oc-library:ro" \
        -v "$HOSTDEV:/run/oc-host-dev:ro" \
        "$TEST_IMAGE" >/dev/null
    wait_session "$W4_C"
}
start_w4_console

# Fresh pick records the PC's tool version and exposes the PC view.
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=100$' "W4 fresh pick did not show the PC tool manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v1$' "W4 fresh pick did not show the PC tool files"
run_ok "$W4_C" oc-profile stop --timeout 5

# Profile-side tool update (files + matching profile manifest): the next pick
# must keep the profile manifest with the profile files, never show the old PC
# manifest over the new files (the W4 corrupt-content failure).
w4_update w1 101 4 101 600 profile-v2
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=101$' "W4: old PC manifest shown over profile-updated tool files"
assert_grep "$W4_VIEW" '^file=profile-v2$' "W4: profile tool files lost after pick"
[ -f "$W4_PROFILES/w1/.tool-state/111111.rec" ] || fail "W4 image did not record the PC tool version on first overlay use"
run_ok "$W4_C" oc-profile stop --timeout 5
# Kept together across picks.
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=101$' "W4: kept profile tool manifest changed on a later pick"
assert_grep "$W4_VIEW" '^file=profile-v2$' "W4: kept profile tool files changed on a later pick"
run_ok "$W4_C" oc-profile stop --timeout 5
# X3: real Steam writes TargetBuildID "0" for a fully installed app with
# nothing pending; it means the same as absent, so a valid profile manifest
# with TargetBuildID 0 stays together with its files.
w4_manifest "$W4_PROFILES/w1/lib-upper/appmanifest_111111.acf" 111111 "Proton 11.0" "Proton 11.0" 101 4 0 1111111 600
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=101$' "X3: TargetBuildID 0 profile manifest was dropped as half-done"
assert_grep "$W4_VIEW" '^target=0$' "X3: TargetBuildID 0 profile manifest value changed"
assert_grep "$W4_VIEW" '^file=profile-v2$' "X3: TargetBuildID 0 profile tool files were dropped"
run_ok "$W4_C" oc-profile stop --timeout 5
pass "X3: TargetBuildID 0 means no pending update in a profile manifest"
# PC rewrites StateFlags/TargetBuildID/timestamps of the same installed build:
# those fields are ignored, so the profile copy stays together.
w4_manifest "$W4_LIB/appmanifest_111111.acf" 111111 "Proton 11.0" "Proton 11.0" 100 6 999 1111111 500 1111112 501
touch "$W4_LIB/appmanifest_111111.acf"
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=101$' "W4: PC rewrite of StateFlags/TargetBuildID dropped the kept profile copy"
assert_grep "$W4_VIEW" '^file=profile-v2$' "W4: kept profile files lost after PC manifest rewrite"
# PC updates the tool while the profile is active, then it is released.
w4_manifest "$W4_LIB/appmanifest_111111.acf" 111111 "Proton 11.0" "Proton 11.0" 102 4 102 1111111 700 1111112 701
printf 'pc-tool-v2' > "$W4_LIB/common/Proton 11.0/files/lib.so"
W4_LIB_V2=$(lib_snapshot "$W4_LIB")
run_ok "$W4_C" oc-profile stop --timeout 5
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: PC tool update did not replace the profile manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: PC tool update did not replace the profile files"
[ ! -e "$W4_PROFILES/w1/lib-upper/common/Proton 11.0/profile-only.txt" ] \
    || fail "W4: old profile tool copy survived a PC tool update"
[ ! -e "$W4_PROFILES/w1/lib-upper/downloading/111111" ] \
    || fail "W4: old downloading/<appid> leftovers survived a PC tool update"
assert_grep "$(cat "$W4_PROFILES/w1/.tool-state/111111.rec" 2>/dev/null || true)" '^buildid 102$' "W4: record not updated after PC tool update"
run_ok "$W4_C" oc-profile stop --timeout 5
# Half-done update (StateFlags 6, and then 2): drop both sides and start from PC.
w4_update w1 103 6 104 601 half-a
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: half-done profile update (flags 6) kept its manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: half-done profile update (flags 6) kept its files"
[ ! -e "$W4_PROFILES/w1/lib-upper/common/Proton 11.0/profile-only.txt" ] \
    || fail "W4: half-done profile tool copy (flags 6) survived"
[ ! -e "$W4_PROFILES/w1/lib-upper/downloading/111111" ] \
    || fail "W4: half-done downloading/<appid> leftovers survived"
run_ok "$W4_C" oc-profile stop --timeout 5
w4_update w1 105 2 105 602 half-b
run_ok "$W4_C" oc-profile pick w1
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: half-done profile update (flags 2) kept its manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: half-done profile update (flags 2) kept its files"
run_ok "$W4_C" oc-profile stop --timeout 5
# Console killed while a tool update was half-done: next pick drops it.
run_ok "$W4_C" oc-profile pick killed
w4_update killed 108 2 108 603 killed-half
podman kill -s KILL "$W4_C" >/dev/null 2>&1 || true
for _ in $(seq 1 80); do
    [ "$(podman inspect -f '{{.State.Running}}' "$W4_C" 2>/dev/null || echo false)" = "false" ] && break
    sleep 0.1
done
podman start "$W4_C" >/dev/null
wait_session "$W4_C"
run_ok "$W4_C" oc-profile pick killed
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: killed-during-update profile kept an old manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: killed-during-update profile kept half-written files"
[ ! -e "$W4_PROFILES/killed/lib-upper/common/Proton 11.0/profile-only.txt" ] \
    || fail "W4: killed-during-update profile copy survived"
run_ok "$W4_C" oc-profile stop --timeout 5
pass "W4: profile tool copy/manifest kept together across picks and dropped on PC update or half-done update (including a killed console)"

# An existing profile without a record (today's state) is dropped once; games,
# saves and caches are untouched byte for byte.
P_OLD="$W4_PROFILES/old"
mkdir -p "$P_OLD/lib-upper/common/Proton 11.0/files" \
    "$P_OLD/lib-upper/common/FakeGame" "$P_OLD/lib-upper/compatdata/100/pfx" \
    "$P_OLD/lib-upper/shadercache/100" "$P_OLD/lib-upper/downloading/111111"
printf 'old-profile-copy' > "$P_OLD/lib-upper/common/Proton 11.0/files/lib.so"
printf 'old-profile-marker' > "$P_OLD/lib-upper/common/Proton 11.0/profile-only.txt"
printf 'keep-save' > "$P_OLD/lib-upper/compatdata/100/pfx/save.dat"
printf 'keep-cache' > "$P_OLD/lib-upper/shadercache/100/cache.dat"
printf 'keep-game-copy' > "$P_OLD/lib-upper/common/FakeGame/game-marker.bin"
printf 'old-download' > "$P_OLD/lib-upper/downloading/111111/part.bin"
w4_manifest "$P_OLD/lib-upper/appmanifest_111111.acf" 111111 "Proton 11.0" "Proton 11.0" 199 4 199 1111111 699
gen_file "$P_OLD/lib-upper/common/Proton 11.0/big.bin" 'Z' 33554432
W4_OLD_SAVE=$(sha256sum "$P_OLD/lib-upper/compatdata/100/pfx/save.dat")
W4_OLD_CACHE=$(sha256sum "$P_OLD/lib-upper/shadercache/100/cache.dat")
W4_OLD_GAME=$(sha256sum "$P_OLD/lib-upper/common/FakeGame/game-marker.bin")
W4_T0=$(date +%s)
run_ok "$W4_C" oc-profile pick old
W4_T1=$(date +%s)
[ $((W4_T1 - W4_T0)) -le 5 ] || fail "W4: pick blocked on deleting the dropped profile tool copy (${W4_T0}-${W4_T1}s)"
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: profile without a record was not dropped to the PC manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: profile without a record was not dropped to the PC files"
[ ! -e "$P_OLD/lib-upper/common/Proton 11.0/profile-only.txt" ] || fail "W4: old profile tool copy not dropped"
[ ! -e "$P_OLD/lib-upper/downloading/111111" ] || fail "W4: old profile downloading leftovers not dropped"
[ -f "$P_OLD/.tool-state/111111.rec" ] || fail "W4: no record after dropping a legacy profile tool copy"
assert_eq "$(sha256sum "$P_OLD/lib-upper/compatdata/100/pfx/save.dat")" "$W4_OLD_SAVE" "W4: save changed when dropping a tool"
assert_eq "$(sha256sum "$P_OLD/lib-upper/shadercache/100/cache.dat")" "$W4_OLD_CACHE" "W4: shadercache changed when dropping a tool"
assert_eq "$(sha256sum "$P_OLD/lib-upper/common/FakeGame/game-marker.bin")" "$W4_OLD_GAME" "W4: game file changed when dropping a tool"
assert_eq "$(cat "$P_OLD/lib-upper/appmanifest_100.acf" 2>/dev/null || echo missing)" "missing" "W4: PC game manifest copy not removed"
run_ok "$W4_C" oc-profile stop --timeout 5
# Dropped once: a later valid profile update on the same profile is kept.
w4_update old 106 4 106 604 old-kept
run_ok "$W4_C" oc-profile pick old
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=106$' "W4: legacy profile was dropped again after its record existed"
assert_grep "$W4_VIEW" '^file=old-kept$' "W4: kept profile files missing after legacy drop"
run_ok "$W4_C" oc-profile stop --timeout 5
pass "W4: profile without a record dropped once to the PC side; games, saves and caches untouched"

# Interrupted cleanup and stale trash: record unlinked before the moves, trash
# leftovers cleaned on the next pick; hostile entries moved/refused safely.
mkdir -p "$W4_PROFILES/crash/home" "$W4_PROFILES/crash/lib-upper" "$W4_PROFILES/crash/lib-work"
printf 'profile crash\n' > "$W4_PROFILES/crash/home/IDENTITY"
: > "$W4_PROFILES/crash/.steamapps-v2"
run_ok "$W4_C" oc-profile pick crash
w4_update crash 107 4 107 605 crash-pre
run_ok "$W4_C" oc-profile stop --timeout 5
run_ok "$W4_C" oc-profile pick crash
[ -f "$W4_PROFILES/crash/.tool-state/111111.rec" ] || fail "W4: crash profile missing record"
run_ok "$W4_C" oc-profile stop --timeout 5
# Crash after record unlink, before moving anything: next pick must drop both.
rm -f "$W4_PROFILES/crash/.tool-state/111111.rec"
mkdir -p "$W4_PROFILES/crash/.tool-trash/leftover-bundle"
mkfifo "$W4_PROFILES/crash/.tool-trash/leftover-bundle/fifo"
ln -s /run/oc-profiles/old/home/VICTIM "$W4_PROFILES/crash/.tool-trash/leftover-bundle/link"
printf 'leftover' > "$W4_PROFILES/crash/.tool-trash/leftover-bundle/file"
W4_VICTIM_BEFORE=$(sha256sum "$W4_PROFILES/old/home/VICTIM")
run_ok "$W4_C" oc-profile pick crash
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: interrupted cleanup did not drop the profile manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: interrupted cleanup did not drop the profile copy"
[ ! -e "$W4_PROFILES/crash/lib-upper/common/Proton 11.0/profile-only.txt" ] \
    || fail "W4: interrupted cleanup left the old tool copy"
for _ in $(seq 1 80); do
    [ ! -e "$W4_PROFILES/crash/.tool-trash/leftover-bundle" ] && break
    sleep 0.05
done
[ ! -e "$W4_PROFILES/crash/.tool-trash/leftover-bundle" ] || fail "W4: trash leftover was not cleaned on the next pick"
assert_eq "$(sha256sum "$W4_PROFILES/old/home/VICTIM")" "$W4_VICTIM_BEFORE" "W4: trash cleanup followed a symlink"
run_ok "$W4_C" oc-profile stop --timeout 5
# Hostile tool copy/FIFO/symlink/whiteout and profile manifest symlink/FIFO.
mkdir -p "$W4_PROFILES/hostile/home" "$W4_PROFILES/hostile/lib-work" \
    "$W4_PROFILES/hostile/lib-upper/common/Proton 11.0/files" \
    "$W4_PROFILES/hostile/lib-upper/downloading/111111"
printf 'profile hostile\n' > "$W4_PROFILES/hostile/home/IDENTITY"
: > "$W4_PROFILES/hostile/.steamapps-v2"
printf 'hostile-old' > "$W4_PROFILES/hostile/lib-upper/common/Proton 11.0/files/lib.so"
ln -s /run/oc-profiles/old/home/VICTIM "$W4_PROFILES/hostile/lib-upper/common/Proton 11.0/files/link"
mkfifo "$W4_PROFILES/hostile/lib-upper/common/Proton 11.0/files/fifo"
mkfifo "$W4_PROFILES/hostile/lib-upper/appmanifest_111111.acf"
ln -s /run/oc-profiles/old/home/VICTIM "$W4_PROFILES/hostile/lib-upper/appmanifest_777.acf"
podman exec -u 0 "$W4_C" sh -euc '
    mkdir -p /run/oc-profiles/hostile/lib-upper/common/Proton 11.0/files
    mknod "/run/oc-profiles/hostile/lib-upper/common/Proton 11.0/files/whiteout" c 0 0
'
run_ok "$W4_C" oc-profile pick hostile
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "W4: hostile profile not dropped to PC manifest"
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "W4: hostile profile not dropped to PC files"
[ ! -e "$W4_PROFILES/hostile/lib-upper/common/Proton 11.0/files/lib.so" ] || fail "W4: hostile tool copy still present"
[ ! -e "$W4_PROFILES/hostile/lib-upper/common/Proton 11.0/files/fifo" ] || fail "W4: hostile FIFO still present"
assert_eq "$(sha256sum "$W4_PROFILES/old/home/VICTIM")" "$W4_VICTIM_BEFORE" "W4: hostile cleanup followed a symlink"
run_ok "$W4_C" oc-profile stop --timeout 5
# A symlink tool directory is refused fail-closed (as before).
mkdir -p "$W4_PROFILES/symtool/home" "$W4_PROFILES/symtool/lib-upper/common" "$W4_PROFILES/symtool/lib-work"
printf 'profile symtool\n' > "$W4_PROFILES/symtool/home/IDENTITY"
: > "$W4_PROFILES/symtool/.steamapps-v2"
ln -s /run/oc-profiles/old/home "$W4_PROFILES/symtool/lib-upper/common/Proton 11.0"
expect_rc 4 "$W4_C" oc-profile pick symtool
assert_eq "$(sha256sum "$W4_PROFILES/old/home/VICTIM")" "$W4_VICTIM_BEFORE" "W4: symlink tool dir refusal changed the target"
[ ! -e "$TMP/w4-escape" ] || fail "W4: odd PC installdir escaped the library"
[ "$(lib_snapshot "$W4_LIB")" = "$W4_LIB_V2" ] || fail "W4: the PC library changed during W4 tests"
pass "W4: interrupted cleanup, trash leftovers, hostile entries and odd installdir handled safely; PC library unchanged"

# X2: each manifest a constant number of times per pick, in one process per
# step, whatever the number of tools and games. Add 6 Proton tools and 150
# game manifests to the PC library and require a real pick to succeed quickly
# while a wrapper counts awk processes over manifest files.
for i in 1 2 3 4 5 6; do
    appid=$((511110 + i))
    name="Proton 2${i}.0"
    dir="Proton 2${i}.0"
    mkdir -p "$W4_LIB/common/$dir"
    printf 'tm\n' > "$W4_LIB/common/$dir/toolmanifest.vdf"
    w4_manifest "$W4_LIB/appmanifest_$appid.acf" "$appid" "$name" "$dir" "$((300 + i))" 4 "$((300 + i))" "$((appid * 10))" "$((900 + i))"
done
for i in $(seq 1 150); do
    appid=$((700000 + i))
    w4_manifest "$W4_LIB/appmanifest_$appid.acf" "$appid" "Big Game $i" "Big Game $i" "$((1000 + i))" 4 "$((1000 + i))" "$((appid * 10))" "$((2000 + i))"
done
mkdir -p "$W4_PROFILES/big/home" "$W4_PROFILES/big/lib-upper" "$W4_PROFILES/big/lib-work"
printf 'profile big\n' > "$W4_PROFILES/big/home/IDENTITY"
: > "$W4_PROFILES/big/.steamapps-v2"
W4_LIB_BIG=$(lib_snapshot "$W4_LIB")
cat > "$TMP/x2-wrap.sh" <<'WRAPSH'
set -eu
cat > /usr/local/bin/awk <<'WRAP'
#!/bin/bash
case "$*" in
    *.acf*) printf 'acf\n' >> /tmp/awk-acf.log ;;
esac
printf 'all\n' >> /tmp/awk-all.log
exec /usr/bin/awk "$@"
WRAP
chmod 0755 /usr/local/bin/awk
: > /tmp/awk-acf.log
: > /tmp/awk-all.log
chmod 0666 /tmp/awk-acf.log /tmp/awk-all.log
WRAPSH
podman exec -i -u 0 "$W4_C" bash -eu < "$TMP/x2-wrap.sh"
w4_t0=$(date +%s%N)
run_ok "$W4_C" oc-profile pick big
w4_t1=$(date +%s%N)
w4_ms=$(( (w4_t1 - w4_t0) / 1000000 ))
w4_acf=$(podman exec -u 0 "$W4_C" sh -c 'wc -l < /tmp/awk-acf.log')
[ "$w4_acf" -le 3 ] || fail "X2: a pick ran awk $w4_acf times over manifest files (want at most 3 batch passes)"
[ "$w4_ms" -le 8000 ] || fail "X2: pick with 150 games and 9 tools took ${w4_ms} ms"
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^file=pc-tool-v2$' "X2: big pick did not expose the PC tools"
run_ok "$W4_C" oc-profile stop --timeout 5
podman exec -u 0 "$W4_C" sh -c ': > /tmp/awk-acf.log; : > /tmp/awk-all.log'
w4_t0=$(date +%s%N)
run_ok "$W4_C" oc-profile pick big
w4_t1=$(date +%s%N)
w4_ms2=$(( (w4_t1 - w4_t0) / 1000000 ))
w4_acf2=$(podman exec -u 0 "$W4_C" sh -c 'wc -l < /tmp/awk-acf.log')
[ "$w4_acf2" -le 4 ] || fail "X2: a kept pick ran awk $w4_acf2 times over manifest files (want at most 4 batch passes)"
[ "$w4_ms2" -le 8000 ] || fail "X2: kept pick with 150 games and 9 tools took ${w4_ms2} ms"
run_ok "$W4_C" oc-profile stop --timeout 5
podman exec -u 0 "$W4_C" sh -euc 'rm -f /usr/local/bin/awk /tmp/awk-acf.log /tmp/awk-all.log'
[ "$(lib_snapshot "$W4_LIB")" = "$W4_LIB_BIG" ] || fail "X2: the PC library changed during the big pick"
pass "X2: pick with 150 games and 9 tools parses manifests in one process per step ($w4_acf/$w4_acf2 manifest-awk passes, ${w4_ms}/${w4_ms2} ms)"

# X4: a full filesystem (blocks or inodes) must not stop cleanup: the pick
# frees leftover trash before creating or filling a new trash bundle.
cat > "$TMP/x4-full.sh" <<'X4SH'
mount -t tmpfs -o size=8M,nr_inodes=4096 tmpfs /run/oc-profiles/full
cd /run/oc-profiles/full
mkdir -p home lib-upper/common/"Proton 11.0"/files lib-work .tool-trash/old-bundle
: > .steamapps-v2
printf 'profile full\n' > home/IDENTITY
chown 1000:1000 home
printf 'stale-copy' > "lib-upper/common/Proton 11.0/files/lib.so"
printf 'old-leftover' > .tool-trash/old-bundle/leftover
cat > lib-upper/appmanifest_111111.acf <<'ACF'
"AppState"
{
	"appid"		"111111"
	"name"		"Proton 11.0"
	"StateFlags"		"4"
	"installdir"		"Proton 11.0"
	"buildid"		"102"
}
ACF
dd if=/dev/zero of=.tool-trash/old-bundle/big bs=4096 2>/dev/null || true
sync
X4SH
cat > "$TMP/x4-inodes.sh" <<'X4SH'
mount -t tmpfs -o size=8M,nr_inodes=80 tmpfs /run/oc-profiles/fulli
cd /run/oc-profiles/fulli
mkdir -p home lib-upper/common/"Proton 11.0"/files lib-work .tool-trash/old-bundle
: > .steamapps-v2
printf 'profile fulli\n' > home/IDENTITY
chown 1000:1000 home
printf 'stale-copy' > "lib-upper/common/Proton 11.0/files/lib.so"
cat > lib-upper/appmanifest_111111.acf <<'ACF'
"AppState"
{
	"appid"		"111111"
	"name"		"Proton 11.0"
	"StateFlags"		"4"
	"installdir"		"Proton 11.0"
	"buildid"		"102"
}
ACF
i=0
while [ "$i" -lt 500 ]; do
    ( : > ".tool-trash/old-bundle/f$i" ) 2>/dev/null || break
    i=$((i + 1))
done
if mkdir .tool-trash/probe 2>/dev/null; then rmdir .tool-trash/probe; echo 'inodes not exhausted' >&2; exit 1; fi
X4SH
mkdir -p "$W4_PROFILES/full" "$W4_PROFILES/fulli"
podman exec -i -u 0 "$W4_C" bash -eu < "$TMP/x4-full.sh"
podman exec -i -u 0 "$W4_C" bash -eu < "$TMP/x4-inodes.sh"
W4_LIB_X4=$(lib_snapshot "$W4_LIB")
run_ok "$W4_C" oc-profile pick full
parse_status "$W4_C"
assert_eq "$S_PROFILE" "full" "X4: full-disk blocks pick did not keep the profile active"
assert_eq "$S_RUNNING" "true" "X4: full-disk blocks pick did not keep the profile running"
podman exec -u 0 "$W4_C" sh -euc '
    cd /run/oc-profiles/full
    [ ! -e .tool-trash/old-bundle ] || { echo "X4: old trash leftover not freed" >&2; exit 1; }
    [ ! -e "lib-upper/common/Proton 11.0/files/lib.so" ] || { echo "X4: stale tool copy was not moved aside" >&2; exit 1; }
    [ -f .tool-state/111111.rec ] || { echo "X4: record missing after pick" >&2; exit 1; }
'
run_ok "$W4_C" oc-profile stop --timeout 5
run_ok "$W4_C" oc-profile pick fulli
parse_status "$W4_C"
assert_eq "$S_PROFILE" "fulli" "X4: full-disk inodes pick did not keep the profile active"
assert_eq "$S_RUNNING" "true" "X4: full-disk inodes pick did not keep the profile running"
podman exec -u 0 "$W4_C" sh -euc '
    cd /run/oc-profiles/fulli
    [ ! -e .tool-trash/old-bundle ] || { echo "X4: old trash leftover not freed (inodes)" >&2; exit 1; }
    [ ! -e "lib-upper/common/Proton 11.0/files/lib.so" ] || { echo "X4: stale tool copy was not moved aside (inodes)" >&2; exit 1; }
    [ -f .tool-state/111111.rec ] || { echo "X4: record missing after pick (inodes)" >&2; exit 1; }
'
run_ok "$W4_C" oc-profile stop --timeout 5
podman exec -u 0 "$W4_C" sh -euc 'umount /run/oc-profiles/full; umount /run/oc-profiles/fulli'
[ "$(lib_snapshot "$W4_LIB")" = "$W4_LIB_X4" ] || fail "X4: the PC library changed during the full-disk picks"
pass "X4: a pick frees leftover trash on a full filesystem (blocks and inodes) and completes"

# X5: a tool gone from the PC whose clean was killed right after unlinking the
# record leaves an orphan copy with no manifest; a later pick collects it and
# leaves games and saves untouched.
mkdir -p "$W4_PROFILES/orphan/home" "$W4_PROFILES/orphan/lib-upper/common/FakeGame" \
    "$W4_PROFILES/orphan/lib-upper/common/Proton Game" \
    "$W4_PROFILES/orphan/lib-upper/common/OtherGame" \
    "$W4_PROFILES/orphan/lib-upper/compatdata/100/pfx" "$W4_PROFILES/orphan/lib-work"
printf 'profile orphan\n' > "$W4_PROFILES/orphan/home/IDENTITY"
: > "$W4_PROFILES/orphan/.steamapps-v2"
printf 'orphan game copy\n' > "$W4_PROFILES/orphan/lib-upper/common/FakeGame/game.bin"
printf 'orphan proton-game copy\n' > "$W4_PROFILES/orphan/lib-upper/common/Proton Game/game.dat"
printf 'orphan other game\n' > "$W4_PROFILES/orphan/lib-upper/common/OtherGame/game.dat"
printf 'orphan save\n' > "$W4_PROFILES/orphan/lib-upper/compatdata/100/pfx/save.dat"
run_ok "$W4_C" oc-profile pick orphan
run_ok "$W4_C" oc-profile stop --timeout 5
w4_update orphan 102 4 102 700 orphan-kept
run_ok "$W4_C" oc-profile pick orphan
W4_VIEW=$(w4_view "$W4_C")
assert_grep "$W4_VIEW" '^buildid=102$' "X5: setup kept profile tool copy not visible before the crash"
assert_grep "$W4_VIEW" '^file=orphan-kept$' "X5: setup kept profile tool files not visible before the crash"
run_ok "$W4_C" oc-profile stop --timeout 5
# The tool disappears from the PC, and clean is killed right after unlinking
# its record (the crash state): copy, work dir, manifest and download remain.
rm -f "$W4_LIB/appmanifest_111111.acf"
rm -rf "$W4_LIB/common/Proton 11.0"
rm -f "$W4_PROFILES/orphan/.tool-state/111111.rec"
W4_ORPHAN_SAVE=$(sha256sum "$W4_PROFILES/orphan/lib-upper/compatdata/100/pfx/save.dat")
W4_ORPHAN_GAME=$(sha256sum "$W4_PROFILES/orphan/lib-upper/common/FakeGame/game.bin")
W4_ORPHAN_PGAME=$(sha256sum "$W4_PROFILES/orphan/lib-upper/common/Proton Game/game.dat")
W4_ORPHAN_OTHER=$(sha256sum "$W4_PROFILES/orphan/lib-upper/common/OtherGame/game.dat")
W4_LIB_ORPHAN=$(lib_snapshot "$W4_LIB")
run_ok "$W4_C" oc-profile pick orphan
[ ! -e "$W4_PROFILES/orphan/lib-upper/common/Proton 11.0" ] \
    || fail "X5: orphan tool copy was not collected after its record was unlinked"
[ ! -e "$W4_PROFILES/orphan/lib-work/tools/Proton 11.0" ] \
    || fail "X5: orphan tool work dir was not collected"
[ ! -e "$W4_PROFILES/orphan/lib-upper/appmanifest_111111.acf" ] \
    || fail "X5: orphan tool manifest was not collected"
[ ! -e "$W4_PROFILES/orphan/lib-upper/downloading/111111" ] \
    || fail "X5: orphan tool downloading leftovers were not collected"
assert_eq "$(sha256sum "$W4_PROFILES/orphan/lib-upper/compatdata/100/pfx/save.dat")" "$W4_ORPHAN_SAVE" "X5: save changed when collecting an orphan tool copy"
assert_eq "$(sha256sum "$W4_PROFILES/orphan/lib-upper/common/FakeGame/game.bin")" "$W4_ORPHAN_GAME" "X5: game copy changed when collecting an orphan tool copy"
assert_eq "$(sha256sum "$W4_PROFILES/orphan/lib-upper/common/Proton Game/game.dat")" "$W4_ORPHAN_PGAME" "X5: a game named Proton Game was dropped as an orphan tool"
assert_eq "$(sha256sum "$W4_PROFILES/orphan/lib-upper/common/OtherGame/game.dat")" "$W4_ORPHAN_OTHER" "X5: an unrelated game copy was dropped as an orphan tool"
[ "$(lib_snapshot "$W4_LIB")" = "$W4_LIB_ORPHAN" ] || fail "X5: the PC library changed while collecting an orphan tool copy"
run_ok "$W4_C" oc-profile stop --timeout 5
pass "X5: an orphan tool copy with no record or manifest is collected without touching games or saves"

if [ "${OC_TEST_ONLY_W4:-}" = 1 ]; then
    printf '[test] all checks passed (W4 only)\n'
    exit 0
fi

if [ -z "${OC_TEST_ONLY_T11:-}" ] && [ -z "${OC_TEST_ONLY_L126:-}" ]; then

C1="${PREFIX}-c1"
start_console "$C1" "$STATE1" "$PROFILES" "$LIB" "$HOSTDEV" 1 29289
ID1=$(run_ok "$C1" cat /etc/machine-id; printf '%s' "$LAST_OUT")
printf '%s\n' "$ID1" | grep -qE '^[0-9a-f]{32}$' || fail "machine-id is not a 32-hex id: '$ID1'"
assert_eq "$(podman exec -u 0 "$C1" cat /var/lib/oc-slot/root/machine-id)" "$ID1" "machine-id file in state root/"
podman exec -u 0 "$C1" pgrep -x unshare >/dev/null 2>&1 \
    || fail "test session nested PID-namespace child did not start"
assert_eq "$(stat -c '%u:%g %a' "$STATE1")" "$STATE1_META" "P1: console state mount root owner/mode changed on start"
pass "console 1 session ready with nested session child, machine-id $ID1"

# Session namespace never sees profiles, library lower or host /dev.
podman exec -u 0 "$C1" nsenter --mount=/run/oc-ctl/session.mnt -- sh -euc '
    test -z "$(ls -A /run/oc-profiles)"
    test -z "$(ls -A /run/oc-library)"
    test -z "$(ls -A /run/oc-host-dev)"
    test ! -e /run/oc-host-dev/input
    test -z "$(ls -A /home/player)"
' || fail "session namespace still sees privileged views"
pass "session namespace is blind to profiles, library lower and host /dev"
in_session "$C1" 'test ! -e /run/oc-api/ocd.sock' \
    || fail "console without a slot API mount unexpectedly sees a socket"
pass "console without /run/oc-api still starts and works"

# Supervise loops: restarts use backoff and cap the log file.
run_ok "$C1" sh -euc '
    d=/tmp/oc-supv-$$
    mkdir -p "$d"
    /usr/local/lib/oc-supervise.sh --log "$d/back.log" --max-bytes 2048 \
        --initial-delay 0.05 --max-delay 0.2 -- \
        sh -c "echo run; exit 7" &
    p=$!
    sleep 0.7
    kill -TERM "$p"
    wait "$p"
    grep -q "restarting in 0.05s" "$d/back.log"
    grep -q "restarting in 0.2s" "$d/back.log"
    /usr/local/lib/oc-supervise.sh --log "$d/cap.log" --max-bytes 256 \
        --initial-delay 0.05 --max-delay 0.2 -- \
        sh -c "yes x | head -c 2000; exit 7" &
    p=$!
    sleep 0.3
    kill -TERM "$p"
    wait "$p"
    size=$(stat -c %s "$d/cap.log")
    [ "$size" -le 256 ]
    grep -q "command exited (rc 7)" "$d/cap.log"
    rm -rf "$d"
'
pass "supervise loop restarts with backoff and caps its log"

# D6: a live noisy service stays capped while running; killing the logger
# neither blocks the service nor leaves logger/drain/service orphans.
run_ok "$C1" sh -euc '
    d=/tmp/oc-supv-live-$$
    mkdir -p "$d"
    cat > "$d/svc.sh" <<"EOF"
#!/bin/sh
i=0
trap "" PIPE
while :; do
    i=$((i + 1))
    printf "%s\n" "$i" > "$PROGRESS.tmp" && mv -f "$PROGRESS.tmp" "$PROGRESS"
    echo "noisy-output-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
done
EOF
    chmod +x "$d/svc.sh"
    PROGRESS="$d/progress" /usr/local/lib/oc-supervise.sh --log "$d/live.log" --max-bytes 2048 \
        --initial-delay 0.05 --max-delay 0.2 -- "$d/svc.sh" &
    p=$!
    sleep 0.5
    size=$(stat -c %s "$d/live.log")
    [ "$size" -ge 1 ] && [ "$size" -le 2048 ] || { echo "live size=$size"; kill -TERM "$p" 2>/dev/null; wait "$p"; exit 1; }
    sink=""
    for c in $(pgrep -P "$p"); do
        cmd=$(tr "\0" " " < "/proc/$c/cmdline" 2>/dev/null || true)
        case "$cmd" in *oc-log-cap*) sink=$c ;; esac
    done
    [ -n "$sink" ] || { echo "no logger child"; kill -TERM "$p" 2>/dev/null; wait "$p"; exit 1; }
    before=$(cat "$d/progress")
    kill -KILL "$sink"
    sleep 0.3
    after=$(cat "$d/progress")
    [ "$after" -gt "$before" ] || { echo "service stopped after logger death"; kill -TERM "$p" 2>/dev/null; wait "$p"; exit 1; }
    size=$(stat -c %s "$d/live.log")
    [ "$size" -le 2048 ]
    kill -TERM "$p"
    wait "$p"
    for _ in $(seq 1 40); do
        if ! pgrep -f "$d/live.log" >/dev/null 2>&1 && ! pgrep -f "$d/svc.sh" >/dev/null 2>&1; then break; fi
        sleep 0.05
    done
    if pgrep -f "$d/live.log" >/dev/null 2>&1 || pgrep -f "$d/svc.sh" >/dev/null 2>&1; then
        echo "orphans after supervisor stop"; pgrep -af "$d/" || true; exit 1
    fi
    rm -rf "$d"
'
pass "live service log stays capped, logger death does not block, no orphans"

# C log helper: a live line is visible within 1 s (one error line stays in a
# non-empty log while the service runs) and the last line survives a stop.
run_ok "$C1" sh -euc '
    d=/tmp/oc-cap-live2-$$
    mkdir -p "$d"
    /usr/local/lib/oc-supervise.sh --log "$d/svc.log" --max-bytes 4096 \
        --initial-delay 0.05 --max-delay 0.2 -- \
        sh -c "echo first-line-visible; sleep 0.15; echo last-line-marker; sleep 3600" &
    p=$!
    seen=0
    for _ in $(seq 1 100); do
        if [ -s "$d/svc.log" ] && grep -qx "first-line-visible" "$d/svc.log" 2>/dev/null; then
            seen=1
            break
        fi
        sleep 0.01
    done
    [ "$seen" = 1 ] || { echo "first line not visible within 1s"; kill -TERM "$p"; wait "$p"; exit 1; }
    sleep 0.25
    kill -TERM "$p"
    wait "$p"
    grep -qx "last-line-marker" "$d/svc.log" || { echo "last line lost on stop"; cat "$d/svc.log"; exit 1; }
    rm -rf "$d"
'
pass "log cap shows a live line within 1s and keeps the last line on stop"

# C log helper: cap holds under a flood, never exceeds the cap and trims at a
# line start.
run_ok "$C1" sh -euc '
    d=/tmp/oc-cap-flood-$$
    mkdir -p "$d"
    ( i=0; while [ "$i" -lt 5000 ]; do i=$((i + 1)); echo "flood-$i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"; done ) \
        | /usr/local/lib/oc-log-cap "$d/flood.log" 1024 &
    p=$!
    max_seen=0
    for _ in $(seq 1 500); do
        if [ -f "$d/flood.log" ]; then
            s=$(stat -c %s "$d/flood.log")
            [ "$s" -le 1024 ] || { echo "cap exceeded live: $s"; kill -KILL "$p" 2>/dev/null; exit 1; }
            [ "$s" -gt "$max_seen" ] && max_seen=$s
        fi
        kill -0 "$p" 2>/dev/null || break
    done
    wait "$p"
    s=$(stat -c %s "$d/flood.log")
    [ "$s" -le 1024 ] || { echo "cap exceeded final: $s"; exit 1; }
    [ "$s" -gt "$max_seen" ] && max_seen=$s
    [ "$max_seen" -gt 0 ] || { echo "log stayed empty"; exit 1; }
    head -n 1 "$d/flood.log" | grep -qE "^flood-[0-9]+-x+$" \
        || { echo "trim not at line start: $(head -n 1 "$d/flood.log")"; exit 1; }
    tail -n 1 "$d/flood.log" | grep -qE "^flood-[0-9]+-x+$" \
        || { echo "last line incomplete: $(tail -n 1 "$d/flood.log")"; exit 1; }
    rm -rf "$d"
'
pass "log cap holds under flood, never exceeds it and trims at a line start"

# C log helper: CPU for a 20 KB/s stream is negligible (loose bound).
run_ok "$C1" sh -euc '
    d=/tmp/oc-cap-cpu-$$
    mkdir -p "$d"
    mkfifo "$d/report.fifo"
    ( exec /usr/local/lib/oc-log-cap "$d/cpu.log" 1048576 ) < "$d/report.fifo" &
    p=$!
    ( i=0; while [ "$i" -lt 120 ]; do
          i=$((i + 1))
          head -c 1000 /dev/zero | tr "\0" x
          echo
          sleep 0.05
      done ) > "$d/report.fifo" &
    prod=$!
    sleep 0.2
    [ "$(cat "/proc/$p/comm" 2>/dev/null || true)" = "oc-log-cap" ] \
        || { echo "helper process missing"; kill -TERM "$prod" 2>/dev/null; exit 1; }
    t0=$(awk "{print \$14 + \$15}" "/proc/$p/stat")
    sleep 5
    t1=$(awk "{print \$14 + \$15}" "/proc/$p/stat" 2>/dev/null || echo "$t0")
    wait "$prod" || true
    wait "$p" || true
    hz=$(getconf CLK_TCK)
    ticks=$((t1 - t0))
    [ "$ticks" -lt $((hz / 2)) ] || { echo "log-cap CPU too high: $ticks ticks (hz=$hz)"; exit 1; }
    [ -s "$d/cpu.log" ] || { echo "log-cap wrote nothing"; exit 1; }
    rm -rf "$d"
'
pass "log cap CPU use for 20 KB/s is negligible"

# C log helper: a full-disk write error does not disable logging for good;
# later data is written once space is available again.
run_ok "$C1" sh -euc '
    d=/tmp/oc-cap-full-$$
    mkdir -p "$d/fs"
    mount -t tmpfs -o size=16k,mode=0700 tmpfs "$d/fs"
    mkfifo "$d/fs/report.fifo"
    : > "$d/fs/log"
    /usr/local/lib/oc-log-cap "$d/fs/log" 8192 < "$d/fs/report.fifo" &
    p=$!
    exec 8>"$d/fs/report.fifo"
    ( dd if=/dev/zero bs=4096 count=1 status=none | tr "\0" a ) >&8
    for _ in $(seq 1 100); do [ "$(stat -c %s "$d/fs/log")" = 4096 ] && break; sleep 0.01; done
    [ "$(stat -c %s "$d/fs/log")" = 4096 ] || { echo "initial page not full"; exit 1; }
    dd if=/dev/zero of="$d/fs/fill" bs=4096 status=none 2>/dev/null || true
    printf "during-full\n" >&8
    sleep 0.2
    kill -0 "$p" 2>/dev/null || { echo "helper exited on full disk"; exit 1; }
    rm -f "$d/fs/fill"
    printf "after-free\n" >&8
    ok=0
    for _ in $(seq 1 200); do
        if grep -q "after-free" "$d/fs/log" 2>/dev/null; then ok=1; break; fi
        sleep 0.01
    done
    exec 8>&-
    wait "$p"
    umount "$d/fs"
    [ "$ok" = 1 ] || { echo "log stayed disabled after full disk"; exit 1; }
    rm -rf "$d"
'
pass "log cap retries writes after a full-disk error"

# C log helper: with no newline in the retained data, keep the newest bytes
# instead of dropping the whole log.
run_ok "$C1" sh -euc '
    d=/tmp/oc-cap-nonl-$$
    mkdir -p "$d"
    python3 -c "import os; os.write(1, b\"a\" * 1500 + b\"TAILMARK\")" \
        | /usr/local/lib/oc-log-cap "$d/nonl.log" 1024
    s=$(stat -c %s "$d/nonl.log")
    [ "$s" -le 1024 ] && [ "$s" -gt 0 ] || { echo "newline-free log wrong size: $s"; exit 1; }
    [ "$(tail -c 8 "$d/nonl.log")" = "TAILMARK" ] \
        || { echo "newest bytes lost: $(tail -c 16 "$d/nonl.log")"; exit 1; }
    rm -rf "$d"
'
pass "log cap keeps newest bytes when retained data has no newline"

# Broker refuses a HOST_DEV that is not devtmpfs with one clear line.
broker_rc=0
broker_err=$(podman exec -u 0 -e HOST_DEV=/tmp "$C1" timeout 3 \
    /usr/local/bin/oc-input-broker 2>&1) || broker_rc=$?
assert_eq "$broker_rc" "1" "broker must refuse non-devtmpfs HOST_DEV"
assert_grep "$broker_err" 'not devtmpfs' "broker refusal message"
[ "$(printf '%s\n' "$broker_err" | grep -c .)" = 1 ] \
    || fail "broker refusal must be one line: $broker_err"
pass "broker refuses HOST_DEV that is not devtmpfs"

# The root broker supervisor restarts the refusing broker with backoff and
# keeps its log capped under /run/oc-ctl.
for _ in $(seq 1 80); do
    podman exec -u 0 "$C1" sh -c 'grep -q "restarting in" /run/oc-ctl/broker.log' 2>/dev/null && break
    sleep 0.1
done
run_ok "$C1" sh -euc '
    grep -q "not devtmpfs" /run/oc-ctl/broker.log
    grep -q "restarting in" /run/oc-ctl/broker.log
    [ "$(stat -c %s /run/oc-ctl/broker.log)" -le 1048576 ]
'
pass "input broker is supervised with backoff and a capped root log"

SESSION_PID=$(run_ok "$C1" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")
SESSION_CHILD=$(run_ok "$C1" cat /run/oc-session/run/session-child.pid; printf '%s' "$LAST_OUT")
# --- status --json and exit codes before any profile ----------------------
parse_status "$C1"
assert_eq "$S_PROFILE" "-" "idle profile"
assert_eq "$S_RUNNING" "false" "idle running"
assert_eq "$S_READY" "true" "idle session_ready"
assert_eq "$S_BUSY" "false" "idle busy"
pass "status --json valid: profile null, not running, session ready, not busy"

expect_rc 2 "$C1" oc-profile
expect_rc 2 "$C1" oc-profile pick ../escape
expect_rc 3 "$C1" oc-profile pick nosuch
expect_rc 3 "$C1" oc-profile launch steam 100
expect_rc 2 "$C1" oc-profile launch wine 100
expect_rc 2 "$C1" oc-profile launch steam notanappid
expect_rc 2 "$C1" oc-profile stop --timeout nonsense
pass "usage/state/profile-not-mounted exit codes (2, 3) and one-line errors"

# --- pick starts an idle profile session without starting Steam -----------
run_ok "$C1" oc-profile pick a
[ ! -e "$PROFILES/a/lib-upper/appmanifest_100.acf" ] || fail "stale appmanifest_100.acf not removed"
[ ! -e "$PROFILES/a/lib-upper/appmanifest_999.acf" ] || fail "stale appmanifest_999.acf not removed"
[ -f "$PROFILES/a/lib-upper/compatdata/100/pfx/profile-seed.dat" ] || fail "profile compatdata seed deleted"
[ -f "$PROFILES/a/lib-upper/shadercache/100/profile-seed-cache.dat" ] || fail "profile shadercache seed deleted"
pass "stale appmanifest copies removed, profile compatdata/shadercache seeds kept"

parse_status "$C1"
assert_eq "$S_PROFILE" "a" "active profile after pick"
assert_eq "$S_RUNNING" "true" "running after pick"
assert_eq "$S_READY" "true" "ready after pick"
[ ! -e "$HOME_A/fake-steam.log" ] || fail "pick started Steam without launch"
pass "pick starts idle profile session without Steam"

assert_eq "$(run_ok "$C1" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESSION_PID" "session pid after pick"
assert_eq "$(run_ok "$C1" cat /run/oc-session/run/session-child.pid; printf '%s' "$LAST_OUT")" "$SESSION_CHILD" "session child pid after pick"

# --- launch steam <appid>: starts Steam when needed and launches the game --
# Cold start with a slow boot: the URL rides Steam's command line and the
# call returns queued instead of holding the helper lock through boot.
printf '2\n' > "$HOME_A/.oc-test-boot-delay"
rm -f "$HOME_A/.oc-test/report.txt"
t0=$(date +%s)
run_ok "$C1" oc-profile launch steam 100
t1=$(date +%s)
[ ! -e "$HOME_A/.oc-test/report.txt" ] || fail "slow cold boot reported before ready"
wait_report "$HOME_A/.oc-test/report.txt" "fake Steam report"
rm -f "$HOME_A/.oc-test-boot-delay"
REPORT=$(cat "$HOME_A/.oc-test/report.txt")
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "cold launch did not report queued success"
[ $((t1 - t0)) -le 2 ] || fail "cold launch held the lock through the slow boot (${t0}-${t1}s)"
assert_grep "$(cat "$HOME_A/fake-steam.log")" '^invoke -gamepadui steam://rungameid/100$' "Steam not started with the URL on its command line"
assert_not_grep "$(cat "$HOME_A/fake-steam.log")" '^dropped-before-ready ' "a URL was sent before Steam was ready"
assert_not_grep "$(cat "$HOME_A/fake-steam.log")" '^invoke steam://rungameid/100$' "cold start sent a separate URL"
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/100' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "cold command-line URL delivered wrong count"
[ -f "$HOME_A/.local/share/Steam/steamapps/libraryfolders.vdf" ] \
    || fail "libraryfolders.vdf was not seeded in the profile HOME"
assert_grep "$(cat "$HOME_A/.local/share/Steam/steamapps/libraryfolders.vdf")" '"/library"' \
    "libraryfolders.vdf does not point at /library"
[ -f "$HOME_A/.local/share/Steam/config/libraryfolders.vdf" ] \
    || fail "config/libraryfolders.vdf was not seeded"
pass "launch steam 100 started Steam with the URL on its command line, seeded /library and returned queued"

# Isolation inside the profile process view.
assert_grep "$REPORT" '^Uid:[[:space:]]+1000[[:space:]]+1000[[:space:]]+1000[[:space:]]+1000$' "profile uid not 1000"
assert_grep "$REPORT" '^NoNewPrivs:[[:space:]]+1$' "no_new_privs not set"
assert_grep "$REPORT" '^CapBnd:[[:space:]]+0000000000000000$' "CapBnd not empty"
assert_grep "$REPORT" '^CapEff:[[:space:]]+0000000000000000$' "CapEff not empty"
assert_grep "$REPORT" '^CapPrm:[[:space:]]+0000000000000000$' "CapPrm not empty"
assert_grep "$REPORT" '^CapInh:[[:space:]]+0000000000000000$' "CapInh not empty"
assert_grep "$REPORT" '^CapAmb:[[:space:]]+0000000000000000$' "CapAmb not empty"
assert_grep "$REPORT" '^/run/oc-profiles: \[\]$' "profile sees /run/oc-profiles"
assert_grep "$REPORT" '^/run/oc-library: \[\]$' "profile sees /run/oc-library"
assert_grep "$REPORT" '^/run/oc-host-dev: \[\]$' "profile sees /run/oc-host-dev"
assert_grep "$REPORT" '^/run/oc-session: \[\]$' "profile sees session runtime dir"
assert_grep "$REPORT" '^/var/lib/oc-slot: \[\]$' "profile sees console state"
assert_not_grep "$REPORT" 'SECRET-B-PROFILE' "other profile visible"
assert_grep "$REPORT" '^other_profile_rc=[1-9][0-9]*$' "other profile path was readable"
assert_grep "$REPORT" '^other_store_rc=[1-9][0-9]*$' "profile store path was readable"
assert_not_grep "$REPORT" 'HOST-DEV-SENTINEL' "host /dev sentinel visible"
assert_not_grep "$REPORT" ' /run/oc-(profiles|library|host-dev) | /var/lib/oc-slot ' "privileged mount visible"
assert_grep "$REPORT" ' /home/player ' "profile HOME not mounted"
assert_grep "$REPORT" ' oc-profile-tmp ' "private /tmp missing"
assert_grep "$REPORT" ' oc-profile-shm ' "private /dev/shm missing"
assert_grep "$REPORT" '^ctl_rc=[1-9][0-9]*$' "/run/oc-ctl should be inaccessible"
assert_grep "$REPORT" '^ctl_err=.*Permission denied' "/run/oc-ctl error should be Permission denied"
fds_line=$(printf '%s\n' "$REPORT" | grep '^fds=' || true)
case "$fds_line" in
    *"/run/oc-ctl"*|*"/run/oc-profiles"*|*"/run/oc-library"*|*"/var/lib/oc-slot"*|*"oc-ctl/lock"*)
        fail "profile inherited a root/privileged file descriptor: $fds_line" ;;
esac
assert_grep "$REPORT" '^dbus_send_rc=0$' "profile D-Bus session not working"
assert_grep "$REPORT" "^DBUS_SESSION_BUS_ADDRESS=unix:" "no profile D-Bus address"
assert_grep "$REPORT" '^PRESSURE_VESSEL_VARIABLE_DIR=/home/player/.local/share/open-console/pressure-vessel$' "PRESSURE_VESSEL_VARIABLE_DIR not in HOME"
assert_grep "$REPORT" "^${ID1}$" "machine-id not visible inside profile"
pass "profile isolation: uid, caps, no-new-privs, mounts, other profiles, host /dev, console state"

# Library Play: shared lower only, common read-only, tool dir writable.
lib_mount=$(printf '%s\n' "$REPORT" | grep -E ' /library/steamapps ' | head -n 1 || true)
[ -n "$lib_mount" ] || fail "library overlay mount not found"
case "$lib_mount" in
    *"lowerdir=/run/oc-ctl/steamapps-lower"*) ;;
    *) fail "library overlay lower is not the private lower: $lib_mount" ;;
esac
case "$lib_mount" in
    *"upperdir=/run/oc-profiles/a/lib-upper"*) ;;
    *) fail "profile lib-upper not the library overlay upper: $lib_mount" ;;
esac
common_mount=$(printf '%s\n' "$REPORT" | grep -E ' /library/steamapps/common ' | head -n 1 || true)
[ -n "$common_mount" ] || fail "read-only common mount not found"
[ "$common_mount" != "$lib_mount" ] || fail "common is not a separate mount from steamapps"
case "$common_mount" in
    *"upperdir="*) fail "common mount must not have an upperdir: $common_mount" ;;
esac
case "$common_mount" in
    *" ro,"*|*",ro,"*|*",ro "*) ;;
    *) fail "common mount not mounted read-only: $common_mount" ;;
esac
assert_grep "$REPORT" '^appmanifest_100: 1$' "real appmanifest not visible (stale one hidden it?)"
assert_grep "$REPORT" '^saved_game: \[missing\]$' "old profile compatdata layer is visible"
assert_grep "$REPORT" '^pc_save: \[missing\]$' "PC save is visible in profile"
assert_grep "$REPORT" '^pc_shadercache: \[missing\]$' "PC shadercache is visible in profile"
assert_grep "$REPORT" '^existing_save: \[missing\]$' "fresh profile A already sees a save"
assert_not_grep "$REPORT" 'profile save' "old profile compatdata content visible"
assert_not_grep "$REPORT" 'PC-(DOWNLOAD|TEMP|WORKSHOP|SOURCEMOD)-LEAK' "PC per-user library data visible"
assert_grep "$REPORT" '^compatdata_list: \[100 \]$' "profile compatdata not isolated"
assert_grep "$REPORT" '^shadercache_list: \[100 \]$' "profile shadercache not isolated"
for hidden in workshop temp downloading sourcemods; do
    assert_grep "$REPORT" "^${hidden}_list: \[\]$" "PC $hidden is visible in profile"
done
assert_grep "$REPORT" '^libraryfolders_content: \[\]$' "PC libraryfolders.vdf is visible"
assert_grep "$REPORT" 'Read-only file system' "game file write did not fail EROFS"
game_write=$(printf '%s\n' "$REPORT" | grep -A1 '^game_write:' || true)
case "$game_write" in
    *"Read-only file system"*) ;;
    *) fail "game.bin write did not fail EROFS: $game_write" ;;
esac
common_create=$(printf '%s\n' "$REPORT" | grep -A1 '^common_create:' || true)
case "$common_create" in
    *"Read-only file system"*) ;;
    *) fail "common/ create did not fail EROFS: $common_create" ;;
esac
assert_grep "$REPORT" '^compat_write: rc=0$' "profile compatdata not writable"
assert_grep "$REPORT" '^shadercache_write: rc=0$' "profile shadercache not writable"
assert_grep "$REPORT" '^profile_own_save: \[save-a\]$' "profile A save not visible"
assert_grep "$REPORT" '^profile_own_cache: \[cache-a\]$' "profile A shadercache not visible"
for op in private_write rename_shadercache rename_workshop libraryfolders_write libraryfolders_rename; do
    assert_grep "$REPORT" "^${op}: rc=0$" "profile library operation $op failed"
done
assert_grep "$REPORT" '^libraryfolders_after: \[renamed-library \]$' "profile libraryfolders rewrite missing"
assert_grep "$REPORT" '^downloading_after: \[\]$' "downloading rename did not move temp entry"
assert_grep "$REPORT" '^workshop_after: \[item.bin \]$' "workshop rename missing"
assert_grep "$REPORT" '^tool_write: rc=0$' "tool dir not writable in profile"
[ -f "$PROFILES/a/lib-upper/common/Steamworks Shared/oc-tool-write.txt" ] \
    || fail "tool dir write did not land in profile layer"
[ ! -e "$PROFILES/a/lib-upper/common/FakeGame/game.bin" ] \
    || fail "game file copied into profile layer"
[ -f "$PROFILES/a/lib-upper/compatdata/100/pfx/created-by-profile.dat" ] \
    || fail "compatdata write did not land in profile lib-upper/compatdata"
assert_eq "$(cat "$PROFILES/a/lib-upper/compatdata/100/pfx/created-by-profile.dat")" "save-a" "profile A save content"
[ -f "$PROFILES/a/lib-upper/shadercache/100/profile-cache.dat" ] \
    || fail "shadercache write did not land in profile lib-upper/shadercache"
assert_eq "$(cat "$PROFILES/a/lib-upper/shadercache/100/profile-cache.dat")" "cache-a" "profile A cache content"
[ -f "$PROFILES/a/lib-upper/compatdata/100/pfx/profile-seed.dat" ] \
    || fail "profile compatdata seed deleted"
[ -f "$PROFILES/a/lib-upper/shadercache/100/profile-seed-cache.dat" ] \
    || fail "profile shadercache seed deleted"
[ -f "$PROFILES/a/lib-upper/shadercache/100/part.bin" ] \
    && [ "$(cat "$PROFILES/a/lib-upper/shadercache/100/part.bin")" = "download-part" ] \
    || fail "rename downloading -> shadercache did not persist"
[ -f "$PROFILES/a/lib-upper/workshop/content/item.bin" ] \
    && [ "$(cat "$PROFILES/a/lib-upper/workshop/content/item.bin")" = "temp-item" ] \
    || fail "rename temp -> workshop did not persist"
[ ! -e "$PROFILES/a/lib-upper/downloading/part.bin" ] || fail "download temp file not moved"
[ ! -e "$PROFILES/a/lib-upper/temp/item.tmp" ] || fail "temp file not moved"
assert_eq "$(cat "$PROFILES/a/lib-upper/libraryfolders.vdf")" "renamed-library" "profile libraryfolders rewrite"
assert_grep "$REPORT" '^proton_write: rc=0$' "Proton tool dir not writable"
assert_grep "$REPORT" '^slr_write: rc=0$' "Steam Linux Runtime tool dir not writable"
pg_write=$(printf '%s\n' "$REPORT" | grep -A1 '^proton_game_write:' || true)
case "$pg_write" in *"Read-only file system"*) ;; *) fail "a game named like a tool was made writable: $pg_write" ;; esac
[ -f "$PROFILES/a/lib-upper/common/Proton 11.0/oc-tool-write.txt" ] \
    || fail "Proton tool write did not land in profile layer"
[ -f "$PROFILES/a/lib-upper/common/SteamLinuxRuntime_4/oc-tool-write.txt" ] \
    || fail "Steam Linux Runtime tool write did not land in profile layer"
[ ! -e "$PROFILES/a/lib-upper/common/Proton Game/oc-write.txt" ] \
    || fail "Proton Game was wrongly writable"
pass "library Play: single private-lower overlay, per-profile saves/cache, writable renames, PC data hidden"

# Second launch reuses the running Steam.
before_gamepadui=$(grep -c 'invoke -gamepadui' "$HOME_A/fake-steam.log")
run_ok "$C1" oc-profile launch steam 200
wait_log_grep "$HOME_A/fake-steam.log" 'invoke steam://rungameid/200' "second game not launched"
after_gamepadui=$(grep -c 'invoke -gamepadui' "$HOME_A/fake-steam.log")
assert_eq "$after_gamepadui" "$before_gamepadui" "launch restarted Steam"
pass "second launch did not restart Steam"

# --- graceful stop ---------------------------------------------------------
t0=$(date +%s)
run_ok "$C1" oc-profile stop --timeout 10
t1=$(date +%s)
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "stop did not ask Steam to shut down"
[ $((t1 - t0)) -lt 8 ] || fail "graceful stop took too long (${t0}-${t1})"
parse_status "$C1"
assert_eq "$S_PROFILE" "-" "active after graceful stop"
assert_eq "$S_RUNNING" "false" "running after graceful stop"
no_profile_pids "$C1" && fail "profile processes survived graceful stop"
pass "stop requested Steam shutdown gracefully and left nothing behind"

# --- launch confirmation and failure semantics (L39) ----------------------
run_ok "$C1" oc-profile pick a
rm -f "$HOME_A/.oc-test/report.txt"
printf '2\n' > "$HOME_A/.oc-test-boot-delay"
rm -f "$HOME_A/fake-steam.log" "$HOME_A/.local/share/Steam/logs/console_log.txt"
t0=$(date +%s)
run_ok "$C1" oc-profile launch steam 100
t1=$(date +%s)
[ ! -e "$HOME_A/.oc-test/report.txt" ] || fail "slow cold boot reported before ready"
wait_report "$HOME_A/.oc-test/report.txt" "slow cold launch report missing"
rm -f "$HOME_A/.oc-test-boot-delay"
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "cold slow launch did not report queued success"
[ $((t1 - t0)) -le 2 ] || fail "cold slow launch held the lock through boot (${t0}-${t1}s)"
assert_grep "$(cat "$HOME_A/fake-steam.log")" '^invoke -gamepadui steam://rungameid/100$' "cold URL not on command line"
assert_not_grep "$(cat "$HOME_A/fake-steam.log")" '^dropped-before-ready ' "URL sent before Steam ready"
assert_not_grep "$(cat "$HOME_A/fake-steam.log")" '^invoke steam://rungameid/100$' "cold start sent a separate URL"

# Warm request process failure still fails.
touch "$HOME_A/.oc-test-request-fail"
expect_rc 4 "$C1" oc-profile launch steam 200
assert_grep "$LAST_ERR" 'failed' "warm launch request failure not reported"
rm -f "$HOME_A/.oc-test-request-fail"

# Warm Steam: resend once when the first request is not confirmed; never
# launch the game twice.
touch "$HOME_A/.oc-test-warm-drop-once"
rm -f "$HOME_A/.oc-test/warm-dropped" "$HOME_A/.oc-test/report.txt"
run_ok "$C1" oc-profile launch steam 300
wait_report "$HOME_A/.oc-test/report.txt" "warm resend launch report missing"
rm -f "$HOME_A/.oc-test-warm-drop-once" "$HOME_A/.oc-test/warm-dropped"
assert_eq "$(grep -c '^invoke steam://rungameid/300$' "$HOME_A/fake-steam.log")" "2" "warm launch did not resend exactly once"
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/300' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "warm resend launched the game twice"

# Warm Steam that never confirms after the single resend fails bounded.
touch "$HOME_A/.oc-test-no-confirm"
t0=$(date +%s)
expect_rc 4 "$C1" oc-profile launch steam 400
t1=$(date +%s)
assert_grep "$LAST_ERR" 'did not confirm' "warm unconfirmed launch error missing"
[ $((t1 - t0)) -le 12 ] || fail "warm unconfirmed wait was not bounded (${t0}-${t1}s)"
rm -f "$HOME_A/.oc-test-no-confirm"
run_ok "$C1" oc-profile stop --timeout 10

# A cold Steam that exits before launch can be queued still fails.
run_ok "$C1" oc-profile pick a
touch "$HOME_A/.oc-test-steam-exit"
expect_rc 4 "$C1" oc-profile launch steam 100
assert_grep "$LAST_ERR" 'Steam exited' "Steam exit during cold start not reported"
rm -f "$HOME_A/.oc-test-steam-exit"
run_ok "$C1" oc-profile stop --timeout 5

# V7: a second launch while a cold Steam is still booting reports the pending
# launch quickly instead of failing before the game is delivered.
run_ok "$C1" oc-profile pick a
rm -f "$HOME_A/.oc-test/report.txt" "$HOME_A/fake-steam.log" "$HOME_A/.local/share/Steam/logs/console_log.txt"
printf '10\n' > "$HOME_A/.oc-test-boot-delay"
run_ok "$C1" oc-profile launch steam 100
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "V7: cold launch did not report queued"
t0=$(date +%s)
run_ok "$C1" oc-profile launch steam 100
t1=$(date +%s)
assert_grep "$LAST_OUT" 'Steam is starting, launch already queued' "V7: pending second launch not reported as queued"
[ $((t1 - t0)) -le 3 ] || fail "V7: second launch waited for the cold Steam (${t0}-${t1}s)"
wait_report "$HOME_A/.oc-test/report.txt" "V7: cold launch report missing"
rm -f "$HOME_A/.oc-test-boot-delay"
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/100' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "V7: pending launch delivered wrong count"
assert_eq "$(grep -c '^invoke steam://rungameid/100$' "$HOME_A/fake-steam.log" || true)" "0" "V7: second launch sent a warm request while Steam was cold"
run_ok "$C1" oc-profile stop --timeout 10
pass "V7: second launch during a slow cold boot reports the pending launch"

# Cold command-line URL lost: the bounded background watcher resends once
# after Steam logs it is up, delivering exactly once.
run_ok "$C1" oc-profile pick a
touch "$HOME_A/.oc-test-cold-lost-url"
rm -f "$HOME_A/.oc-test/report.txt" "$HOME_A/.local/share/Steam/logs/console_log.txt"
run_ok "$C1" oc-profile launch steam 500
wait_report "$HOME_A/.oc-test/report.txt" "cold lost-URL resend report missing"
rm -f "$HOME_A/.oc-test-cold-lost-url"
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/500' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "cold resend delivered more than once"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'dropped-commandline steam://rungameid/500' "cold loss not modeled"
run_ok "$C1" oc-profile stop --timeout 10
pass "launch uses cold command-line URL, confirms warm delivery, resends once and reports cold loss"

# --- stray state fails closed on pick (rc 5) -------------------------------
spawn_stray_pidns "$C1"
expect_rc 5 "$C1" oc-profile pick b
parse_status "$C1"
assert_eq "$S_PROFILE" "-" "stray pick must not activate a profile"
clean_stray "$C1"
pass "untracked profile process fails closed on pick (rc 5)"

# --- kill after timeout ----------------------------------------------------
run_ok "$C1" oc-profile pick a
touch "$HOME_A/.oc-test-stubborn"
before_lines=$(wc -l < "$HOME_A/fake-steam.log")
run_ok "$C1" oc-profile launch steam 100
for _ in $(seq 1 80); do
    now_lines=$(wc -l < "$HOME_A/fake-steam.log")
    [ "$now_lines" -ge $((before_lines + 2)) ] && break
    sleep 0.1
done
[ "$(wc -l < "$HOME_A/fake-steam.log")" -ge $((before_lines + 2)) ] \
    || fail "stubborn Steam did not start"
t0=$(date +%s)
run_ok "$C1" oc-profile stop --timeout 1
t1=$(date +%s)
[ $((t1 - t0)) -ge 1 ] || fail "stop did not wait for the timeout before killing"
assert_grep "$LAST_OUT" 'killing' "stop did not log the kill after timeout"
parse_status "$C1"
assert_eq "$S_PROFILE" "-" "active after timeout kill"
assert_eq "$S_RUNNING" "false" "running after timeout kill"
no_profile_pids "$C1" && fail "profile processes survived timeout kill"
rm -f "$HOME_A/.oc-test-stubborn"
pass "stop killed the profile namespace after the timeout"

# --- surviving state fails closed and keeps active -------------------------
run_ok "$C1" oc-profile pick a
spawn_stray_pidns "$C1"
expect_rc 5 "$C1" oc-profile stop --timeout 1
parse_status "$C1"
assert_eq "$S_PROFILE" "a" "surviving state must keep reporting the active profile"
clean_stray "$C1"
run_ok "$C1" oc-profile stop --timeout 5
parse_status "$C1"
assert_eq "$S_PROFILE" "-" "active cleared after cleaning survivor"
pass "surviving state fails closed (rc 5) and keeps the profile active"

# --- setup failure (rc 4) --------------------------------------------------
expect_rc 4 "$C1" oc-profile pick bad
parse_status "$C1"
assert_eq "$S_PROFILE" "-" "failed setup must leave no active profile"
if no_profile_pids "$C1"; then
    pids=$(podman exec -u 0 "$C1" sh -c 'for p in /proc/[0-9]*; do if awk "/^NSpid:/{exit !(NF>=3)}" "$p/status" 2>/dev/null; then echo "$p $(tr "\n" " " < "$p/cmdline")"; fi; done' || true)
    fail "failed setup left profile processes: $pids"
fi
pass "failed setup exits 4 and starts no profile process"

# Legacy lib-upper from the old full-PC-lower scheme is refused, not mixed.
expect_rc 4 "$C1" oc-profile pick legacy
assert_grep "$LAST_ERR" 'legacy lib-upper' "legacy lib-upper not refused clearly"
assert_eq "$(cat "$PROFILES/legacy/lib-upper/compatdata/100/pfx/old-pc-save.dat")" "old PC-derived save" "legacy save changed"
assert_eq "$(cat "$PROFILES/legacy/lib-upper/shadercache/100/old-pc-cache.dat")" "old PC-derived cache" "legacy cache changed"
[ ! -e "$PROFILES/legacy/.steamapps-v2" ] || fail "legacy profile was marked as converted"
pass "legacy lib-upper fails closed instead of mixing old PC-derived files"

# V3: a refused legacy layer is left byte-for-byte untouched (manifest,
# common file, opaque marker, whiteout and xattrs).
mkdir -p "$PROFILES/legacy2/home" "$PROFILES/legacy2/lib-upper/common" \
    "$PROFILES/legacy2/lib-upper/compatdata/100" "$PROFILES/legacy2/lib-work"
printf 'profile legacy2\n' > "$PROFILES/legacy2/home/IDENTITY"
printf 'legacy manifest\n' > "$PROFILES/legacy2/lib-upper/appmanifest_100.acf"
printf 'legacy dll\n' > "$PROFILES/legacy2/lib-upper/common/Steam.dll"
printf 'legacy save\n' > "$PROFILES/legacy2/lib-upper/compatdata/100/save.dat"
podman exec -u 0 "$C1" sh -euc '
    P=/run/oc-profiles/legacy2
    mknod "$P/lib-upper/common/oc-whiteout" c 0 0
    setfattr -n user.overlay.opaque -v y "$P/lib-upper/compatdata"
    setfattr -n user.overlay.opaque -v y "$P/lib-upper/common"
'
LEGACY2_BEFORE=$(layer_snapshot "$PROFILES/legacy2/lib-upper")
expect_rc 4 "$C1" oc-profile pick legacy2
assert_grep "$LAST_ERR" 'legacy lib-upper' "V3: legacy layer not refused clearly"
[ ! -e "$PROFILES/legacy2/.steamapps-v2" ] || fail "V3: legacy profile was marked as converted"
LEGACY2_AFTER=$(layer_snapshot "$PROFILES/legacy2/lib-upper")
[ "$LEGACY2_BEFORE" = "$LEGACY2_AFTER" ] \
    || fail "V3: refused legacy layer changed: $(diff <(printf '%s\n' "$LEGACY2_BEFORE") <(printf '%s\n' "$LEGACY2_AFTER") || true)"
assert_eq "$(cat "$PROFILES/legacy2/lib-upper/appmanifest_100.acf")" "legacy manifest" "V3: legacy manifest changed"
assert_eq "$(cat "$PROFILES/legacy2/lib-upper/common/Steam.dll")" "legacy dll" "V3: legacy common file changed"
[ -c "$PROFILES/legacy2/lib-upper/common/oc-whiteout" ] || fail "V3: legacy whiteout removed"
assert_grep "$(getfattr --absolute-names -R -d -m - "$PROFILES/legacy2/lib-upper" 2>/dev/null)" 'user.overlay.opaque="y"' "V3: legacy opaque xattr removed"
pass "V3: refused legacy layer left byte-for-byte untouched including xattrs"

# --- switching profiles keeps session PIDs ---------------------------------
run_ok "$C1" oc-profile pick a
assert_eq "$(run_ok "$C1" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESSION_PID" "session pid after switch A"
assert_eq "$(run_ok "$C1" cat /run/oc-session/run/session-child.pid; printf '%s' "$LAST_OUT")" "$SESSION_CHILD" "session child after switch A"
run_ok "$C1" oc-profile pick b
assert_eq "$(run_ok "$C1" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESSION_PID" "session pid after switch B"
assert_eq "$(run_ok "$C1" cat /run/oc-session/run/session-child.pid; printf '%s' "$LAST_OUT")" "$SESSION_CHILD" "session child after switch B"
parse_status "$C1"
assert_eq "$S_PROFILE" "b" "active after switch"
assert_eq "$S_RUNNING" "true" "running after switch"
rm -f "$PROFILES/b/home/.oc-test/report.txt"
run_ok "$C1" oc-profile launch steam 100
wait_report "$PROFILES/b/home/.oc-test/report.txt" "profile B report missing"
REPORT_B=$(cat "$PROFILES/b/home/.oc-test/report.txt")
assert_grep "$REPORT_B" '^existing_save: \[missing\]$' "profile B saw profile A's save"
assert_grep "$REPORT_B" '^profile_own_save: \[save-b\]$' "profile B save not visible"
assert_grep "$REPORT_B" '^pc_save: \[missing\]$' "profile B saw PC save"
assert_not_grep "$REPORT_B" 'save-a' "profile A save leaked into B"
assert_eq "$(cat "$PROFILES/b/lib-upper/compatdata/100/pfx/created-by-profile.dat")" "save-b" "profile B save content"
assert_eq "$(cat "$PROFILES/a/lib-upper/compatdata/100/pfx/created-by-profile.dat")" "save-a" "profile A save changed after switching to B"
pass "switching A to B kept session PIDs and isolated saves"

# --- concurrent pick/pick serialized ---------------------------------------
run_ok "$C1" oc-profile stop --timeout 10
p1_out="$TMP/p1.out"; p1_err="$TMP/p1.err"; p2_out="$TMP/p2.out"; p2_err="$TMP/p2.err"
(
    set +e
    timeout 30 podman exec -u 0 "$C1" oc-profile pick a >"$p1_out" 2>"$p1_err"
    echo $? > "$TMP/p1.rc"
) &
pid1=$!
(
    set +e
    timeout 30 podman exec -u 0 "$C1" oc-profile pick b >"$p2_out" 2>"$p2_err"
    echo $? > "$TMP/p2.rc"
) &
pid2=$!
wait "$pid1"; wait "$pid2"
assert_eq "$(cat "$TMP/p1.rc")" "0" "first concurrent pick failed: $(cat "$p1_err")"
assert_eq "$(cat "$TMP/p2.rc")" "0" "second concurrent pick failed: $(cat "$p2_err")"
parse_status "$C1"
case "$S_PROFILE" in a|b) ;; *) fail "concurrent pick left unexpected active profile '$S_PROFILE'" ;; esac
assert_eq "$S_RUNNING" "true" "concurrent pick running"
assert_eq "$(run_ok "$C1" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESSION_PID" "session pid after concurrent pick"
pass "concurrent pick/pick serialized (final active: $S_PROFILE)"

# --- library byte-identical after everything -------------------------------
run_ok "$C1" oc-profile stop --timeout 10
LIB_AFTER=$(lib_snapshot "$LIB")
[ "$LIB_BEFORE" = "$LIB_AFTER" ] || fail "the fake library changed: $(diff <(printf '%s\n' "$LIB_BEFORE") <(printf '%s\n' "$LIB_AFTER") || true)"
pass "library byte-identical (mtime, size, sha256) after all runs"

# --- machine-id persists across restart and differs between consoles -------
podman stop -t 2 "$C1" >/dev/null
podman start "$C1" >/dev/null
wait_session "$C1"
ID1R=$(run_ok "$C1" cat /etc/machine-id; printf '%s' "$LAST_OUT")
assert_eq "$ID1R" "$ID1" "machine-id changed across container restart"
assert_eq "$(podman exec -u 0 "$C1" cat /var/lib/oc-slot/root/machine-id)" "$ID1R" "state machine-id changed"
assert_eq "$(stat -c '%u:%g %a' "$STATE1")" "$STATE1_META" "P1: console state mount root owner/mode changed on restart"
pass "machine-id persistent across container restart"

# Profile saves follow profile A across stop and container restart.
rm -f "$HOME_A/.oc-test/report.txt"
run_ok "$C1" oc-profile pick a
run_ok "$C1" oc-profile launch steam 100
wait_report "$HOME_A/.oc-test/report.txt" "profile A save report after restart missing"
REPORT_R=$(cat "$HOME_A/.oc-test/report.txt")
assert_grep "$REPORT_R" '^existing_save: \[save-a\]$' "profile A save lost across stop/restart"
assert_grep "$REPORT_R" '^profile_own_save: \[save-a\]$' "profile A save changed after restart"
run_ok "$C1" oc-profile stop --timeout 10
pass "profile A save follows to the restarted console"

C2="${PREFIX}-c2"
APIDIR="$TMP/oc-api"
mkdir -p "$APIDIR"
chmod 0755 "$APIDIR"
start_api_server "$APIDIR/ocd.sock" "pong-a"
start_console "$C2" "$STATE2" "$PROFILES" "$LIB" "$HOSTDEV" 2 29292 "$APIDIR"
ID2=$(run_ok "$C2" cat /etc/machine-id; printf '%s' "$LAST_OUT")
[ "$ID2" != "$ID1" ] || fail "two consoles share the same machine-id"
assert_eq "$(podman exec -u 0 "$C2" cat /var/lib/oc-slot/root/machine-id)" "$ID2" "console 2 state machine-id"
assert_eq "$(stat -c '%u:%g %a' "$STATE2")" "$STATE2_META" "P1: console 2 state mount root owner/mode changed on start"
pass "machine-id differs between two consoles"

# L32: /run/oc-api is visible, read-only as a directory but connectable to
# the session; a socket recreated on the host is reachable; profiles never
# see or connect to it.
in_session "$C2" 'test -d /run/oc-api && test -r /run/oc-api && test -x /run/oc-api && ls -A /run/oc-api | grep -qx ocd.sock' \
    || fail "session cannot see /run/oc-api/ocd.sock"
if in_session "$C2" 'touch /run/oc-api/.oc-write-probe 2>/dev/null'; then
    fail "slot API directory is writable in the session"
fi
api_reply=$(in_session "$C2" 'python3 -c "import socket; s=socket.socket(socket.AF_UNIX); s.connect(\"/run/oc-api/ocd.sock\"); print(s.recv(16).decode(), end=\"\")"') \
    || fail "session cannot connect to /run/oc-api/ocd.sock"
assert_eq "$api_reply" "pong-a" "session got wrong slot API reply"
stop_api_server "$APIDIR/ocd.sock"
start_api_server "$APIDIR/ocd.sock" "pong-b"
api_reply=$(in_session "$C2" 'python3 -c "import socket; s=socket.socket(socket.AF_UNIX); s.connect(\"/run/oc-api/ocd.sock\"); print(s.recv(16).decode(), end=\"\")"') \
    || fail "session cannot connect to recreated /run/oc-api/ocd.sock"
assert_eq "$api_reply" "pong-b" "recreated host socket was not reachable"
pass "slot API visible read-only and connectable to session; host socket recreation works"

rm -f "$HOME_A/.oc-test/report.txt"
run_ok "$C2" oc-profile pick a
run_ok "$C2" oc-profile launch steam 100
wait_report "$HOME_A/.oc-test/report.txt" "API profile report missing"
API_REPORT=$(cat "$HOME_A/.oc-test/report.txt")
assert_grep "$API_REPORT" '^api_exists: no$' "profile sees /run/oc-api/ocd.sock"
assert_grep "$API_REPORT" '^api_connect: no$' "profile connects to /run/oc-api/ocd.sock"
assert_grep "$API_REPORT" '^/run/oc-api: \[\]$' "profile sees /run/oc-api content"
assert_not_grep "$API_REPORT" ' /run/oc-api ' \
    "profile mount namespace still mounts /run/oc-api"
run_ok "$C2" oc-profile stop --timeout 10
stop_api_server "$APIDIR/ocd.sock"
pass "slot API is hidden from profile processes"


# ======================= security attacks (L20 D1-D9) =======================

clear_hook() { # profile host dir
    rm -f "$1/.oc-hook" "$1/.oc-hook.done"
}
install_hook() { # host profile home, hook script path/content via stdin
    local home=$1
    clear_hook "$home"
    cat > "$home/.oc-hook"
}

C=$C1

# D8: decimal --timeout and range validation before doing anything.
run_ok "$C" oc-profile pick a
run_ok "$C" oc-profile stop --timeout 09
expect_rc 2 "$C" oc-profile stop --timeout 999999
expect_rc 2 "$C" oc-profile stop --timeout -1
run_ok "$C" oc-profile pick a
expect_rc 2 "$C" oc-profile stop --timeout 999999
parse_status "$C"
assert_eq "$S_PROFILE" "a" "out-of-range timeout must not stop the active profile"
run_ok "$C" oc-profile stop --timeout 5
pass "D8: --timeout parses decimal and rejects out-of-range before acting"

# D1: a profile plants symlinks in the shared/private runtime dir and old
# control paths; root must never write through them.
run_ok "$C" oc-profile pick a
hook_d1="$TMP/hook-d1"; mkdir -p "$hook_d1"
cat > "$hook_d1/hook" <<'EOF'
mkdir -p /tmp/xdg-player /run/oc-session/run 2>/dev/null || true
for f in /tmp/xdg-player/oc-profile-req.tmp /tmp/xdg-player/oc-profile-req \
         /tmp/xdg-player/oc-profile-resp.tmp /tmp/xdg-player/oc-profile-resp \
         /run/oc-session/run/oc-profile-req.tmp /run/oc-session/run/oc-profile-req \
         /run/oc-session/run/oc-profile-resp.tmp /run/oc-session/run/oc-profile-resp; do
    rm -f "$f" 2>/dev/null || true
    ln -s /run/oc-profiles/b/home/SECRET "$f" 2>/dev/null || true
done
mkdir -p "$HOME/.local/state/open-console" 2>/dev/null || true
for f in "$HOME/oc-profile-req.tmp" "$HOME/oc-profile-req" "$HOME/.local/state/open-console/oc-profile-resp.tmp"; do
    rm -f "$f" 2>/dev/null || true
    ln -s /run/oc-profiles/b/home/SECRET "$f" 2>/dev/null || true
done
EOF
install_hook "$HOME_A" < "$hook_d1/hook"
B_BEFORE=$(sha256sum "$PROFILES/b/home/SECRET")
G_BEFORE=$(podman exec -u 0 "$C" cat /run/oc-ctl/groups)
run_ok "$C" oc-profile launch steam 100
wait_for_file "$HOME_A/.oc-hook.done" "D1 hook did not run inside profile"
run_ok "$C" oc-profile launch steam 200
sleep 0.3
assert_eq "$(sha256sum "$PROFILES/b/home/SECRET")" "$B_BEFORE" "D1: profile symlink overwrote other profile file"
assert_eq "$(podman exec -u 0 "$C" cat /run/oc-ctl/groups)" "$G_BEFORE" "D1: profile symlink overwrote /run/oc-ctl/groups"
clear_hook "$HOME_A"
run_ok "$C" oc-profile stop --timeout 5
rm -rf "$hook_d1"
pass "D1: no file channel; symlinks planted by profile do not redirect root writes"

# D3: FIFO in the old file-channel paths and in the profile runtime does not
# hang launch; the helper lock wait is bounded with a one-line error.
run_ok "$C" oc-profile pick a
hook_fifo="$TMP/hook-fifo"; mkdir -p "$hook_fifo"
cat > "$hook_fifo/hook" <<'EOF'
mkdir -p /tmp/xdg-player /run/oc-session/run 2>/dev/null || true
for f in /tmp/xdg-player/oc-profile-req.tmp /tmp/xdg-player/oc-profile-req \
         /tmp/xdg-player/oc-profile-resp.tmp /tmp/xdg-player/oc-profile-resp \
         /tmp/xdg-player/steam.pid \
         /run/oc-session/run/oc-profile-req.tmp /run/oc-session/run/oc-profile-req \
         /run/oc-session/run/oc-profile-resp.tmp /run/oc-session/run/oc-profile-resp; do
    rm -f "$f" 2>/dev/null || true
    mkfifo "$f" 2>/dev/null || true
done
EOF
install_hook "$HOME_A" < "$hook_fifo/hook"
hook_rc=0
timeout 20 podman exec -u 0 "$C" oc-profile launch steam 100 >"$TMP/d3.out" 2>"$TMP/d3.err" || hook_rc=$?
[ "$hook_rc" = 0 ] || fail "D3: launch hung or failed with FIFOs planted (rc $hook_rc): $(cat "$TMP/d3.err")"
wait_for_file "$HOME_A/.oc-hook.done" "D3 hook did not run inside profile"
clear_hook "$HOME_A"
rm -rf "$hook_fifo"
# bounded lock wait
podman exec -d -u 0 "$C" sh -c 'exec flock /run/oc-ctl/lock sleep 8' >/dev/null 2>&1
sleep 0.3
t0=$(date +%s)
lrc=0
lout=$(podman exec -u 0 -e OC_LOCK_WAIT=1 "$C" oc-profile launch steam 100 2>"$TMP/lock.err") || lrc=$?
t1=$(date +%s)
assert_eq "$lrc" "2" "D3: lock timeout must exit 2"
[ $((t1 - t0)) -le 4 ] || fail "D3: lock wait not bounded (${t0}-${t1}s)"
[ "$(printf '%s\n' "$(cat "$TMP/lock.err")" | grep -c .)" = 1 ] || fail "D3: lock timeout error must be one line"
assert_grep "$(cat "$TMP/lock.err")" 'lock' "D3: lock timeout message unclear"
sleep 8
run_ok "$C" oc-profile stop --timeout 5
pass "D3: FIFOs do not hang launch; lock wait bounded with one-line error"

# D4: session has its own PID namespace/proc and cannot read root/ state.
run_ok "$C" oc-profile pick a
if ! podman exec -u 0 "$C" test -e /run/oc-ctl/session.pidns; then
    run_ok "$C" oc-profile stop --timeout 5
    fail "D4: session pid namespace is not pinned"
fi
profile_pid=$(podman exec -u 0 "$C" awk '{print $2}' /run/oc-ctl/active)
if in_session "$C" "cat /proc/$profile_pid/root/home/player/IDENTITY >/dev/null 2>&1"; then
    run_ok "$C" oc-profile stop --timeout 5
    fail "D4: session can read the active profile through /proc/<pid>/root"
fi
if in_session "$C" "ls /proc | grep -qx '$profile_pid'"; then
    run_ok "$C" oc-profile stop --timeout 5
    fail "D4: session PID namespace shows the active profile init PID"
fi
run_ok "$C" oc-profile stop --timeout 5
# planted machine-id symlink in session state must not be followed by root
ID_BEFORE=$(run_ok "$C" cat /etc/machine-id; printf '%s' "$LAST_OUT")
in_session "$C" "ln -sf /etc/passwd /var/lib/oc-slot/machine-id; mkdir -p /var/lib/oc-slot/root 2>/dev/null || true; ln -sf /etc/passwd /var/lib/oc-slot/root/machine-id 2>/dev/null || true" || true
podman stop -t 2 "$C" >/dev/null
podman start "$C" >/dev/null
wait_session "$C"
ID_AFTER=$(run_ok "$C" cat /etc/machine-id; printf '%s' "$LAST_OUT")
assert_eq "$ID_AFTER" "$ID_BEFORE" "D4: planted machine-id symlink changed the console machine-id"
pass "D4: session pid namespace isolated and root/ state split"

# D5: whiteouted appmanifest and opaque markers are cleaned; stale manifest
# copies/symlinks/FIFOs removed; saves kept.
run_ok "$C" oc-profile pick a
hook_d5="$TMP/hook-d5"; mkdir -p "$hook_d5"
cat > "$hook_d5/hook" <<'EOF'
rm -f /library/steamapps/appmanifest_200.acf
EOF
install_hook "$HOME_A" < "$hook_d5/hook"
run_ok "$C" oc-profile launch steam 100
wait_for_file "$HOME_A/.oc-hook.done" "D5 hook did not run inside profile"
clear_hook "$HOME_A"
run_ok "$C" oc-profile stop --timeout 5
rm -rf "$hook_d5"
# whiteout / whiteout-like entries in profile layer: character special file is
# created by overlayfs when the profile deletes appmanifest_200 above.
run_ok "$C" oc-profile pick a
run_ok "$C" oc-profile launch steam 100
wait_report "$HOME_A/.oc-test/report.txt" "D5 report missing"
REPORT=$(cat "$HOME_A/.oc-test/report.txt")
assert_grep "$REPORT" '^appmanifest_200: 1$' "D5: appmanifest whiteout still hides PC library manifest"
run_ok "$C" oc-profile stop --timeout 5
# stale symlink and FIFO named appmanifest_*.acf must be removed, save kept.
ln -sf compatdata/100/pfx/profile-seed.dat "$PROFILES/a/lib-upper/appmanifest_888.acf"
mkfifo "$PROFILES/a/lib-upper/appmanifest_777.acf"
run_ok "$C" oc-profile pick a
[ ! -e "$PROFILES/a/lib-upper/appmanifest_888.acf" ] && [ ! -L "$PROFILES/a/lib-upper/appmanifest_888.acf" ] \
    || fail "D5: appmanifest symlink not removed"
[ ! -e "$PROFILES/a/lib-upper/appmanifest_777.acf" ] || fail "D5: appmanifest FIFO not removed"
[ -f "$PROFILES/a/lib-upper/compatdata/100/pfx/profile-seed.dat" ] || fail "D5: profile save deleted with stale manifests"
run_ok "$C" oc-profile stop --timeout 5
# whiteout of common/ and opaque marker on the upper root via a fresh profile.
podman exec -u 0 "$C" sh -euc '
    mkdir -p /run/oc-profiles/w/lib-work/attack
    mount -t overlay attack -o lowerdir=/run/oc-library,upperdir=/run/oc-profiles/w/lib-upper,workdir=/run/oc-profiles/w/lib-work/attack,userxattr /mnt
    rm -rf /mnt/common
    umount /mnt
'
run_ok "$C" oc-profile pick w
run_ok "$C" oc-profile launch steam 100
wait_report "$PROFILES/w/home/.oc-test/report.txt" "D5 w report missing"
REPORT=$(cat "$PROFILES/w/home/.oc-test/report.txt")
assert_grep "$REPORT" '^common_exists: yes$' "D5: whiteout of common hides PC library common"
assert_grep "$REPORT" '^game_present: yes$' "D5: game missing after common whiteout cleanup"
run_ok "$C" oc-profile stop --timeout 5
podman exec -u 0 "$C" sh -euc 'setfattr -n user.overlay.opaque -v y /run/oc-profiles/w/lib-upper'
run_ok "$C" oc-profile pick w
run_ok "$C" oc-profile launch steam 100
wait_report "$PROFILES/w/home/.oc-test/report.txt" "D5 opaque report missing"
REPORT=$(cat "$PROFILES/w/home/.oc-test/report.txt")
assert_grep "$REPORT" '^appmanifest_100: 1$' "D5: opaque marker hides PC library"
assert_grep "$REPORT" '^game_present: yes$' "D5: game missing after opaque marker cleanup"
run_ok "$C" oc-profile stop --timeout 5
pass "D5: appmanifest whiteouts/symlinks/FIFOs and common/opaque markers handled; saves kept"

# D7: symlinks in lib-upper/lib-work components are refused before any
# mkdir/chown/mount; the symlink target is untouched.
S_BEFORE=$(find "$PROFILES/b/home" -printf '%y %m %s %p %l\n' | LC_ALL=C sort)
expect_rc 4 "$C" oc-profile pick s
expect_rc 4 "$C" oc-profile pick s2
parse_status "$C"
assert_eq "$S_PROFILE" "-" "D7: symlink profile must not become active"
[ "$(find "$PROFILES/b/home" -printf '%y %m %s %p %l\n' | LC_ALL=C sort)" = "$S_BEFORE" ] \
    || fail "D7: symlink in profile layer modified the symlink target"
pass "D7: symlinks in lib-upper/lib-work refused fail-closed"

# Planted symlinks for per-profile compatdata/shadercache are refused.
expect_rc 4 "$C" oc-profile pick cs
expect_rc 4 "$C" oc-profile pick sh
expect_rc 4 "$C" oc-profile pick ls
pass "planted compatdata/shadercache symlinks refused fail-closed"

# D1/D6: oc-socket-bind refuses symlink and FIFO sources.
podman exec -u 0 "$C" sh -euc '
    rm -f /run/oc-ctl/sock-src /run/oc-ctl/sock-fifo /run/oc-ctl/sock-dst /run/oc-ctl/sock-link
    : > /run/oc-ctl/sock-dst
    ln -s /etc/passwd /run/oc-ctl/sock-link
    mkfifo /run/oc-ctl/sock-fifo
    if /usr/local/lib/oc-profile/oc-socket-bind /run/oc-ctl/sock-link /run/oc-ctl/sock-dst; then exit 1; fi
    if /usr/local/lib/oc-profile/oc-socket-bind /run/oc-ctl/sock-fifo /run/oc-ctl/sock-dst; then exit 1; fi
'
pass "D6: socket binder refuses symlink and FIFO sources"

# D9: host setup README has the fixed prerequisites/check commands and states
# that the rule file name must sort before the spike's rule.
grep -qF 'grep "^$USER:" /etc/subgid' "$DIR/host/README.md"     || fail "D9: host README does not use grep ^\$USER: /etc/subgid"
if grep -qF 'getent subgid' "$DIR/host/README.md"; then
    fail "D9: host README still uses getent subgid"
fi
if grep -qF 'udevadm test' "$DIR/host/README.md"; then
    fail "D9: host README still uses udevadm test"
fi
grep -qF 'udevadm info --query=property --name=' "$DIR/host/README.md"     || fail "D9: host README does not check a real event node"
grep -qF 'must sort before' "$DIR/host/README.md"     || fail "D9: host README does not state the rule filename ordering"
pass "D9: host README prerequisites, real-event check and ordering note"

# L22: profile ids allow underscore, and status --json reports busy while
# another operation holds the lock, without blocking or disturbing it.
run_ok "$C" oc-profile pick a_b
parse_status "$C"
assert_eq "$S_PROFILE" "a_b" "underscore profile id rejected"
assert_eq "$S_BUSY" "false" "busy after pick"
run_ok "$C" oc-profile stop --timeout 5
expect_rc 2 "$C" oc-profile pick Bad
expect_rc 2 "$C" oc-profile pick a.b
pass "L22: profile id rule [a-z0-9][a-z0-9_-]{0,31}"

run_ok "$C" oc-profile pick a_b
run_ok "$C" oc-profile stop --timeout 5
# A slow lock holder (like an in-flight pick); status sees busy, returns
# quickly, and a concurrent pick still succeeds after the holder releases.
podman exec -d -u 0 "$C" sh -c 'exec flock /run/oc-ctl/lock sleep 2' >/dev/null 2>&1
busy_seen=0
for _ in $(seq 1 50); do
    parse_status "$C"
    if [ "$S_BUSY" = "true" ]; then busy_seen=1; break; fi
    sleep 0.05
done
assert_eq "$busy_seen" "1" "busy not reported while lock is held"
t0=$(date +%s)
parse_status "$C"
t1=$(date +%s)
assert_eq "$S_BUSY" "true" "status busy during holder"
[ $((t1 - t0)) -lt 2 ] || fail "status blocked while lock held"
# Concurrent pick waits for the lock and succeeds while status polls.
( podman exec -u 0 "$C" oc-profile pick a >"$TMP/busy-pick.out" 2>"$TMP/busy-pick.err"; echo $? >"$TMP/busy-pick.rc" ) &
busy_pick=$!
for _ in $(seq 1 15); do parse_status "$C"; done
wait "$busy_pick"
assert_eq "$(cat "$TMP/busy-pick.rc")" "0" "concurrent pick failed while status polled: $(cat "$TMP/busy-pick.err")"
parse_status "$C"
assert_eq "$S_PROFILE" "a" "concurrent pick result"
assert_eq "$S_BUSY" "false" "busy after pick completed"
run_ok "$C" oc-profile stop --timeout 5
# After a failed pick busy is false.
expect_rc 4 "$C" oc-profile pick bad
parse_status "$C"
assert_eq "$S_BUSY" "false" "busy after failed pick"
# Kill a podman exec client while its pick waits on the lock; the helper
# exits/releases eventually and status must return to not busy.
podman exec -d -u 0 "$C" sh -c 'exec flock /run/oc-ctl/lock sleep 2' >/dev/null 2>&1
for _ in $(seq 1 50); do parse_status "$C"; [ "$S_BUSY" = "true" ] && break; sleep 0.05; done
podman exec -u 0 "$C" oc-profile pick a_b >/dev/null 2>&1 &
killed_client=$!
sleep 0.3
kill -KILL "$killed_client" 2>/dev/null || true
wait "$killed_client" 2>/dev/null || true
busy_clear=0
for _ in $(seq 1 100); do
    parse_status "$C"
    if [ "$S_BUSY" = "false" ]; then busy_clear=1; break; fi
    sleep 0.1
done
assert_eq "$busy_clear" "1" "busy stuck after killed podman exec client"
if [ "$S_PROFILE" != "-" ]; then run_ok "$C" oc-profile stop --timeout 5; fi
parse_status "$C"
assert_eq "$S_BUSY" "false" "busy after cleanup following killed client"
pass "L22: status busy true during lock, fast, false after success/failure/killed client"

# P2: killing oc-profile at several points during pick leaves a pending
# record that status reports (profile named, running false, busy false), and
# stop cleans processes, mounts and pins so the next pick works.
run_ok "$C" oc-profile stop --timeout 5 || true
for mode in pending ready pinned; do
    killed=0
    for _ in 1 2 3; do
        run_ok "$C" oc-profile stop --timeout 5 >/dev/null 2>&1 || true
        if run_killed_pick "$C" a "$mode"; then killed=1; break; fi
    done
    [ "$killed" = 1 ] || fail "P2: could not kill pick at point '$mode'"
    parse_status "$C"
    assert_eq "$S_PROFILE" "a" "P2 ($mode): status must name the pending profile"
    assert_eq "$S_RUNNING" "false" "P2 ($mode): pending profile running must be false"
    assert_eq "$S_BUSY" "false" "P2 ($mode): busy must be false after the killed helper"
    run_ok "$C" oc-profile stop --timeout 5
    parse_status "$C"
    assert_eq "$S_PROFILE" "-" "P2 ($mode): stop did not clear pending state"
    assert_eq "$S_BUSY" "false" "P2 ($mode): busy after pending cleanup"
    if podman exec -u 0 "$C" sh -c 'grep -qE " /run/oc-ctl/profile\.(mnt|pidns) " /proc/self/mountinfo || [ -e /run/oc-ctl/profile.mnt ] || [ -e /run/oc-ctl/profile.pidns ] || [ -e /run/oc-ctl/pending ]'; then
        fail "P2 ($mode): stop left pending state, mounts or pins"
    fi
    if no_profile_pids "$C" >/dev/null 2>&1; then
        fail "P2 ($mode): stop left pending pick processes alive"
    fi
    run_ok "$C" oc-profile pick a
    parse_status "$C"
    assert_eq "$S_PROFILE" "a" "P2 ($mode): pick after cleanup failed to activate"
    assert_eq "$S_RUNNING" "true" "P2 ($mode): profile not running after cleanup"
    run_ok "$C" oc-profile stop --timeout 5
done
pass "P2: killed pick leaves status pending, stop cleans processes/mounts/pins, next pick works"

# P4: a whiteout below a directory whose name has a newline followed by
# another profile's path must not redirect cleanup outside the layer.
P4_LIB_BEFORE=$(lib_snapshot "$LIB")
run_ok "$C" oc-profile pick a
p4_target="/library/steamapps/common/Steamworks Shared/${WEIRD_NL}/run/oc-profiles/b/home/victim/target"
{
    printf 'rm -f -- "%s"\n' "$p4_target"
} > "$HOME_A/.oc-hook"
rm -f "$HOME_A/.oc-hook.done"
run_ok "$C" oc-profile launch steam 100
wait_for_file "$HOME_A/.oc-hook.done" "P4 hook did not run inside profile"
clear_hook "$HOME_A"
run_ok "$C" oc-profile stop --timeout 5
run_ok "$C" oc-profile pick a
[ -f "$PROFILES/b/home/victim/target" ] && [ "$(cat "$PROFILES/b/home/victim/target")" = "VICTIM-B-TARGET" ] \
    || fail "P4: cleanup followed a newline path and deleted another profile's file"
chars=$(podman exec -u 0 "$C" sh -c 'find /run/oc-profiles/a/lib-upper/common -xdev -type c -print0 | wc -c' | tr -d '[:space:]')
assert_eq "$chars" "0" "P4: whiteout below newline directory was not removed"
run_ok "$C" oc-profile stop --timeout 5
[ "$(lib_snapshot "$LIB")" = "$P4_LIB_BEFORE" ] || fail "P4: weird lower path changed the library"
pass "P4: newline path cleanup stays inside the profile layer"

# P3: the session PID 1 is oc-reaper (reaps orphans); container stop is prompt.
pid1cmd=$(podman exec -u 0 "$C" nsenter --mount=/run/oc-ctl/session.mnt --pid=/run/oc-ctl/session.pidns -- cat /proc/1/cmdline | tr '\0' ' ')
case "$pid1cmd" in
    *oc-reaper*) ;;
    *) fail "P3: session PID 1 is not oc-reaper: $pid1cmd" ;;
esac
in_session "$C" 'sleep 0.3 </dev/null >/dev/null 2>&1 & exit 0' || true
sleep 0.8
zombies=$(podman exec -u 0 "$C" nsenter --mount=/run/oc-ctl/session.mnt --pid=/run/oc-ctl/session.pidns -- sh -c '
    for p in /proc/[0-9]*; do
        st=$(awk "/^State:/{print \\$2; exit}" "$p/status" 2>/dev/null || true)
        [ "$st" = Z ] && echo "${p#/proc/}"
    done
    exit 0')
assert_eq "$zombies" "" "P3: orphaned child left as zombie (session PID 1 did not reap)"
pass "P3: session oc-reaper reaps orphaned children"
t0=$(date +%s)
timeout 8 podman stop -t 4 "$C2" >/dev/null || fail "P3: container stop failed or timed out"
t1=$(date +%s)
[ $((t1 - t0)) -le 5 ] || fail "P3: container stop was not prompt"
C2_STOP_RC=$(podman inspect -f '{{.State.ExitCode}}' "$C2")
assert_eq "$C2_STOP_RC" "0" "requested TERM stop must exit 0"
pass "P3: container stop ends promptly and exits 0"

# L30/R4: a crashed session makes the console exit non-zero.
CRASH_C="${PREFIX}-crash"
CRASH_STATE="$TMP/crashstate"
mkdir -p "$CRASH_STATE"
start_console "$CRASH_C" "$CRASH_STATE" "$PROFILES" "$LIB" "$HOSTDEV" 4 29589
printf 'crash\n' > "$CRASH_STATE/session/crash-session"
crash_running=true
for _ in $(seq 1 100); do
    crash_running=$(podman inspect -f '{{.State.Running}}' "$CRASH_C" 2>/dev/null || echo false)
    [ "$crash_running" = false ] && break
    sleep 0.1
done
assert_eq "$crash_running" "false" "crashed session did not end the console"
crash_rc=$(podman inspect -f '{{.State.ExitCode}}' "$CRASH_C")
assert_eq "$crash_rc" "7" "crashed session status was not propagated"
pass "crashed session exits the console with the session status ($crash_rc)"

# D2: the real session script generates a random Sunshine web UI password,
# stores it 0600 under session/, never logs it, and Sunshine accepts it and
# rejects slot/slot. Run with pixman (no GPU) in a throwaway console.
REAL_C="${PREFIX}-real"
REAL_STATE="$TMP/realstate"
REAL_REALPROFILES="$TMP/realprofiles"
mkdir -p "$REAL_STATE" "$REAL_REALPROFILES"
REAL_STATE_META=$(stat -c '%u:%g %a' "$REAL_STATE")
CONTAINERS+=("$REAL_C")
podman run -d --name "$REAL_C" \
    --userns=keep-id --user 0 --security-opt no-new-privileges \
    --cap-add SYS_ADMIN --init --network=none \
    -e OC_CONSOLE=3 -e OC_PORT=29389 -e OC_NAME="Real Password Test" \
    -e OC_SLOT_TAG=oc-console-3 -e OC_SLOT_GID=2013 -e OC_CONTRACT=5 -e WLR_RENDERER=pixman \
    -v "$REAL_STATE:/var/lib/oc-slot" \
    -v "$REAL_REALPROFILES:/run/oc-profiles" \
    -v "$LIB:/run/oc-library:ro" \
    -v "$HOSTDEV:/run/oc-host-dev:ro" \
    "$PRODUCT_IMAGE" >/dev/null
for _ in $(seq 1 100); do
    [ -f "$REAL_STATE/session/sunshine-web-password" ] && break
    sleep 0.2
done
[ -f "$REAL_STATE/session/sunshine-web-password" ] || fail "D2: session did not generate sunshine-web-password under session/"
PASSFILE="$REAL_STATE/session/sunshine-web-password"
assert_eq "$(stat -c '%u:%g %a' "$REAL_STATE")" "$REAL_STATE_META" "P1: state mount root owner/mode changed on start"
assert_eq "$(stat -c '%a' "$PASSFILE")" "600" "D2: password file mode"
assert_eq "$(stat -c '%U' "$PASSFILE")" "$(id -un)" "D2: password file owner should be host user"
PASS=$(cat "$PASSFILE")
[ "${#PASS}" -ge 16 ] || fail "D2: password too short"
[ "$PASS" != "slot" ] || fail "D2: password is still slot"
if grep -RF --exclude="sunshine-web-password" -- "$PASS" "$REAL_STATE/session" >/dev/null 2>&1; then
    fail "D2: password printed in session logs/state"
fi
if podman logs "$REAL_C" 2>&1 | grep -F -- "$PASS" >/dev/null 2>&1; then
    fail "D2: password printed in container logs"
fi
web_ready=0
code=""
for _ in $(seq 1 100); do
    code=$(podman exec -u 0 "$REAL_C" curl -sk --max-time 2 -o /dev/null -w '%{http_code}' "https://127.0.0.1:29390/" 2>/dev/null || true)
    case "$code" in
        [1-9][0-9][0-9]) web_ready=1; break ;;
    esac
    sleep 0.2
done
[ "$web_ready" = 1 ] || {
    podman logs "$REAL_C" >&2 || true
    find "$REAL_STATE/session" -maxdepth 4 -type f -printf '%m %p
' >&2 2>/dev/null || true
    fail "D2: Sunshine web UI did not come up (last HTTP code '$code')"
}
good_code=$(podman exec -u 0 "$REAL_C" curl -sk --max-time 3 -o /dev/null -w '%{http_code}' -u "slot:$PASS" "https://127.0.0.1:29390/" 2>/dev/null || true)
bad_code=$(podman exec -u 0 "$REAL_C" curl -sk --max-time 3 -o /dev/null -w '%{http_code}' -u "slot:slot" "https://127.0.0.1:29390/" 2>/dev/null || true)
case "$good_code" in
    401|000|"") fail "D2: Sunshine rejected the generated password (HTTP $good_code)" ;;
esac
assert_eq "$bad_code" "401" "D2: Sunshine accepted slot/slot"
REAL_ID1=$(run_ok "$REAL_C" cat /etc/machine-id; printf '%s' "$LAST_OUT")

# P1: the host user owns the state mount root and can chmod it; a second
# start keeps machine-id and password and leaves owner/mode alone.
chmod 700 "$REAL_STATE"
assert_eq "$(stat -c '%a' "$REAL_STATE")" "700" "P1: host chmod 700 on state dir failed"
podman stop -t 5 "$REAL_C" >/dev/null
assert_eq "$(stat -c '%u' "$REAL_STATE")" "$(id -u)" "P1: state mount root owner changed after stop"
assert_eq "$(stat -c '%a' "$REAL_STATE")" "700" "P1: state mount root mode changed after stop"
podman start "$REAL_C" >/dev/null
wait_session "$REAL_C"
for _ in $(seq 1 100); do
    [ -s "$REAL_STATE/session/sunshine-web-password" ] && break
    sleep 0.1
done
assert_eq "$(stat -c '%u' "$REAL_STATE")" "$(id -u)" "P1: state mount root owner changed on second start"
assert_eq "$(stat -c '%a' "$REAL_STATE")" "700" "P1: state mount root mode changed on second start"
[ "$(cat "$PASSFILE")" = "$PASS" ] || fail "P1: web UI password changed across restart"
REAL_ID2=$(run_ok "$REAL_C" cat /etc/machine-id; printf '%s' "$LAST_OUT")
assert_eq "$REAL_ID2" "$REAL_ID1" "P1: machine-id changed across restart"
[ -r "$PASSFILE" ] || fail "P1: host user cannot read password file"
pass "P1: state mount root untouched, host chmod works, second start keeps identity/password"

# P1: a state dir left by 5e2f6f2 (mount root owned by the container subuid)
# still starts without migration; host can still read the password via 0755.
podman stop -t 5 "$REAL_C" >/dev/null
podman run --rm --userns=keep-id --user 0 -v "$REAL_STATE:/state" \
    --entrypoint /bin/sh "$PRODUCT_IMAGE" -c 'chmod 755 /state && chown 0:0 /state' >/dev/null
podman start "$REAL_C" >/dev/null
wait_session "$REAL_C"
for _ in $(seq 1 100); do
    [ -s "$PASSFILE" ] && break
    sleep 0.1
done
[ -r "$PASSFILE" ] || fail "P1 legacy state: host cannot read password"
[ "$(cat "$PASSFILE")" = "$PASS" ] || fail "P1 legacy state: password changed"
assert_eq "$(run_ok "$REAL_C" cat /etc/machine-id; printf '%s' "$LAST_OUT")" "$REAL_ID1" "P1 legacy state: machine-id changed"
pass "P1: legacy 5e2f6f2 state dir starts without migration"
pass "D2: random Sunshine password accepted, slot/slot rejected, not logged"

# D7: labwc or Sunshine dying at any moment (before ready, right after ready
# and later) ends the real session with an error and the console exits
# non-zero within a bounded time. Requested stop still exits 0.
wait_real_stopped() { # container
    local c=$1 running=true
    for _ in $(seq 1 50); do
        running=$(podman inspect -f '{{.State.Running}}' "$c" 2>/dev/null || echo false)
        [ "$running" = false ] && return 0
        sleep 0.1
    done
    return 1
}
kill_real_early() { # target
    local target=$1
    podman start "$REAL_C" >/dev/null
    podman exec -u 0 "$REAL_C" sh -c '
        target=$1
        i=0
        while [ "$i" -lt 1000 ]; do
            p=$(pgrep -x "$target" | head -n 1 || true)
            if [ -n "$p" ]; then
                kill -KILL "$p" 2>/dev/null || true
                exit 0
            fi
            sleep 0.01
            i=$((i + 1))
        done
        exit 1
    ' sh "$target" >/dev/null || fail "D7: $target did not appear for early kill"
}
for round in 1 2; do
    for target in labwc sunshine; do
        kill_real_early "$target"
        wait_real_stopped "$REAL_C" || fail "D7 round $round: console stayed running after early $target kill"
        rc=$(podman inspect -f '{{.State.ExitCode}}' "$REAL_C")
        [ "$rc" != 0 ] || { podman logs "$REAL_C" >&2 || true; fail "D7 round $round: early $target death exited 0"; }
        assert_grep "$(podman logs "$REAL_C" 2>&1 || true)" "$target exited" "D7 round $round: early $target death was silent"

        podman start "$REAL_C" >/dev/null
        wait_session "$REAL_C"
        podman exec -u 0 "$REAL_C" pkill -KILL -x "$target" >/dev/null 2>&1 \
            || fail "D7 round $round: cannot kill $target right after ready"
        wait_real_stopped "$REAL_C" || fail "D7 round $round: console stayed running after $target kill right after ready"
        rc=$(podman inspect -f '{{.State.ExitCode}}' "$REAL_C")
        [ "$rc" != 0 ] || { podman logs "$REAL_C" >&2 || true; fail "D7 round $round: $target death right after ready exited 0"; }

        podman start "$REAL_C" >/dev/null
        wait_session "$REAL_C"
        sleep 0.5
        podman exec -u 0 "$REAL_C" pkill -KILL -x "$target" >/dev/null 2>&1 \
            || fail "D7 round $round: cannot kill later $target"
        wait_real_stopped "$REAL_C" || fail "D7 round $round: console stayed running after later $target kill"
        rc=$(podman inspect -f '{{.State.ExitCode}}' "$REAL_C")
        [ "$rc" != 0 ] || { podman logs "$REAL_C" >&2 || true; fail "D7 round $round: later $target death exited 0"; }
        assert_grep "$(podman logs "$REAL_C" 2>&1 || true)" "$target exited" "D7 round $round: later $target death was silent"
    done
done
pass "D7: real session ends non-zero within bounds when labwc or Sunshine dies at any tested moment"

podman start "$REAL_C" >/dev/null
wait_session "$REAL_C"
podman stop -t 4 "$REAL_C" >/dev/null || fail "D7: requested stop of real session failed"
wait_real_stopped "$REAL_C" || fail "D7: requested stop left console running"
real_stop_rc=$(podman inspect -f '{{.State.ExitCode}}' "$REAL_C")
assert_eq "$real_stop_rc" "0" "requested stop of real session must exit 0"
pass "D7: requested stop of real session exits 0"

# Requested stop with an active profile must first shut Steam down through
# oc-profile stop (bounded), then stop the session, and exit 0.
STOP_C="${PREFIX}-stop"
STOP_STATE="$TMP/stopstate"
mkdir -p "$STOP_STATE"
LIB_MISSING="$TMP/Steam Library Missing"
cp -a "$LIB" "$LIB_MISSING"
rm -rf "$LIB_MISSING/compatdata" "$LIB_MISSING/shadercache"
start_console "$STOP_C" "$STOP_STATE" "$PROFILES" "$LIB_MISSING" "$HOSTDEV" 5 29889
rm -f "$PROFILES/m/home/.oc-test/report.txt"
run_ok "$STOP_C" oc-profile pick m
run_ok "$STOP_C" oc-profile launch steam 100
wait_report "$PROFILES/m/home/.oc-test/report.txt" "missing-library launch report missing"
REPORT_M=$(cat "$PROFILES/m/home/.oc-test/report.txt")
assert_grep "$REPORT_M" '^saved_game: \[missing\]$' "missing library leaked old compatdata"
assert_grep "$REPORT_M" '^pc_save: \[missing\]$' "missing library showed PC save"
assert_grep "$REPORT_M" '^compat_write: rc=0$' "missing library compatdata not writable"
assert_grep "$REPORT_M" '^shadercache_write: rc=0$' "missing library shadercache not writable"
assert_grep "$REPORT_M" '^profile_own_save: \[save-m\]$' "missing library own save missing"
assert_grep "$REPORT_M" '^profile_own_cache: \[cache-m\]$' "missing library own cache missing"
assert_grep "$REPORT_M" '^private_write: rc=0$' "missing library private write failed"
assert_grep "$REPORT_M" '^rename_shadercache: rc=0$' "missing library rename shadercache failed"
assert_grep "$REPORT_M" '^rename_workshop: rc=0$' "missing library rename workshop failed"
assert_grep "$REPORT_M" '^libraryfolders_write: rc=0$' "missing library libraryfolders write failed"
assert_grep "$REPORT_M" '^libraryfolders_rename: rc=0$' "missing library libraryfolders rename failed"
[ -f "$PROFILES/m/lib-upper/compatdata/100/pfx/created-by-profile.dat" ] \
    || fail "missing-library compatdata write not in profile lib-upper"
[ -f "$PROFILES/m/lib-upper/shadercache/100/profile-cache.dat" ] \
    || fail "missing-library shadercache write not in profile lib-upper"
run_ok "$STOP_C" oc-profile stop --timeout 10
pass "private-lower profile data works when the PC library lacks compatdata/shadercache"
rm -f "$HOME_A/.oc-test-stubborn"
: > "$HOME_A/fake-steam.log"
run_ok "$STOP_C" oc-profile pick a
run_ok "$STOP_C" oc-profile launch steam 100
wait_log_grep "$HOME_A/fake-steam.log" 'steam://rungameid/100' \
    "fake Steam did not receive launch before stop"
t0=$(date +%s)
timeout 45 podman stop -t 40 "$STOP_C" >/dev/null \
    || fail "podman stop -t 40 with active profile failed or timed out"
t1=$(date +%s)
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' \
    "podman stop did not ask Steam to shut down"
assert_eq "$(podman inspect -f '{{.State.Running}}' "$STOP_C")" "false" "active-profile stop left container running"
assert_eq "$(podman inspect -f '{{.State.ExitCode}}' "$STOP_C")" "0" "active-profile stop did not exit 0"
pass "podman stop with active profile shuts Steam down and exits 0 (${t0}-${t1}s)"

# Requested stop with a hung Steam still ends within the documented bound.
podman start "$STOP_C" >/dev/null
wait_session "$STOP_C"
run_ok "$STOP_C" oc-profile pick a
touch "$HOME_A/.oc-test-stubborn"
: > "$HOME_A/fake-steam.log"
run_ok "$STOP_C" oc-profile launch steam 100
wait_log_grep "$HOME_A/fake-steam.log" 'steam://rungameid/100' \
    "fake Steam did not receive launch before hung stop"
podman exec -u 0 "$STOP_C" sh -c 'echo 1000 > /run/oc-ctl/test-client-close-timeout-ms'
t0=$(date +%s)
timeout 45 podman stop -t 40 "$STOP_C" >/dev/null \
    || fail "podman stop -t 40 with hung Steam failed or timed out"
t1=$(date +%s)
[ $((t1 - t0)) -le 34 ] || fail "hung Steam stop exceeded bound (${t0}-${t1}s)"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' \
    "hung-Steam stop did not ask Steam to shut down"
assert_eq "$(podman inspect -f '{{.State.ExitCode}}' "$STOP_C")" "0" "hung-Steam stop did not exit 0"
rm -f "$HOME_A/.oc-test-stubborn"
pass "podman stop with hung Steam still ends within bound (${t0}-${t1}s)"

# A held helper lock must not block the stop: it continues and ends 0.
podman start "$STOP_C" >/dev/null
wait_session "$STOP_C"
run_ok "$STOP_C" oc-profile pick a
: > "$HOME_A/fake-steam.log"
run_ok "$STOP_C" oc-profile launch steam 100
wait_log_grep "$HOME_A/fake-steam.log" 'steam://rungameid/100' \
    "fake Steam did not receive launch before locked stop"
podman exec -d -u 0 "$STOP_C" sh -c 'exec flock /run/oc-ctl/lock sleep 5' >/dev/null 2>&1
sleep 0.3
t0=$(date +%s)
timeout 25 podman stop -t 20 "$STOP_C" >/dev/null \
    || fail "podman stop with held lock failed or timed out"
t1=$(date +%s)
[ $((t1 - t0)) -le 20 ] || fail "stop with held lock exceeded bound (${t0}-${t1}s)"
assert_eq "$(podman inspect -f '{{.State.ExitCode}}' "$STOP_C")" "0" "locked stop did not exit 0"
pass "podman stop with held helper lock ends 0 within bound (${t0}-${t1}s)"

# Stop during an in-flight launch: the stop helper waits for the launch lock
# instead of skipping the Steam shutdown. Warm Steam first so launch holds the
# lock on a hung URL request.
podman start "$STOP_C" >/dev/null
wait_session "$STOP_C"
run_ok "$STOP_C" oc-profile pick a
rm -f "$HOME_A/.oc-test-stubborn" "$HOME_A/.oc-test-request-hang" "$HOME_A/.oc-test/report.txt"
run_ok "$STOP_C" oc-profile launch steam 100
wait_report "$HOME_A/.oc-test/report.txt" "warmup launch report missing before stop-during-launch"
touch "$HOME_A/.oc-test-request-hang"
: > "$HOME_A/fake-steam.log"
podman exec -u 0 "$STOP_C" oc-profile launch steam 200 >"$TMP/launch-stop.out" 2>"$TMP/launch-stop.err" &
launch_client=$!
wait_log_grep "$HOME_A/fake-steam.log" '^invoke steam://rungameid/200$' \
    "launch during stop did not reach the Steam request"
t0=$(date +%s)
timeout 45 podman stop -t 40 "$STOP_C" >/dev/null \
    || fail "podman stop during launch failed or timed out"
t1=$(date +%s)
wait "$launch_client" 2>/dev/null || true
rm -f "$HOME_A/.oc-test-request-hang"
assert_grep "$(cat "$HOME_A/fake-steam.log" 2>/dev/null || true)" 'invoke -shutdown' \
    "stop during launch skipped Steam shutdown"
assert_eq "$(podman inspect -f '{{.State.ExitCode}}' "$STOP_C")" "0" "stop during launch did not exit 0"
pass "podman stop during launch outwaits the lock and shuts Steam down (${t0}-${t1}s)"

# --- T6b2: source-neutral game state and closing ---------------------------
STATE3="$TMP/state3"
mkdir -p "$STATE3"
C3="${PREFIX}-c3"
GAME_API_DIR="$TMP/game-api"
GAME_API_LOG="$TMP/game-api.log"
mkdir -p "$GAME_API_DIR"
chmod 0755 "$GAME_API_DIR"
: > "$GAME_API_LOG"
python3 "$TMP/game-api.py" "$GAME_API_DIR/ocd.sock" "$GAME_API_LOG" >/dev/null 2>&1 &
GAME_API_PID=$!
EXTRA_PIDS+=("$GAME_API_PID")
for _ in $(seq 1 80); do [ -S "$GAME_API_DIR/ocd.sock" ] && break; sleep 0.05; done
[ -S "$GAME_API_DIR/ocd.sock" ] || fail "T6b2 game API test server did not start"
rm -rf "$HOME_A/.oc-test"
rm -f "$HOME_A"/.oc-test-game "$HOME_A"/.oc-test-game-cmd "$HOME_A"/.oc-test-source-cmd \
    "$HOME_A"/.oc-test-steam-kill "$HOME_A"/.oc-test-boot-delay \
    "$HOME_A"/.oc-test-cold-lost-url "$HOME_A"/.oc-test-request-fail \
    "$HOME_A"/.oc-test-request-hang "$HOME_A"/.oc-test-stubborn \
    "$HOME_A"/.oc-test-no-confirm "$HOME_A"/.oc-test-warm-drop-once
rm -rf "$HOME_A/.local/share/Steam/logs"
: > "$HOME_A/fake-steam.log"
start_console "$C3" "$STATE3" "$PROFILES" "$LIB" "$HOSTDEV" 4 29689 "$GAME_API_DIR"
run_ok "$C3" oc-profile pick a
game_state_of "$C3"
assert_eq "$GAME_STATE" "-" "initial game state absent"

write_game_cmd() { # body
    cat > "$HOME_A/.oc-test-game-cmd"
    chmod 0755 "$HOME_A/.oc-test-game-cmd"
}

touch "$HOME_A/.oc-test-game"
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
echo 3 > "$HOME_A/.oc-test-boot-delay"
run_ok "$C3" oc-profile launch steam 100
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "T6b2 cold launch not queued"
wait_game_state "$C3" steam 100 opening 30
sleep 1.2
game_state_of "$C3"
assert_eq "$GAME_STATE" "opening" "opening failed by time alone before Steam was ready"
wait_game_state "$C3" steam 100 running 60
pass "T6b2 cold Steam stays opening (no time cut) and becomes running when the reaper starts the game"
rm -f "$HOME_A/.oc-test-boot-delay"
run_ok "$C3" oc-profile close-game --timeout 5
assert_grep "$LAST_OUT" '^outcome=closed$' "closing running game did not report closed"
wait_game_absent "$C3" 60
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "closing game did not close its Steam client"
assert_eq "$(grep -c 'invoke -gamepadui' "$HOME_A/fake-steam.log")" "1" "closing game restarted Steam"
if podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "closing game left the client running"
fi
pass "T6b2 closing the game closes its Steam client completely"

write_game_cmd <<'GCMD'
#!/bin/bash
sleep 0.8
exit 0
GCMD
: > "$HOME_A/fake-steam.log"
run_ok "$C3" oc-profile launch steam 200
wait_game_state "$C3" steam 200 running 30
wait_game_absent "$C3" 80
assert_eq "$(grep -c 'invoke -gamepadui' "$HOME_A/fake-steam.log" || true)" "1" "game exit did not start the client cold"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "game exit did not close its Steam client"
pass "T6b2 game exit is recognized and closes its client"

write_game_cmd <<'GCMD'
#!/bin/bash
sleep 0.8
kill -KILL $$
GCMD
run_ok "$C3" oc-profile launch steam 300
wait_game_state "$C3" steam 300 running 30
wait_game_absent "$C3" 80
pass "T6b2 game crash is recognized as game end"

cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
trap 'printf "term-ignored\n" >> "$HOME/.oc-test/game-events.log"' TERM
setsid bash -c 'trap "" TERM; exec -a oc-test-fork-marker sleep 300' &
while :; do sleep 0.2; done
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
rm -f "$HOME_A/.oc-test/game-events.log"
run_ok "$C3" oc-profile launch steam 400
wait_game_state "$C3" steam 400 running 40
podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[o]c-test-fork-marker"' \
    || fail "forked game child did not appear"
t0=$(date +%s)
run_ok "$C3" oc-profile close-game --timeout 1
t1=$(date +%s)
assert_grep "$LAST_OUT" '^outcome=closed$' "ignoring game close outcome"
[ $((t1 - t0)) -ge 1 ] || fail "close did not wait before forcing (${t0}-${t1}s)"
wait_game_absent "$C3" 60
assert_grep "$(cat "$HOME_A/.oc-test/game-events.log")" 'term-ignored' "first close request was not a graceful TERM"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "closing the game did not close its client"
if podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[o]c-test-fork-marker"'; then
    fail "game child survived forced close"
fi
pass "T6b2 closing asks first, waits, forces a TERM-ignoring game and kills forked children"

cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
setsid bash -c 'exec -a oc-test-tree-game sleep 300' &
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
run_ok "$C3" oc-profile launch cmd 77
assert_grep "$LAST_OUT" 'launch started by source cmd' "non-Steam source adapter did not launch"
wait_game_state "$C3" cmd 77 running 50
sleep 0.5
game_state_of "$C3"
assert_eq "$GAME_STATE" "running" "default rule lost wrapper-launched game after wrapper exit"
podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[o]c-test-tree-game"' \
    || fail "default rule game process missing"
run_ok "$C3" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "default rule close outcome"
wait_game_absent "$C3" 60
if podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[o]c-test-tree-game"'; then
    fail "default rule game survived close"
fi
pass "T6b2 default rule tracks a non-Steam command after an early-exiting wrapper and closes it"

# Steam dying while opening: opening never becomes failed by time alone, but
# source death before the game ran does.
rm -f "$HOME_A/.oc-test-cold-lost-url" "$HOME_A/.oc-test-steam-kill"
run_ok "$C3" oc-profile stop --timeout 10
run_ok "$C3" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
touch "$HOME_A/.oc-test-cold-lost-url"
: > "$HOME_A/fake-steam.log"
run_ok "$C3" oc-profile launch steam 500
wait_game_state "$C3" steam 500 opening 30
sleep 1.0
game_state_of "$C3"
assert_eq "$GAME_STATE" "opening" "opening failed by time alone"
touch "$HOME_A/.oc-test-steam-kill"
wait_game_absent "$C3" 100
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'steam-dying' "fake Steam did not die while opening"
rm -f "$HOME_A/.oc-test-cold-lost-url" "$HOME_A/.oc-test-steam-kill"
pass "T6b2 Steam dying while opening ends the game as failed, not by time alone"

# Steam dying while running: the game had run, so it stays running until its
# own processes end, and can still be closed without Steam.
run_ok "$C3" oc-profile stop --timeout 10
run_ok "$C3" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/fake-steam.log"
run_ok "$C3" oc-profile launch steam 501
wait_game_state "$C3" steam 501 running 80
touch "$HOME_A/.oc-test-steam-kill"
wait_log_grep "$HOME_A/fake-steam.log" 'steam-dying' "fake Steam did not die while running"
sleep 2
game_state_of "$C3"
assert_eq "$GAME_STATE" "running" "source death after the game ran hid or failed the running game"
run_ok "$C3" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "close after Steam death outcome"
wait_game_absent "$C3" 60
rm -f "$HOME_A/.oc-test-steam-kill"
pass "T6b2 Steam dying while running leaves the game running until it ends and still closes it"

# Closing while opening: the client is closed completely before the answer,
# a second close is no_game, and a late real game start after Install=1 is
# guarded unseen.
run_ok "$C3" oc-profile stop --timeout 10
run_ok "$C3" oc-profile pick a
rm -f "$HOME_A/.oc-test/late-started" "$HOME_A/.oc-test/game-starts.log"
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/current-appid
write_game_cmd <<'GCMD'
#!/bin/bash
echo started >> "$HOME/.oc-test/late-started"
exec -a oc-test-old-close-marker sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/fake-steam.log"
run_ok "$C3" oc-profile launch steam 600
assert_grep "$LAST_OUT" 'Steam is starting' "closing while opening launch not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "closing while opening: install helper never started"
wait_game_state "$C3" steam 600 opening 60
run_ok "$C3" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "closing while opening did not report truthful cancel_requested"
game_state_of "$C3"
assert_eq "$GAME_STATE" "-" "cancelled opening did not end for the player"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "closing while opening did not close its Steam client"
if podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "closing while opening left the Steam client running"
fi
expect_rc 2 "$C3" oc-profile close-game --timeout 1
assert_grep "$LAST_ERR" 'no game' "second close after cancelled opening was not no_game"
: > "$HOME_A/.oc-test-install-release"
late_seen=0
for _ in $(seq 1 100); do
    if grep -qx '600' "$HOME_A/.oc-test/game-starts.log" 2>/dev/null; then late_seen=1; break; fi
    sleep 0.1
done
late_closed=0
if [ "$late_seen" = 1 ]; then
    for _ in $(seq 1 100); do
        if ! podman exec -u 0 "$C3" sh -c 'ps -eo args | grep -q "[o]c-test-old-close-marker"'; then
            late_closed=1
            break
        fi
        sleep 0.1
    done
fi
assert_eq "$late_seen" "1" "late start of cancelled opening never appeared (guard test invalid)"
assert_eq "$late_closed" "1" "late start of cancelled opening was not closed by the watcher guard"
game_state_of "$C3"
assert_eq "$GAME_STATE" "-" "late start of cancelled opening appeared as game state"
# The next opening starts from zero: a fresh cold client and a clean run.
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/current-appid
before_steam=$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")
run_ok "$C3" oc-profile launch steam 601
wait_game_state "$C3" steam 601 running 40
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "$((before_steam + 1))" "opening right after close did not start the client cold"
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/601' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "opening right after close delivered the wrong count"
run_ok "$C3" oc-profile close-game --timeout 2
wait_game_absent "$C3" 60
pass "T6b2 closing while opening closes the client, reports truthfully and guards a late start; next opening starts cold"

# Release/stop work in every state and clear the game.
run_ok "$C3" oc-profile stop --timeout 10
run_ok "$C3" oc-profile pick a
echo 2 > "$HOME_A/.oc-test-boot-delay"
run_ok "$C3" oc-profile launch steam 700
wait_game_state "$C3" steam 700 opening 30
run_ok "$C3" oc-profile stop --timeout 5
parse_status "$C3"
assert_eq "$S_PROFILE" "-" "stop in opening kept profile"
wait_game_absent "$C3" 20
rm -f "$HOME_A/.oc-test-boot-delay"

run_ok "$C3" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
run_ok "$C3" oc-profile launch steam 701
wait_game_state "$C3" steam 701 running 40
run_ok "$C3" oc-profile stop --timeout 5
parse_status "$C3"
assert_eq "$S_PROFILE" "-" "stop in running kept profile"
wait_game_absent "$C3" 20

run_ok "$C3" oc-profile pick a
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
trap '' TERM
while :; do sleep 0.2; done
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
run_ok "$C3" oc-profile launch steam 702
wait_game_state "$C3" steam 702 running 40
( podman exec -u 0 "$C3" oc-profile close-game --timeout 3 >"$TMP/close702.out" 2>"$TMP/close702.err"; echo $? >"$TMP/close702.rc" ) &
close702=$!
for _ in $(seq 1 50); do game_state_of "$C3"; [ "$GAME_STATE" = closing ] && break; sleep 0.1; done
assert_eq "$GAME_STATE" "closing" "not closing before stop"
run_ok "$C3" oc-profile stop --timeout 5
parse_status "$C3"
assert_eq "$S_PROFILE" "-" "stop in closing kept profile"
wait "$close702" 2>/dev/null || true
wait_game_absent "$C3" 20
pass "T6b2 profile stop works in opening, running and closing and clears the game"

# Container stop during closing_client joins the shared client close, never
# sends a second shutdown, still exits 0 and leaves the game cleared.
run_ok "$C3" oc-profile pick a
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
trap '' TERM
while :; do sleep 0.2; done
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
printf '5\n' > "$HOME_A/.oc-test-slow-shutdown"
: > "$HOME_A/fake-steam.log"
run_ok "$C3" oc-profile launch steam 703
wait_game_state "$C3" steam 703 running 40
( podman exec -u 0 "$C3" oc-profile close-game --timeout 1 >"$TMP/close703.out" 2>"$TMP/close703.err"; echo $? >"$TMP/close703.rc" ) &
close703=$!
wait_game_state "$C3" steam 703 closing 60
wait_game_stage "$C3" closing_client 100
assert_eq "$(grep -c 'invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "closing_client did not request shutdown once"
timeout 45 podman stop -t 40 "$C3" >/dev/null \
    || fail "console stop during closing_client failed or timed out"
assert_eq "$(podman inspect -f '{{.State.ExitCode}}' "$C3")" "0" "console stop during closing_client did not exit 0"
assert_eq "$(grep -c 'invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "container stop sent a second shutdown"
wait "$close703" 2>/dev/null || true
rm -f "$HOME_A/.oc-test-slow-shutdown"
pass "T6b2 console stop during closing_client joins the client close, sends one shutdown and exits 0"

# The long-lived image watcher reported its transitions to the slot socket.
GAME_API_BODY=$(cat "$GAME_API_LOG")
assert_grep "$GAME_API_BODY" '"state":"opening","source":"steam","id":"100"' "watcher did not report opening"
assert_grep "$GAME_API_BODY" '"state":"running","source":"steam","id":"100"' "watcher did not report running"
assert_grep "$GAME_API_BODY" '"state":"ended","source":"steam","id":"500","reason":"failed"' "watcher did not report failed source death"
assert_grep "$GAME_API_BODY" '"state":"ended","source":"steam","id":"400","reason":"exited"' "watcher did not report closed game end"
assert_grep "$GAME_API_BODY" '"state":"ended","source":"cmd","id":"77","reason":"exited"' "watcher did not report non-Steam end"
kill "$GAME_API_PID" 2>/dev/null || true
wait "$GAME_API_PID" 2>/dev/null || true
pass "T6b2 image watcher reports state changes to the slot socket"

fi

fi

# ======================= T6b2 follow-up: state machine (L79) ==============
STATE4="$TMP/state4"
mkdir -p "$STATE4"
C4="${PREFIX}-c4"
GAME_API4_DIR="$TMP/game-api4"
GAME_API4_LOG="$TMP/game-api4.log"
mkdir -p "$GAME_API4_DIR"
chmod 0755 "$GAME_API4_DIR"
: > "$GAME_API4_LOG"
python3 "$TMP/game-api.py" "$GAME_API4_DIR/ocd.sock" "$GAME_API4_LOG" >/dev/null 2>&1 &
GAME_API4_PID=$!
EXTRA_PIDS+=("$GAME_API4_PID")
for _ in $(seq 1 80); do [ -S "$GAME_API4_DIR/ocd.sock" ] && break; sleep 0.05; done
[ -S "$GAME_API4_DIR/ocd.sock" ] || fail "T6b2 follow-up game API server did not start"
rm -rf "$HOME_A/.oc-test"
rm -f "$HOME_A"/.oc-test-game "$HOME_A"/.oc-test-game-cmd "$HOME_A"/.oc-test-source-cmd \
    "$HOME_A"/.oc-test-steam-kill "$HOME_A"/.oc-test-boot-delay \
    "$HOME_A"/.oc-test-cold-lost-url "$HOME_A"/.oc-test-launch-delay \
    "$HOME_A"/.oc-test-term-helper "$HOME_A"/.oc-test-request-fail \
    "$HOME_A"/.oc-test-request-hang "$HOME_A"/.oc-test-stubborn \
    "$HOME_A"/.oc-test-no-confirm "$HOME_A"/.oc-test-warm-drop-once
rm -rf "$HOME_A/.local/share/Steam/logs"
: > "$HOME_A/fake-steam.log"
start_console "$C4" "$STATE4" "$PROFILES" "$LIB" "$HOSTDEV" 6 29989 "$GAME_API4_DIR"
run_ok "$C4" oc-profile pick a
touch "$HOME_A/.oc-test-game"
# Shorten the wait-step attention delay for the image suite (the product
# default is 15 s, exercised once without the hook); root-only test file.
podman exec -u 0 "$C4" sh -c 'echo 1000 > /run/oc-ctl/test-attention-delay-ms'

write_game_cmd() { # body
    cat > "$HOME_A/.oc-test-game-cmd"
    chmod 0755 "$HOME_A/.oc-test-game-cmd"
}

game_json_of() { # container; sets GAME_JSON
    GAME_JSON=$(podman exec -u 0 "$1" oc-profile status --json 2>"$TMP/stderr") \
        || fail "status --json failed in $1: $(cat "$TMP/stderr")"
}
game_attention_of() { # container; echoes yes|no
    game_json_of "$1"
    printf '%s' "$GAME_JSON" | python3 -c '
import json,sys
d=json.load(sys.stdin); g=d.get("game") or {}
print("yes" if g.get("attention") is True else "no")
'
}
wait_attention() { # container want ticks
    local c=$1 want=$2 ticks=${3:-80} i got
    for i in $(seq 1 "$ticks"); do
        got=$(game_attention_of "$c")
        [ "$got" = "$want" ] && return 0
        sleep 0.1
    done
    fail "game attention did not become '$want' in $c (last '$got')"
}

if [ -z "${OC_TEST_ONLY_T11:-}" ] && [ -z "${OC_TEST_ONLY_L126:-}" ]; then

# J1: a slow launch (no source process yet) must not fail opening by time.
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
echo 3 > "$HOME_A/.oc-test-launch-delay"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 778
assert_grep "$LAST_OUT" 'Steam is starting' "J1 slow launch did not queue"
rm -f "$HOME_A/.oc-test-launch-delay"
wait_game_state "$C4" steam 778 running 180
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "J1 close outcome"
wait_game_absent "$C4" 60
pass "J1: slow launch stays opening (never failed by time) and then runs"

# J2: cancelled opening ends at once; second close is no_game, not closing for ever.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
touch "$HOME_A/.oc-test-cold-lost-url"
echo 1 > "$HOME_A/.oc-test-boot-delay"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 500
wait_game_state "$C4" steam 500 opening 40
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "J2 cancel outcome"
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "J2 cancelled opening stuck in closing or visible"
expect_rc 2 "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_ERR" 'no game' "J2 second close not no_game"
rm -f "$HOME_A/.oc-test-cold-lost-url" "$HOME_A/.oc-test-boot-delay"
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
pass "J2a: cold lost-URL close ends at once, second close is no_game"

# J2b: short-lived game is recognized (Steam polls often while opening); an
# instant miss still lets the player cancel and never stays closing.
write_game_cmd <<'GCMD'
#!/bin/bash
sleep 0.08
exit 0
GCMD
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 501
wait_game_absent "$C4" 100
write_game_cmd <<'GCMD'
#!/bin/bash
exit 0
GCMD
run_ok "$C4" oc-profile launch steam 502
sleep 1
game_state_of "$C4"
if [ "$GAME_STATE" = opening ]; then
    run_ok "$C4" oc-profile close-game --timeout 1
    assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "J2 instant-exit cancel outcome"
fi
wait_game_absent "$C4" 60
# Tree rule: the end of the launched command settles an instant-exit game.
cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
run_ok "$C4" oc-profile launch cmd 78
wait_game_absent "$C4" 100
pass "J2b: short-lived game ends for Steam and the tree rule; cancel always works"

# J3: cancelling an opening and opening the same game again is a new opening;
# without the second launch the late start is guarded and never shown running.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec -a oc-test-j3-marker sleep 300
GCMD
echo 3 > "$HOME_A/.oc-test-boot-delay"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 600
wait_game_state "$C4" steam 600 opening 40
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "J3 first cancel outcome"
wait_game_absent "$C4" 20
run_ok "$C4" oc-profile launch steam 600
rm -f "$HOME_A/.oc-test-boot-delay"
wait_game_state "$C4" steam 600 running 100
podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[o]c-test-j3-marker"' \
    || fail "J3 second opening game was not running"
sleep 1.2
game_state_of "$C4"
assert_eq "$GAME_STATE" "running" "J3 guard of first launch killed the second opening"
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "J3 second opening close outcome"
wait_game_absent "$C4" 60

run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
rm -f "$HOME_A/.oc-test/j3-late-started"
: > "$HOME_A/.oc-test/game-starts.log"
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/current-appid
write_game_cmd <<'GCMD'
#!/bin/bash
echo started >> "$HOME/.oc-test/j3-late-started"
exec -a oc-test-j3-late sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 601
wait_for_file "$HOME_A/.oc-test/install-started" "J3 late install helper never started"
wait_game_state "$C4" steam 601 opening 40
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "J3 late cancel outcome"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "J3 cancel did not close Steam"
: > "$HOME_A/.oc-test-install-release"
late_seen=0
late_closed=0
for _ in $(seq 1 100); do
    game_state_of "$C4"
    assert_eq "$GAME_STATE" "-" "J3 late start of cancelled opening was shown as game"
    if grep -qx '601' "$HOME_A/.oc-test/game-starts.log" 2>/dev/null; then late_seen=1; break; fi
    sleep 0.1
done
if [ "$late_seen" = 1 ]; then
    for _ in $(seq 1 100); do
        game_state_of "$C4"
        assert_eq "$GAME_STATE" "-" "J3 late start of cancelled opening was shown as game"
        if ! podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[o]c-test-j3-late"'; then
            late_closed=1
            break
        fi
        sleep 0.1
    done
fi
assert_eq "$late_seen" "1" "J3 late start of cancelled opening never appeared (guard test invalid)"
assert_eq "$late_closed" "1" "J3 late start of cancelled opening was not closed"
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/current-appid
pass "J3: same-game relaunch is a new opening and a late cancelled start is guarded closed unseen"


# J4 helpers: kill the watcher and wait for the supervisor's replacement.
watcher_pid() { podman exec -u 0 "$C4" sh -c 'pgrep -x oc-game-watch | head -n1' 2>/dev/null || true; }
kill_watcher_and_wait() {
    local old new
    old=$(watcher_pid)
    [ -n "$old" ] || fail "J4: no watcher running"
    podman exec -u 0 "$C4" pkill -KILL -x oc-game-watch >/dev/null 2>&1 || true
    # The supervisor backs off exponentially up to 30 s across repeated kills.
    for _ in $(seq 1 420); do
        new=$(watcher_pid)
        if [ -n "$new" ] && [ "$new" != "$old" ]; then return 0; fi
        sleep 0.1
    done
    fail "J4: watcher did not restart"
}

# J4 running Steam rule.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 610
wait_game_state "$C4" steam 610 running 60
kill_watcher_and_wait
sleep 0.5
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/610/running" "J4 watcher restart lost running Steam game"
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "J4 Steam close after watcher restart"
wait_game_absent "$C4" 60
sleep 1.2
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "J4 ended Steam game came back after watcher restart"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "J4 close-game did not close the Steam client"
pass "J4: watcher restart in running Steam state continues and closes the game and client"

# J4 running tree rule: closing the game must not take Steam (baseline kept).
cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
setsid bash -c 'exec -a oc-test-j4-tree sleep 300' &
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
run_ok "$C4" oc-profile launch cmd 79
wait_game_state "$C4" cmd 79 running 50
kill_watcher_and_wait
sleep 0.5
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "cmd/79/running" "J4 watcher restart lost running tree game"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "J4 tree game started a Steam client"
fi
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "J4 tree close after watcher restart"
wait_game_absent "$C4" 60
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "J4 closing tree game started a Steam client"
fi
pass "J4: watcher restart in running tree state keeps baseline and closes only the game"

# J4 opening Steam rule.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec -a oc-test-j4-open sleep 300
GCMD
echo 2 > "$HOME_A/.oc-test-boot-delay"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 611
wait_game_state "$C4" steam 611 opening 40
kill_watcher_and_wait
sleep 0.2
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID" "steam/611" "J4 watcher restart in opening lost game"
rm -f "$HOME_A/.oc-test-boot-delay"
wait_game_state "$C4" steam 611 running 80
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
pass "J4: watcher restart in Steam opening keeps opening and then tracks running"

# J4 opening tree rule (slow driver script, then delay in launch helper).
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
setsid bash -c 'exec -a oc-test-j4-tree-open sleep 300' &
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
echo 2 > "$HOME_A/.oc-test-launch-delay"
( podman exec -u 0 "$C4" oc-profile launch cmd 80 >"$TMP/j4open.out" 2>"$TMP/j4open.err"; echo $? >"$TMP/j4open.rc" ) &
j4open=$!
for _ in $(seq 1 80); do game_state_of "$C4"; [ "$GAME_STATE" = opening ] && break; sleep 0.02; done
assert_eq "$GAME_STATE" "opening" "J4 tree launch did not reach opening"
kill_watcher_and_wait
rm -f "$HOME_A/.oc-test-launch-delay"
wait_game_state "$C4" cmd 80 running 100
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
wait "$j4open" 2>/dev/null || true
pass "J4: watcher restart in tree opening keeps opening and then tracks running"

# J4 ended while the watcher was dead: no ended game comes back (Steam and tree).
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
setsid bash -c 'exec -a oc-test-j4-dead sleep 300' &
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
run_ok "$C4" oc-profile launch cmd 81
wait_game_state "$C4" cmd 81 running 50
kill_watcher_and_wait
podman exec -u 0 "$C4" pkill -KILL -f oc-test-j4-dead >/dev/null 2>&1 || true
wait_game_absent "$C4" 80
sleep 1.2
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "J4 ended tree game came back after watcher restart"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "J4 ended-while-dead tree game started Steam"
fi
run_ok "$C4" oc-profile stop --timeout 10
pass "J4: a tree game ended while the watcher was dead stays ended without Steam"

# J4 closing Steam and tree: watcher restart continues the bounded force close.
# Start a fresh console container so the supervisor's restart backoff (kept
# across rapid kills by design) is back at 1 s and fits the close wait.
run_ok "$C4" oc-profile stop --timeout 10 || true
podman rm -f "$C4" >/dev/null 2>&1 || true
start_console "$C4" "$STATE4" "$PROFILES" "$LIB" "$HOSTDEV" 6 29989 "$GAME_API4_DIR"
run_ok "$C4" oc-profile pick a
: > "$HOME_A/fake-steam.log"
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
trap '' TERM
while :; do sleep 0.2; done
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
run_ok "$C4" oc-profile launch steam 612
wait_game_state "$C4" steam 612 running 50
( podman exec -u 0 "$C4" oc-profile close-game --timeout 3 >"$TMP/j4close.out" 2>"$TMP/j4close.err"; echo $? >"$TMP/j4close.rc" ) &
j4close=$!
for _ in $(seq 1 50); do game_state_of "$C4"; [ "$GAME_STATE" = closing ] && break; sleep 0.1; done
assert_eq "$GAME_STATE" "closing" "J4 closing Steam state not reached"
kill_watcher_and_wait
wait "$j4close" 2>/dev/null || true
assert_eq "$(cat "$TMP/j4close.rc")" "0" "J4 close-game failed after watcher restart: $(cat "$TMP/j4close.err")"
assert_grep "$(cat "$TMP/j4close.out")" '^outcome=closed$' "J4 close-game outcome after watcher restart"
wait_game_absent "$C4" 60
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "J4 closing state restart did not close Steam"

run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
: > "$HOME_A/fake-steam.log"
cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
setsid bash -c 'trap "" TERM; exec -a oc-test-j4-tree-close bash -c "while :; do sleep 0.2; done"' &
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
run_ok "$C4" oc-profile launch cmd 82
wait_game_state "$C4" cmd 82 running 50
( podman exec -u 0 "$C4" oc-profile close-game --timeout 3 >"$TMP/j4close2.out" 2>"$TMP/j4close2.err"; echo $? >"$TMP/j4close2.rc" ) &
j4close2=$!
for _ in $(seq 1 50); do game_state_of "$C4"; [ "$GAME_STATE" = closing ] && break; sleep 0.1; done
assert_eq "$GAME_STATE" "closing" "J4 closing tree state not reached"
kill_watcher_and_wait
wait "$j4close2" 2>/dev/null || true
assert_eq "$(cat "$TMP/j4close2.rc")" "0" "J4 tree close-game failed after watcher restart: $(cat "$TMP/j4close2.err")"
assert_grep "$(cat "$TMP/j4close2.out")" '^outcome=closed$' "J4 tree close-game outcome after watcher restart"
wait_game_absent "$C4" 60
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "J4 closing state tree restart started Steam"
fi
pass "J4: watcher restart in both closing rules completes the bounded close"

# Reused pid identity: a tracked pid whose start time does not match is not
# mistaken for the old game (edit the persisted record while watcher is dead).
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
cat > "$HOME_A/.oc-test-source-cmd" <<'SCMD'
#!/bin/bash
setsid bash -c 'exec -a oc-test-j4-reuse sleep 300' &
exit 0
SCMD
chmod 0755 "$HOME_A/.oc-test-source-cmd"
run_ok "$C4" oc-profile launch cmd 83
wait_game_state "$C4" cmd 83 running 50
old_w=$(watcher_pid)
[ -n "$old_w" ] || fail "J4: no watcher for reused pid test"
podman exec -u 0 "$C4" pkill -KILL -x oc-game-watch >/dev/null 2>&1 || true
podman exec -u 0 "$C4" sh -c '
    old=$(cat /run/oc-ctl/game-state)
    gamepids=$(printf "%s\n" "$old" | awk "/^t /{print \$2}")
    # Replace the tracked pid with a live unrelated process (the profile
    # init) and a wrong start time while the watcher is dead: identity must
    # be rejected.
    sp=$(awk "{print \$2}" /run/oc-ctl/active)
    printf "%s\n" "$old" | sed -E "/^t /c\ t $sp 1 0" > /run/oc-ctl/game-state.tmp
    mv /run/oc-ctl/game-state.tmp /run/oc-ctl/game-state
    for gp in $gamepids; do kill -KILL "$gp" 2>/dev/null || true; done
'
for _ in $(seq 1 420); do
    new_w=$(watcher_pid)
    if [ -n "$new_w" ] && [ "$new_w" != "$old_w" ]; then break; fi
    sleep 0.1
done
[ -n "${new_w:-}" ] && [ "$new_w" != "$old_w" ] || fail "J4: watcher did not restart after reused pid edit"
sleep 0.8
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "J4 mismatched start time was mistaken for the game"
parse_status "$C4"
assert_eq "$S_PROFILE" "a" "J4 reused pid mismatch damaged the profile"
assert_eq "$S_RUNNING" "true" "J4 reused pid mismatch killed the profile init"
run_ok "$C4" oc-profile stop --timeout 10
pass "J4: persisted pid identity checks start time; a reused pid is not mistaken"

# (b) Cost with many processes: cheap scan without re-reading every command line.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
for i in $(seq 1 600); do sleep 300 & done
wait
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 620
wait_game_state "$C4" steam 620 running 120
sleep 0.3
wp=$(podman exec -u 0 "$C4" sh -c 'pgrep -x oc-game-watch | head -n1')
[ -n "$wp" ] || fail "b: watcher missing"
sleeps=$(podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -c "^sleep 300$" || true')
[ "${sleeps:-0}" -ge 590 ] || fail "b: expected ~600 game processes, got $sleeps"
hz=$(getconf CLK_TCK)
t0=$(podman exec -u 0 "$C4" sh -c "awk '{print \$14+\$15}' /proc/$wp/stat")
sleep 4
t1=$(podman exec -u 0 "$C4" sh -c "awk '{print \$14+\$15}' /proc/$wp/stat" 2>/dev/null || echo "$t0")
pct=$(python3 -c "print(f'{($t1-$t0)/$hz/4*100:.1f}')")
printf '[test] T6b2 watcher CPU with %s processes: %s%% of a core\n' "$sleeps" "$pct"
python3 -c "import sys; sys.exit(0 if $pct <= 8.0 else 1)" \
    || fail "b: watcher CPU with many processes too high: ${pct}% of a core"
run_ok "$C4" oc-profile close-game --timeout 3
assert_grep "$LAST_OUT" '^outcome=closed$' "b: close with 600 processes"
wait_game_absent "$C4" 80
pass "b: watcher cost stays low with 600 processes (${pct}% of a core)"

# (a) One end request per process, then the wait, then force; processes the
# game starts meanwhile are included.
cat > "$HOME_A/.oc-test-term-helper" <<'HELPER'
#!/bin/bash
kind=$1
log="$HOME/.oc-test/term.log"
trap 'echo "term-$kind-$$" >> "$log"' TERM
if [ "$kind" = late ]; then echo "started-$$" >> "$log"; fi
while :; do sleep 0.2; done
HELPER
chmod 0755 "$HOME_A/.oc-test-term-helper"
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
log="$HOME/.oc-test/term.log"
helper="$HOME/.oc-test-term-helper"
trap 'echo "term-parent-$$" >> "$log"; setsid "$helper" late &' TERM
setsid "$helper" child &
while :; do sleep 0.2; done
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
rm -f "$HOME_A/.oc-test/term.log"
run_ok "$C4" oc-profile launch steam 621
wait_game_state "$C4" steam 621 running 60
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "a: close outcome"
wait_game_absent "$C4" 60
TERMLOG=$(cat "$HOME_A/.oc-test/term.log" 2>/dev/null || true)
assert_eq "$(printf '%s\n' "$TERMLOG" | grep -c '^term-parent-' || true)" "1" "a: parent got more than one TERM: $TERMLOG"
assert_eq "$(printf '%s\n' "$TERMLOG" | grep -c '^term-child-' || true)" "1" "a: child got more than one TERM: $TERMLOG"
assert_eq "$(printf '%s\n' "$TERMLOG" | grep -c '^started-' || true)" "1" "a: parent spawned wrong number of late children: $TERMLOG"
assert_eq "$(printf '%s\n' "$TERMLOG" | grep -c '^term-late-' || true)" "1" "a: late child did not get exactly one TERM: $TERMLOG"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[o]c-test-term-helper"'; then
    fail "a: a game process started during closing survived"
fi
pass "a: each game process is asked to end once and late children are included and forced"

# Probe: source dying during closing still closes only the game, bounded.
write_game_cmd <<'GCMD'
#!/bin/bash
trap '' TERM
while :; do sleep 0.2; done
GCMD
rm -f "$HOME_A/.oc-test-steam-kill"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 630
wait_game_state "$C4" steam 630 running 50
( podman exec -u 0 "$C4" oc-profile close-game --timeout 3 >"$TMP/close630.out" 2>"$TMP/close630.err"; echo $? >"$TMP/close630.rc" ) &
close630=$!
for _ in $(seq 1 50); do game_state_of "$C4"; [ "$GAME_STATE" = closing ] && break; sleep 0.1; done
touch "$HOME_A/.oc-test-steam-kill"
wait_log_grep "$HOME_A/fake-steam.log" 'steam-dying' "probe: fake Steam did not die during closing"
wait "$close630" 2>/dev/null || true
assert_eq "$(cat "$TMP/close630.rc")" "0" "probe: close-game failed when Steam died during closing: $(cat "$TMP/close630.err")"
assert_grep "$(cat "$TMP/close630.out")" '^outcome=closed$' "probe: close outcome when source died during closing"
wait_game_absent "$C4" 60
rm -f "$HOME_A/.oc-test-steam-kill"
run_ok "$C4" oc-profile stop --timeout 5
pass "probe: source dying during closing still closes the game bounded"

# Probe: zombie children are not counted as alive game processes.
run_ok "$C4" oc-profile pick a
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/usr/bin/env python3
import os, signal, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
if os.fork() == 0:
    os._exit(0)
while True:
    time.sleep(1)
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 640
wait_game_state "$C4" steam 640 running 60
sleep 0.3
zcount=$(podman exec -u 0 "$C4" sh -c 'n=0; for p in /proc/[0-9]*; do s=$(awk "/^State:/{print \$2; exit}" "$p/status" 2>/dev/null || true); [ "$s" = Z ] && n=$((n+1)); done; echo "$n"')
[ "${zcount:-0}" -ge 1 ] || fail "probe: could not create a zombie child"
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=closed$' "probe: close with zombie child outcome"
wait_game_absent "$C4" 40
pass "probe: zombie process (${zcount} present) is not counted as a live game"

# Probe: release/pick during a running close (the close holds the helper lock
# for its timeout; pick waits for it instead of racing it).
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
trap '' TERM
while :; do sleep 0.2; done
GCMD
rm -f "$HOME_A/.oc-test-boot-delay"
run_ok "$C4" oc-profile launch steam 641
wait_game_state "$C4" steam 641 running 40
( podman exec -u 0 "$C4" oc-profile close-game --timeout 3 >"$TMP/close641.out" 2>"$TMP/close641.err"; echo $? >"$TMP/close641.rc" ) &
close641=$!
for _ in $(seq 1 50); do game_state_of "$C4"; [ "$GAME_STATE" = closing ] && break; sleep 0.1; done
assert_eq "$GAME_STATE" "closing" "probe: closing state not reached before pick"
run_ok "$C4" oc-profile pick a
wait "$close641" 2>/dev/null || true
assert_eq "$(cat "$TMP/close641.rc")" "0" "probe: close-game while pick waited failed: $(cat "$TMP/close641.err")"
wait_game_absent "$C4" 20
run_ok "$C4" oc-profile stop --timeout 5
pass "probe: release/pick during a running close finishes cleanly"


# --- T6f: attention log rules, guard expiry (T11: no prepare) ---

# Waiting step raises attention (reported to ocd) and answer clears it.
run_ok "$C4" oc-profile pick a
: > "$GAME_API4_LOG"
echo ShowEula > "$HOME_A/.oc-test-wait-step"
rm -f "$HOME_A/.oc-test/wait-answered"
run_ok "$C4" oc-profile launch steam 820
wait_game_state "$C4" steam 820 opening 60
wait_attention "$C4" yes 100
game_state_of "$C4"
assert_eq "$GAME_STATE" "opening" "waiting step already started the game"
assert_grep "$(cat "$GAME_API4_LOG")" '"state":"opening","source":"steam","id":"820","attention":true' "watcher did not report attention"
: > "$HOME_A/.oc-test/wait-answered"
wait_game_state "$C4" steam 820 running 100
wait_attention "$C4" no 40
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
rm -f "$HOME_A/.oc-test-wait-step" "$HOME_A/.oc-test/wait-answered"
pass "T6f a waiting Steam step raises attention and the answer clears it"

# Fast automatic waiting steps and a long time-only step do not raise
# attention (Z3: attention waits for a short delay so they do not flash Steam).
: > "$GAME_API4_LOG"
touch "$HOME_A/.oc-test-auto-steps"
printf '2.0\n' > "$HOME_A/.oc-test-slow-step"
run_ok "$C4" oc-profile launch steam 821
for _ in $(seq 1 80); do
    grep -q 'AppID 821.*ProcessingShaderCache' "$HOME_A/.local/share/Steam/logs/console_log.txt" && break
    sleep 0.05
done
sleep 0.8
game_json_of "$C4"
state=$(printf '%s' "$GAME_JSON" | python3 -c 'import json,sys; g=json.load(sys.stdin).get("game") or {}; print(g.get("state","-"), g.get("attention",False))')
[ "$state" = "opening False" ] || fail "time-only/fast steps raised attention or ended opening: $state"
wait_game_state "$C4" steam 821 running 80
assert_not_grep "$(cat "$GAME_API4_LOG")" '"id":"821","attention":true' "attention was reported for time-only/fast steps"
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
rm -f "$HOME_A/.oc-test-auto-steps" "$HOME_A/.oc-test-slow-step"
pass "T6f Steam time-only and automatic waiting steps do not raise attention"

# W1: Steam's install-script Step is not the game and not its end. Steam's
# reaper helper carries Install=1 before --; the watcher's Steam rule ignores
# it, so opening continues through ShowInterstitials until the real reaper
# starts the game.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-wait-step \
    "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
    "$HOME_A"/.oc-test-old-failed "$HOME_A"/.oc-test/action-910
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
echo ShowInterstitials > "$HOME_A/.oc-test-wait-step"
: > "$HOME_A/fake-steam.log"
rm -f "$HOME_A/.oc-test/install-cancel-started"
run_ok "$C4" oc-profile launch steam 910
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "W1 launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "W1 install-script helper never started"
wait_game_state "$C4" steam 910 opening 60
sleep 0.4
game_state_of "$C4"
assert_eq "$GAME_STATE" "opening" "W1: Steam's Install=1 helper counted as the running game"
helper_cmd=$(podman exec -u 0 "$C4" sh -c 'for p in /proc/[0-9]*; do cmd=$(tr "\0" " " < "$p/cmdline" 2>/dev/null || true); case "$cmd" in *reaper*SteamLaunch*AppId=910*Install=1*--*) printf "%s\n" "$cmd"; break ;; esac; done' 2>/dev/null || true)
assert_grep "$helper_cmd" 'reaper SteamLaunch AppId=910 Install=1 --' "W1 stand-in did not use the real Install=1 helper shape"
: > "$HOME_A/.oc-test-install-release"
wait_attention "$C4" yes 120
game_state_of "$C4"
assert_eq "$GAME_STATE" "opening" "W1: interstitial wait started the game or ended opening"
: > "$HOME_A/.oc-test/wait-answered"
wait_game_state "$C4" steam 910 running 120
wait_attention "$C4" no 40
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "W1 close after real game started"
wait_game_absent "$C4" 60
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-wait-step \
    "$HOME_A"/.oc-test/wait-answered
pass "T6f W1: Install=1 helper is not running/end; interstitial wait keeps opening and the real game then runs"

# W2: a Steam LaunchApp failed line for this appid and current action reports
# game_failed with a source-neutral message (no host path) even after an
# Install=1 step.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-wait-step \
    "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
    "$HOME_A"/.oc-test/action-911
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/.oc-test-fail-launch"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 911
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "W2 failure launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "W2 install-script helper never started before failure"
wait_game_state "$C4" steam 911 opening 60
sleep 0.2
: > "$HOME_A/.oc-test-install-release"
wait_game_absent "$C4" 120
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"911","reason":"failed","message":"the game could not be opened"\}' "W2 failure was not reported as game_failed with the source-neutral message"
assert_not_grep "$(cat "$GAME_API4_LOG")" '/library|/home/|/steamapps|AppError|Proton' "W2 failed report leaked a path or Steam detail"
assert_not_grep "$(cat "$HOME_A/.oc-test/game-starts.log" 2>/dev/null || true)" '^911$' "W2 failed launch started a game process"
expect_rc 2 "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_ERR" 'no game' "W2 failed game was still tracked when closed"
rm -f "$HOME_A"/.oc-test-fail-launch "$HOME_A"/.oc-test-install-step \
    "$HOME_A"/.oc-test-install-release "$HOME_A"/.oc-test/install-started
pass "T6f W2: Install=1 then LaunchApp failed reports game_failed with a safe source-neutral message"

# W2 retry: after the failure the same game can be retried and opens.
run_ok "$C4" oc-profile launch steam 911
wait_game_state "$C4" steam 911 running 120
assert_eq "$(grep -c 'GameAction \[AppID 911, ActionID 1\] : LaunchApp changed task to ProcessingInstallScript' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "2" "W2 retry did not restart action ids in a fresh client run"
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "W2 retry close outcome"
wait_game_absent "$C4" 60
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-fail-launch
pass "T6f W2: after a failed opening, retrying the same game opens it"

# W2 old failure: a Failed line from an earlier action (or another appid) is
# ignored; the current action's launch still opens.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-wait-step \
    "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
    "$HOME_A"/.oc-test-old-failed "$HOME_A"/.oc-test/action-912
: > "$HOME_A/.oc-test-game"
run_ok "$C4" oc-profile launch steam 912
wait_game_state "$C4" steam 912 running 120
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
rm -f "$HOME_A/.oc-test-old-failed"
# Seed earlier-run Failed lines for the same appid and another appid; the new
# Steam run's Console Log Start resets action numbering and ignores them.
cat >> "$HOME_A/.local/share/Steam/logs/console_log.txt" <<'LOG'
GameAction [AppID 999999, ActionID 99] : LaunchApp failed with AppError_13 with "/library/steamapps/common/Other/old.so"
GameAction [AppID 912, ActionID 1] : LaunchApp failed with AppError_13 with "/library/steamapps/common/OldGame/old.so"
GameAction [AppID 912, ActionID 1] : LaunchApp changed task to Failed with ""
LOG
run_ok "$C4" oc-profile launch steam 912
wait_game_state "$C4" steam 912 running 120
old_log=$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")
assert_grep "$old_log" 'GameAction \[AppID 912, ActionID 1\] : LaunchApp failed with AppError_13' "W2 old-failure test did not write the earlier Failed line"
assert_grep "$old_log" 'GameAction \[AppID 999999, ActionID 99\] : LaunchApp failed with AppError_13' "W2 old-failure test did not write the other appid Failed line"
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
rm -f "$HOME_A/.oc-test-old-failed"
pass "T6f W2: an old Failed line from an earlier action or another appid is ignored"

x1_cleanup() {
    rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
        "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/wait-step \
        "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
        "$HOME_A"/.oc-test-old-failed "$HOME_A"/.oc-test-wait-then-fail \
        "$HOME_A"/.oc-test/wait-failed-now "$HOME_A"/.oc-test-split-start \
        "$HOME_A"/.oc-test-split-start-release \
        "$HOME_A"/.oc-test/split-start-pending \
        "$HOME_A"/.oc-test/action-* "$HOME_A"/.oc-test/wait-failed-now \
        "$HOME_A"/.oc-test/split-start-release "$HOME_A"/.oc-test-split-start-pending
}
x1_seed_old_log() { # appid actionid
    rm -rf "$HOME_A/.local/share/Steam/logs"
    mkdir -p "$HOME_A/.local/share/Steam/logs"
    cat > "$HOME_A/.local/share/Steam/logs/console_log.txt" <<LOG
Client version: 1794530000
Console Log Start
ExecCommandLine: "'/home/player/.local/share/Steam/steamrt64/steam' '-srt-logger-opened' '-gamepadui'"
ExecuteSteamURL: "steam://rungameid/$1"
GameAction [AppID $1, ActionID $2] : LaunchApp changed task to Completed with ""
GameAction [AppID $1, ActionID $(( $2 + 1 ))] : LaunchApp failed with AppError_13 with "/library/steamapps/common/OldGame/old.so"
GameAction [AppID $1, ActionID $(( $2 + 1 ))] : LaunchApp changed task to Failed with ""
LOG
}
x1_wait_new_run() { # number of Console Log Start lines wanted
    local want=$1 n=0
    for _ in $(seq 1 120); do
        n=$(grep -c '^Console Log Start$' "$HOME_A/.local/share/Steam/logs/console_log.txt" 2>/dev/null || true)
        [ "${n:-0}" -ge "$want" ] && return 0
        sleep 0.05
    done
    fail "X1: new Steam run never logged Console Log Start (have ${n:-0}, want $want)"
}

# X1-a: action ids only mean something within one Steam run. An old log with
# high ActionIDs followed by a fresh run's Console Log Start must not hide the
# new run's failure (its ActionID is 1 again).
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
x1_seed_old_log 920 5
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
touch "$HOME_A/.oc-test-fail-launch"
run_ok "$C4" oc-profile launch steam 920
x1_wait_new_run 2
wait_game_absent "$C4" 140
x1_log=$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")
assert_grep "$x1_log" 'GameAction \[AppID 920, ActionID 1\] : LaunchApp failed with AppError_13' "X1-a: the new Steam run did not number its ActionID from 1"
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"920","reason":"failed","message":"the game could not be opened"\}' "X1-a: an old log with high ActionIDs hid the new run's failure"
assert_not_grep "$(cat "$GAME_API4_LOG")" '/library|/home/|AppError|Proton|OldGame' "X1-a: failed report leaked a path or Steam detail"
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-a: an old log with high ActionIDs does not hide a new Steam run's failure"

# X1-b (checker reproduction): high old ActionIDs, a new run's ActionID 1
# waiting for user response then LaunchApp failed: attention and failure must
# both fire.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-wait-then-fail"
x1_seed_old_log 920 3
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 920
x1_wait_new_run 2
wait_game_state "$C4" steam 920 opening 60
wait_attention "$C4" yes 200
assert_grep "$(cat "$GAME_API4_LOG")" '"state":"opening","source":"steam","id":"920","attention":true' "X1-b: attention of the new run's ActionID 1 was hidden by old high ActionIDs"
touch "$HOME_A/.oc-test/wait-failed-now"
wait_game_absent "$C4" 140
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"920","reason":"failed","message":"the game could not be opened"\}' "X1-b: failure of the new run's ActionID 1 was hidden by old high ActionIDs"
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-b: new-run ActionID 1 raises attention and reports its failure after old high ActionIDs"

# X1-c: an old failure of the previous run is ignored; the new run's own
# ActionID 1 opens the game normally.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
x1_seed_old_log 924 7
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 924
x1_wait_new_run 2
wait_game_state "$C4" steam 924 running 120
assert_not_grep "$(cat "$GAME_API4_LOG")" '"id":"924","reason":"failed"' "X1-c: the previous run's Failed line ended the new launch"
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-c: an old failure of the previous run is ignored by the new run"

# X1-d: a launch requested before the new run writes its Console Log Start
# (Steam still down) is queued and still uses the new numbering.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
x1_seed_old_log 926 4
touch "$HOME_A/.oc-test-fail-launch"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 926
assert_grep "$LAST_OUT" 'Steam is starting' "X1-d: launch before the source started was not queued"
wait_game_absent "$C4" 160
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"926","reason":"failed","message":"the game could not be opened"\}' "X1-d: queued launch before the new Console Log Start did not report its failure"
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-d: a launch queued before Console Log Start is written still reports its new run's failure"

# X1-e: a watcher restart while opening (after a new run started) baselines
# the multi-run log; old high ids must not hide the current action's failure.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
touch "$HOME_A/.oc-test-fail-launch"
x1_seed_old_log 927 8
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 927
wait_for_file "$HOME_A/.oc-test/install-started" "X1-e: install helper never started"
wait_game_state "$C4" steam 927 opening 60
sleep 0.3
kill_watcher_and_wait
sleep 0.4
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/927/opening" "X1-e: watcher restart lost opening or counted the helper"
: > "$HOME_A/.oc-test-install-release"
wait_game_absent "$C4" 160
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"927","reason":"failed","message":"the game could not be opened"\}' "X1-e: watcher restart baselined old high ActionIDs and hid the failure"
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-e: watcher restart baselines a multi-run log by its last Console Log Start"

# X1-f: the 1 MiB baseline window when the new run's Console Log Start fell
# outside it: lines inside the window belong to the current run only.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
touch "$HOME_A/.oc-test-fail-launch"
x1_seed_old_log 928 9
{
    printf 'Console Log Start\n'
    awk 'BEGIN { for (i = 0; i < 25000; i++) print "Log filler line padding padding padding padding padding padding padding" }'
} >> "$HOME_A/.local/share/Steam/logs/console_log.txt"
[ "$(stat -c %s "$HOME_A/.local/share/Steam/logs/console_log.txt")" -gt 1048576 ] \
    || fail "X1-f: seeded log is not larger than the 1 MiB baseline window"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 928
assert_grep "$LAST_OUT" 'Steam is starting' "X1-f: launch with a >1 MiB log was not queued"
wait_game_absent "$C4" 160
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"928","reason":"failed","message":"the game could not be opened"\}' "X1-f: launch with a >1 MiB multi-run log did not report its failure"
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-f: the bounded baseline window keeps current-run action ids with Console Log Start outside it"

# X1-g: a Console Log Start line split across the baseline boundary (partial
# line at baseline, rest read live) still begins the new numbering.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
x1_cleanup
: > "$HOME_A/.oc-test-game"
touch "$HOME_A/.oc-test-fail-launch"
touch "$HOME_A/.oc-test-split-start"
x1_seed_old_log 929 5
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 929
assert_grep "$LAST_OUT" 'Steam is starting' "X1-g: cold launch was not queued"
wait_for_file "$HOME_A/.oc-test/split-start-pending" "X1-g: partial Console Log Start line was never written"
touch "$HOME_A/.oc-test-split-start-release"
wait_game_absent "$C4" 160
x1_log=$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")
assert_grep "$x1_log" '^Console Log Start$' "X1-g: split Console Log Start line was not completed"
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"929","reason":"failed","message":"the game could not be opened"\}' "X1-g: a Console Log Start split across reads did not reset action ids"
x1_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "X1-g: a Console Log Start split across reads resets action ids"


# Z1/Z2: a source is hidden while opening (front rule L90), focus stays on
# its window, and attention is raised for a persistent wait only after a
# short delay (Z3). Z4: close guard leftovers never become the next game.
z_cleanup() {
    rm -f "$HOME_A"/.oc-test-ui-gate "$HOME_A"/.oc-test-focus-ui \
        "$HOME_A"/.oc-test-window "$HOME_A"/.oc-test/steam-window \
        "$HOME_A"/.oc-test/steam-window-visible \
        "$HOME_A"/.oc-test/ui-ready "$HOME_A"/.oc-test/ui-stalled \
        "$HOME_A"/.oc-test/ui-loading "$HOME_A"/.oc-test-install-step \
        "$HOME_A"/.oc-test-install-wrapper "$HOME_A"/.oc-test-phased \
        "$HOME_A"/.oc-test-phase-delay \
        "$HOME_A"/.oc-test-install-release "$HOME_A"/.oc-test/install-started \
        "$HOME_A"/.oc-test-wait-step "$HOME_A"/.oc-test-wait-answered \
        "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
        "$HOME_A"/.oc-test/old-failed \
        "$HOME_A"/.oc-test-auto-steps "$HOME_A"/.oc-test-slow-step \
        "$HOME_A"/.oc-test-wait-then-fail "$HOME_A"/.oc-test/wait-failed-now \
        "$HOME_A"/.oc-test-launch-delay "$HOME_A"/.oc-test-boot-delay \
        "$HOME_A"/.oc-test-steam-kill "$HOME_A"/.oc-test/action-* \
        "$HOME_A"/.oc-test-ui-lost 2>/dev/null || true
    rm -rf "$HOME_A/.local/share/Steam/logs"
}
z_restore_delay() {
    podman exec -u 0 "$C4" sh -c 'echo 1000 > /run/oc-ctl/test-attention-delay-ms'
}

# Z3: with the product default 15 s delay, a self-answering wait under 15 s
# never flashes attention; a stuck wait raises it once the delay elapses.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
z_cleanup
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
podman exec -u 0 "$C4" sh -c 'rm -f /run/oc-ctl/test-attention-delay-ms'
echo ShowEula > "$HOME_A/.oc-test-wait-step"
rm -f "$HOME_A/.oc-test/wait-answered"
z_t0=$(date +%s)
run_ok "$C4" oc-profile launch steam 960
wait_game_state "$C4" steam 960 opening 60
sleep 3
game_json_of "$C4"
z_state=$(printf '%s' "$GAME_JSON" | python3 -c 'import json,sys; g=json.load(sys.stdin).get("game") or {}; print(g.get("state","-"), g.get("attention",False))')
[ "$z_state" = "opening False" ] || fail "Z3: a waiting step flashed attention before the delay: $z_state"
wait_attention "$C4" yes 260
z_t1=$(date +%s)
[ $((z_t1 - z_t0)) -ge 12 ] || fail "Z3: attention was raised too early (${z_t0}-${z_t1}s)"
[ $((z_t1 - z_t0)) -le 26 ] || fail "Z3: attention was raised too late (${z_t0}-${z_t1}s)"
assert_eq "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt" | grep -c 'waiting for user response to ShowEula')" "1" "Z3: waiting step not reported once"
touch "$HOME_A/.oc-test/wait-answered"
wait_game_state "$C4" steam 960 running 100
wait_attention "$C4" no 40
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
z_cleanup
z_restore_delay
run_ok "$C4" oc-profile stop --timeout 10
pass "Z3: attention waits for the default delay so a self-answering step does not flash Steam"

# Z3/Y2: a wait that persists (a request accepted before Steam's UI was ready,
# its interstitial lost) keeps the opening with attention; nothing is resent
# or restarted.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
z_cleanup
: > "$HOME_A/.oc-test-game"
echo ShowInterstitials > "$HOME_A/.oc-test-wait-step"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 961
assert_grep "$LAST_OUT" 'Steam is starting' "Z3 lost-request launch was not queued"
wait_game_state "$C4" steam 961 opening 60
for _ in $(seq 1 160); do
    grep -q 'waiting for user response to ShowInterstitials' "$HOME_A/.local/share/Steam/logs/console_log.txt" 2>/dev/null && break
    sleep 0.05
done
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")" 'LaunchApp waiting for user response to ShowInterstitials' "Z3: persistent interstitial wait was not logged"
wait_attention "$C4" yes 100
sleep 2
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/961/opening" "Z3: a persistent wait did not keep the opening"
assert_not_grep "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")" 'GameAction \[AppID 961.*continues with user response' "Z3: the lost interstitial was answered by itself"
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "1" "Z3: the source was restarted after a persistent wait"
assert_eq "$(grep -cE '^invoke .*rungameid/961' "$HOME_A/fake-steam.log")" "1" "Z3: the launch request was resent after a persistent wait"
assert_not_grep "$(cat "$HOME_A/.oc-test/game-starts.log" 2>/dev/null || true)" '^961$' "Z3: a game process started after a lost interstitial"
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "Z3 cancel after lost interstitial outcome"
wait_game_absent "$C4" 30
z_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "Z3: a persistent waiting step keeps opening with attention and is not resent or restarted"

# Z4: closing an opening arms the close guard; relaunching the same game right
# after must not take the old late start (or the new Install=1 helper) for the
# new game: it stays opening through ProcessingInstallScript and then runs.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
z_cleanup
rm -f "$HOME_A/.oc-test/game-starts.log"
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$HOME_A/.oc-test-install-step"
run_ok "$C4" oc-profile launch steam 962
assert_grep "$LAST_OUT" 'Steam is starting' "Z4 first launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "Z4 first install helper never started"
wait_game_state "$C4" steam 962 opening 60
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "Z4 cancel outcome"
wait_game_absent "$C4" 30
# Let the cancelled action start the real game; the guard closes it unseen.
rm -f "$HOME_A/.oc-test-install-release"
: > "$HOME_A/.oc-test-install-release"
for _ in $(seq 1 120); do
    grep -qx '962' "$HOME_A/.oc-test/game-starts.log" 2>/dev/null && break
    sleep 0.05
done
grep -qx '962' "$HOME_A/.oc-test/game-starts.log" 2>/dev/null \
    || fail "Z4: late start of the cancelled opening never appeared"
sleep 0.4
# Relaunch the same game on the warm Steam right away, with a new Install=1
# step that must stay opening, not be taken for the game.
rm -f "$HOME_A/.oc-test/install-started" "$HOME_A/.oc-test-install-release"
run_ok "$C4" oc-profile launch steam 962
wait_for_file "$HOME_A/.oc-test/install-started" "Z4 second install helper never started"
wait_game_state "$C4" steam 962 opening 60
sleep 0.5
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/962/opening" "Z4: warm relaunch after close was taken as running during Install=1"
: > "$HOME_A/.oc-test-install-release"
wait_game_state "$C4" steam 962 running 120
sleep 0.5
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/962/running" "Z4: relaunch did not stay running after Install=1"
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "Z4 relaunch close outcome"
wait_game_absent "$C4" 60
z_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "Z4: a warm relaunch right after closing an opening keeps opening through Install=1 and then runs"

# Z4b: Steam's steam-launch-wrapper carries the reaper command after its own
# `--`; it must not match the reaper rule during ProcessingInstallScript (its
# Install=1 lives after the wrapper's first --), nor adopt the install helper
# as a child of a matching root.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
z_cleanup
rm -f "$HOME_A/.oc-test/game-starts.log"
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/.oc-test-install-wrapper"
run_ok "$C4" oc-profile launch steam 963
assert_grep "$LAST_OUT" 'Steam is starting' "Z4b launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "Z4b install wrapper never started"
wait_game_state "$C4" steam 963 opening 60
sleep 0.6
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/963/opening" "Z4b: the install wrapper was taken for the game"
: > "$HOME_A/.oc-test-install-release"
wait_game_state "$C4" steam 963 running 120
sleep 0.5
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/963/running" "Z4b: the game did not stay running after the install wrapper ended"
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "Z4b close outcome"
wait_game_absent "$C4" 60
z_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "Z4b: the Steam launch wrapper and its Install=1 helper are not taken for the game"

# Z4c: the full real argv sequence of Steam's install step and of the game,
# each phase long enough for the poll to see it:
#   /bin/sh -c, steam-launch-wrapper -- reaper ... Install=1 -- ..., reaper ... Install=1 -- ...
# and for the game the same without Install=1. The install phases never count
# as the game; the game phases start it and exec reaper -> reaper stays running.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
z_cleanup
rm -f "$HOME_A/.oc-test/game-starts.log"
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/.oc-test-phased"
printf '0.25\n' > "$HOME_A/.oc-test-phase-delay"
run_ok "$C4" oc-profile launch steam 964
assert_grep "$LAST_OUT" 'Steam is starting' "Z4c launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "Z4c phased install sequence never started"
wait_game_state "$C4" steam 964 opening 60
sleep 0.8
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/964/opening" "Z4c: a phased install wrapper/helper phase was taken for the game"
: > "$HOME_A/.oc-test-install-release"
wait_game_state "$C4" steam 964 running 150
sleep 0.9
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/964/running" "Z4c: the game's wrapper -> reaper exec ended or lost the game"
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")" 'LaunchApp changed task to ProcessingInstallScript' "Z4c: install step not modeled"
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")" 'LaunchApp changed task to Completed with' "Z4c: launch never completed"
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "Z4c close outcome"
wait_game_absent "$C4" 60
z_cleanup
run_ok "$C4" oc-profile stop --timeout 10
pass "Z4c: phased install wrapper/helper never starts the game and the game's wrapper -> reaper stays running"

# W1 cancel: cancelling during Install=1 ends at once and the guard closes the
# real game if Steam starts it after the helper finishes, unseen.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
: > "$HOME/.oc-test/install-cancel-started"
exec -a oc-test-w1-late sleep 300
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-wait-step \
    "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
    "$HOME_A"/.oc-test/action-913 "$HOME_A"/.oc-test/install-cancel-started
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 913
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "W1 cancel launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "W1 cancel install helper never started"
wait_game_state "$C4" steam 913 opening 60
sleep 0.3
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "W1 cancel during Install=1 outcome"
wait_game_absent "$C4" 30
: > "$HOME_A/.oc-test-install-release"
wait_for_file "$HOME_A/.oc-test/install-cancel-started" "W1 guard test: real game never started after Install=1"
for _ in $(seq 1 50); do
    if ! podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[o]c-test-w1-late"' 2>/dev/null; then break; fi
    sleep 0.1
done
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[o]c-test-w1-late"' 2>/dev/null; then
    fail "W1: cancelled opening during Install=1 was not closed by the guard"
fi
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "W1: cancelled late start during Install=1 appeared as a game"
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/install-cancel-started
pass "T6f W1: cancelling during Install=1 ends at once and the guard closes a later real start unseen"

# W1 restart: a watcher restart during Install=1 keeps the source opening and
# the Install=1 helper does not become the game.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test-wait-step \
    "$HOME_A"/.oc-test/wait-answered "$HOME_A"/.oc-test-fail-launch \
    "$HOME_A"/.oc-test/action-914
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 914
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "W1 restart launch was not queued"
wait_for_file "$HOME_A/.oc-test/install-started" "W1 restart install helper never started"
wait_game_state "$C4" steam 914 opening 60
sleep 0.3
kill_watcher_and_wait
sleep 0.4
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/914/opening" "W1: watcher restart during Install=1 lost opening or counted the helper"
: > "$HOME_A/.oc-test-install-release"
wait_game_state "$C4" steam 914 running 120
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "W1 restart close outcome"
wait_game_absent "$C4" 60
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started
pass "T6f W1: watcher restart during Install=1 keeps opening and then follows the real game"

# K5: attention watcher follows rotation and truncation of console_log.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
rm -f "$HOME_A"/.oc-test-wait-step "$HOME_A"/.oc-test-wait-answered "$HOME_A"/.oc-test-boot-delay
echo ShowEula > "$HOME_A/.oc-test-wait-step"
rm -rf "$HOME_A/.local/share/Steam/logs"
mkdir -p "$HOME_A/.local/share/Steam/logs"
printf 'old log line before rotation\n' > "$HOME_A/.local/share/Steam/logs/console_log.txt"
: > "$HOME_A/fake-steam.log"
printf '2\n' > "$HOME_A/.oc-test-boot-delay"
run_ok "$C4" oc-profile launch steam 844
wait_game_state "$C4" steam 844 opening 60
sleep 0.3
mv "$HOME_A/.local/share/Steam/logs/console_log.txt" "$HOME_A/.local/share/Steam/logs/console_log.previous.txt"
printf 'new log\n' > "$HOME_A/.local/share/Steam/logs/console_log.txt"
wait_attention "$C4" yes 140
touch "$HOME_A/.oc-test-wait-answered"
rm -f "$HOME_A/.oc-test-boot-delay"
wait_game_state "$C4" steam 844 running 120
wait_attention "$C4" no 40
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
pass "T6f K5: attention watcher follows console_log rotation during open"

# K5b: truncation is followed too.
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
rm -f "$HOME_A"/.oc-test-wait-step "$HOME_A"/.oc-test-wait-answered "$HOME_A"/.oc-test-boot-delay
echo ShowEula > "$HOME_A/.oc-test-wait-step"
rm -rf "$HOME_A/.local/share/Steam/logs"
mkdir -p "$HOME_A/.local/share/Steam/logs"
printf 'old log line that will be truncated away\n' > "$HOME_A/.local/share/Steam/logs/console_log.txt"
: > "$HOME_A/fake-steam.log"
printf '2\n' > "$HOME_A/.oc-test-boot-delay"
run_ok "$C4" oc-profile launch steam 845
wait_game_state "$C4" steam 845 opening 60
sleep 0.3
: > "$HOME_A/.local/share/Steam/logs/console_log.txt"
wait_attention "$C4" yes 140
touch "$HOME_A/.oc-test-wait-answered"
rm -f "$HOME_A/.oc-test-boot-delay"
wait_game_state "$C4" steam 845 running 120
wait_attention "$C4" no 40
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 60
rm -f "$HOME_A/.oc-test-wait-step" "$HOME_A/.oc-test-wait-answered"
run_ok "$C4" oc-profile stop --timeout 5
pass "T6f K5: attention watcher follows console_log truncation during open"

# F1: the guard of a cancelled opening expires (test hook shortens 5 min).
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
podman exec -u 0 "$C4" sh -c 'echo 300 > /run/oc-ctl/test-guard-ttl-ms'
write_game_cmd <<'GCMD'
#!/bin/bash
echo started >> "$HOME/.oc-test/f1-late-started"
exec -a oc-test-f1-late sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/.oc-test-install-step"
rm -f "$HOME_A"/.oc-test-install-release "$HOME_A"/.oc-test/install-started \
    "$HOME_A/.oc-test/f1-late-started" "$HOME_A/.oc-test/current-appid"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 830
wait_for_file "$HOME_A/.oc-test/install-started" "F1: install helper never started"
wait_game_state "$C4" steam 830 opening 40
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "F1 cancel outcome"
wait_game_absent "$C4" 30
sleep 0.8
: > "$HOME_A/.oc-test-install-release"
for _ in $(seq 1 120); do [ -f "$HOME_A/.oc-test/f1-late-started" ] && break; sleep 0.05; done
[ -f "$HOME_A/.oc-test/f1-late-started" ] || fail "F1: late start never appeared"
sleep 0.5
if ! podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[o]c-test-f1-late"'; then
    fail "F1: expired guard still closed the late game"
fi
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "F1: late game after guard expiry was tracked as game"
run_ok "$C4" oc-profile stop --timeout 5
rm -f "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
    "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/current-appid
podman exec -u 0 "$C4" sh -c 'rm -f /run/oc-ctl/test-guard-ttl-ms'
pass "T6f F1: guard of a cancelled opening expires after its ttl"

# F1: any other game running ends the guard at once.
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
printf '3\n' > "$HOME_A/.oc-test-boot-delay"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 831
rm -f "$HOME_A/.oc-test-boot-delay"
wait_game_state "$C4" steam 831 opening 40
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "F1 second cancel outcome"
podman exec -u 0 "$C4" test -f /run/oc-ctl/game-guard || fail "F1: guard file missing after cancel"
podman exec -u 0 "$C4" sh -c '
    printf "t6fguard launch steam 832 tree 0 - -\n" > /run/oc-ctl/game-request.tmp
    chmod 0600 /run/oc-ctl/game-request.tmp
    mv -f /run/oc-ctl/game-request.tmp /run/oc-ctl/game-request
    for _ in $(seq 1 50); do
        if [ -f /run/oc-ctl/game-ack ] && grep -q "^t6fguard " /run/oc-ctl/game-ack; then exit 0; fi
        sleep 0.1
    done
    exit 1'
podman exec -u 0 "$C4" test ! -e /run/oc-ctl/game-guard || fail "F1: another game did not clear the guard"
podman exec -u 0 "$C4" sh -c '
    printf "t6fclear clear - - - 0 - -\n" > /run/oc-ctl/game-request.tmp
    chmod 0600 /run/oc-ctl/game-request.tmp
    mv -f /run/oc-ctl/game-request.tmp /run/oc-ctl/game-request
    sleep 0.3'
run_ok "$C4" oc-profile stop --timeout 5
pass "T6f F1: any other game running ends the cancelled opening guard"

fi

# --- T11: source client lives only while its game lives -------------------
t11_cleanup() {
    rm -f "$HOME_A"/.oc-test-phases "$HOME_A"/.oc-test-stage-delay \
        "$HOME_A"/.oc-test-shader-progress "$HOME_A"/.oc-test-slow-shutdown \
        "$HOME_A"/.oc-test-refuse-shutdown "$HOME_A"/.oc-test-ignore-term \
        "$HOME_A"/.oc-test-install-step "$HOME_A"/.oc-test-install-release \
        "$HOME_A"/.oc-test/install-started "$HOME_A"/.oc-test/current-appid \
        "$HOME_A"/.oc-test-wait-step "$HOME_A"/.oc-test/wait-answered \
        "$HOME_A"/.oc-test-wait-then-fail "$HOME_A"/.oc-test/wait-failed-now \
        "$HOME_A"/.oc-test-fail-launch "$HOME_A"/.oc-test-steam-kill \
        "$HOME_A"/.oc-test-boot-delay "$HOME_A"/.oc-test-update \
        "$HOME_A"/.oc-test/update-restarted "$HOME_A"/.oc-test-split-start \
        "$HOME_A"/.oc-test/split-start-release \
        "$HOME_A"/.oc-test/split-start-pending "$HOME_A"/.oc-test-launch-delay \
        "$HOME_A"/.oc-test-auto-steps "$HOME_A"/.oc-test-old-failed \
        "$HOME_A"/.oc-test-slow-step "$HOME_A"/.oc-test-window \
        "$HOME_A"/.oc-test-install-wrapper "$HOME_A"/.oc-test-phased \
        "$HOME_A"/.oc-test-focus-ui "$HOME_A"/.oc-test-game \
        "$HOME_A"/.oc-test-lost-shutdown "$HOME_A"/.oc-test-only-install-script \
        "$HOME_A"/.oc-test-install-script-delay "$HOME_A"/.oc-test-bootstrap-extra \
        "$HOME_A"/.oc-test-launch-fail-after-start \
        "$HOME_A"/.oc-test-startup "$HOME_A"/.oc-test-startup-first \
        "$HOME_A"/.oc-test-startup-ready "$HOME_A"/.oc-test-startup-strand \
        "$HOME_A"/.oc-test-startup-hold "$HOME_A"/.oc-test-startup-slowlog \
        "$HOME_A"/.oc-test/startup-* \
        "$HOME_A"/.oc-test-startup-game-early \
        "$HOME_A"/.oc-test-close-delay "$HOME_A"/.oc-test/close-* \
        "$HOME_A"/.oc-test/updating "$HOME_A"/.oc-test/lost-shutdown-done \
        "$HOME_A"/.oc-test/wait-failed-now "$HOME_A"/.oc-test/action-* \
        "$HOME_A"/.oc-test/current-appid \
        "$HOME_A"/.oc-test-restart-on-shutdown \
        "$HOME_A"/.oc-test-restart-ready-delay "$HOME_A"/.oc-test-restarting \
        "$HOME_A"/.oc-test/restart-ready \
        "$HOME_A"/.oc-test-lingering-child \
        "$HOME_A"/.oc-test/lingering-child.pid "$HOME_A"/.oc-test/lingering.log \
        2>/dev/null || true
    podman exec -u 0 "$C4" rm -f /run/oc-ctl/test-client-close-timeout-ms \
        /run/oc-ctl/test-source-gone-grace-ms \
        /run/oc-ctl/test-update-gone-grace-ms 2>/dev/null || true
}

t11_startup_reset() {
    t11_cleanup
    rm -f "$HOME_A"/.oc-test-startup "$HOME_A"/.oc-test-startup-first \
        "$HOME_A"/.oc-test-startup-ready "$HOME_A"/.oc-test-startup-strand \
        "$HOME_A"/.oc-test-startup-hold "$HOME_A"/.oc-test-startup-slowlog \
        "$HOME_A"/.oc-test-startup-game-early \
        "$HOME_A"/.oc-test/startup-* 2>/dev/null || true
    podman exec -u 0 "$C4" rm -f /run/oc-ctl/test-source-gone-grace-ms 2>/dev/null || true
}
write_game_cmd() { # body
    cat > "$HOME_A/.oc-test-game-cmd"
    chmod 0755 "$HOME_A/.oc-test-game-cmd"
}

if [ -z "${OC_TEST_ONLY_L126:-}" ]; then

# T11 usage: prepare is gone completely.
expect_rc 2 "$C4" oc-profile prepare steam
assert_grep "$LAST_ERR" 'usage' "T11: oc-profile prepare was still accepted"

# T11-1: pick starts no Steam; the first opening starts it cold with real
# stage logs, shader progress, and one report per change (never duplicates).
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile pick a
[ ! -e "$HOME_A/fake-steam.log" ] || [ ! -s "$HOME_A/fake-steam.log" ] \
    || fail "T11: pick started Steam (prepare still running)"
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "T11: pick created a game"
t11_cleanup
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
: > "$HOME_A/.oc-test-game"
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
printf '0.15\n' > "$HOME_A/.oc-test-phases"
printf '3\n' > "$HOME_A/.oc-test-stage-delay"
printf '3\n' > "$HOME_A/.oc-test-shader-progress"
T11_OBS="$TMP/t11-stages.jsonl"
: > "$T11_OBS"
( podman exec -u 0 "$C4" oc-profile launch steam 332310 >"$TMP/t11-launch.out" 2>"$TMP/t11-launch.err"; echo $? >"$TMP/t11-launch.rc" ) &
T11_LAUNCH=$!
for _ in $(seq 1 800); do
    game_json_of "$C4"
    printf '%s\n' "$GAME_JSON" >> "$T11_OBS"
    if [ -f "$TMP/t11-launch.rc" ] && grep -q '"state":"running"' "$T11_OBS"; then break; fi
    sleep 0.05
done
wait "$T11_LAUNCH" 2>/dev/null || true
assert_eq "$(cat "$TMP/t11-launch.rc")" "0" "T11: cold launch failed: $(cat "$TMP/t11-launch.err")"
assert_grep "$(cat "$TMP/t11-launch.out")" 'Steam is starting, launch queued' "T11: cold launch was not queued"
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/bootstrap_log.txt")" 'Startup - updater built' "T11: normal opening did not write Startup - updater built"
python3 - "$T11_OBS" "$GAME_API4_LOG" <<'PYX' || fail "T11: stage/progress reports are incomplete or duplicated"
import json, sys
api=[]
for line in open(sys.argv[2]):
    line=line.strip()
    if not line: continue
    d=json.loads(line)
    if d.get("source")!="steam" or d.get("id")!="332310": continue
    st=d.get("stage")
    pr=d.get("progress")
    if st is not None:
        assert st in ("starting_client","updating_client","signing_in","syncing","installing","preparing_graphics","launching","closing_game","closing_client"), d
    if pr is not None:
        assert isinstance(pr,int) and not isinstance(pr,bool) and 0 <= pr <= 100 and st is not None, d
    key=(d.get("state"), d.get("source"), d.get("id"), st, pr, d.get("attention"))
    if api: assert key != api[-1], ("duplicate identical report", d)
    api.append(key)
for want in ("starting_client","signing_in","installing","syncing","preparing_graphics","launching"):
    assert any(k[3]==want for k in api), ("missing stage report "+want, api)
assert not any(k[3]=="updating_client" for k in api), ("normal cold opening reported updating_client for Startup - updater built", api)
assert any(k[3]=="preparing_graphics" and isinstance(k[4],int) and k[4]>=50 for k in api), "shader progress never advanced in reports"
assert any(k[0]=="running" and k[3] is None for k in api), "running report did not clear stage"
obs=[]
for line in open(sys.argv[1]):
    line=line.strip()
    if not line: continue
    d=json.loads(line)
    g=d.get("game")
    if g: obs.append(g)
for want in ("launching","installing","syncing","preparing_graphics"):
    assert any(g.get("stage")==want for g in obs), ("status never showed "+want, obs[-5:])
assert any(g.get("stage")=="preparing_graphics" and isinstance(g.get("progress"),int) and g.get("progress",0)>=50 for g in obs), "status never showed shader progress >= 50"
assert any(g.get("state")=="running" and "stage" not in g and "progress" not in g for g in obs), "status running did not clear stage"
PYX
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T11: close after staged opening"
wait_game_absent "$C4" 60
pass "T11: pick starts no Steam; a cold opening reports real stages and shader progress without duplicate reports"

# T11-B1: a normal opening with Startup - updater built plus update checks
# never reports updating_client.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
: > "$HOME_A/.oc-test-game"
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
cat > "$HOME_A/.oc-test-bootstrap-extra" <<'BOOT'
Checking for available updates...
Downloading manifest: https://client-update.invalid/steam_client
BOOT
run_ok "$C4" oc-profile launch steam 332330
wait_game_state "$C4" steam 332330 running 120
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/bootstrap_log.txt")" 'Startup - updater built' "T11-B1: Startup - updater built not logged"
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/bootstrap_log.txt")" 'Checking for available updates' "T11-B1: update check not logged"
assert_not_grep "$(cat "$GAME_API4_LOG")" '"stage":"updating_client"' "T11-B1: normal opening reported updating_client"
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
t11_cleanup
pass "T11-B1: Startup - updater built and update checks do not report updating_client"

# T11-e: ProcessingInstallScript is installing only when it lasts > ~3 s;
# DownloadingDepots still reports installing.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
: > "$HOME_A/.oc-test-only-install-script"
printf '0.5\n' > "$HOME_A/.oc-test-install-script-delay"
run_ok "$C4" oc-profile launch steam 332331
wait_game_state "$C4" steam 332331 running 120
assert_not_grep "$(cat "$GAME_API4_LOG")" '"stage":"installing"' "T11-e: short ProcessingInstallScript reported installing"
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
: > "$HOME_A/.oc-test-game"
printf '10\n' > "$HOME_A/.oc-test-install-script-delay"
run_ok "$C4" oc-profile launch steam 332332
for _ in $(seq 1 300); do
    grep -qE '"id":"332332".*"stage":"installing"' "$GAME_API4_LOG" 2>/dev/null && break
    sleep 0.1
done
grep -qE '"id":"332332".*"stage":"installing"' "$GAME_API4_LOG" \
    || fail "T11-e: long ProcessingInstallScript never reported installing after the threshold"
python3 - "$GAME_API4_LOG" 332332 <<'PYX' || fail "T11-e: installing was not reported while opening"
import json, sys
events=[]
for line in open(sys.argv[1]):
    line=line.strip()
    if not line: continue
    d=json.loads(line)
    if d.get("source")!="steam" or d.get("id")!=sys.argv[2]: continue
    events.append((d.get("state"), d.get("stage")))
inst=[i for i,(state,stage) in enumerate(events) if stage=="installing"]
assert inst, ("installing never reported", events)
i=inst[0]
assert events[i][0]=="opening", ("installing not reported while opening", events)
assert not any(state in ("closing","ended") for state,_ in events[:i]), ("opening ended before installing", events)
assert not any(state=="running" for state,_ in events[:i]), ("game ran before installing", events)
PYX
wait_game_state "$C4" steam 332332 running 400
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
t11_cleanup
pass "T11-e: ProcessingInstallScript reports installing only after about 3 s"

# T11-b: a lost first steam -shutdown is asked once more within the same
# close, still one close and truthful logs.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
touch "$HOME_A/.oc-test-lost-shutdown"
podman exec -u 0 "$C4" sh -c 'echo 4000 > /run/oc-ctl/test-client-close-timeout-ms'
run_ok "$C4" oc-profile launch steam 332333
wait_game_state "$C4" steam 332333 running 120
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=closed$' "T11-b: lost shutdown close outcome"
wait_game_absent "$C4" 120
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'lost-shutdown' "T11-b: first shutdown was not dropped"
assert_eq "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "2" "T11-b: lost shutdown was not asked once more"
podman exec -u 0 "$C4" sh -c 'grep -q "requesting steam -shutdown once more" /run/oc-ctl/game-watch.log' \
    || fail "T11-b: shutdown resend was not logged"
t11_cleanup
pass "T11-b: a lost shutdown request is asked once more within the same close"

# T11-a: Steam is not asked to shut down while it is replacing its own files.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '6\n' > "$HOME_A/.oc-test-update"
run_ok "$C4" oc-profile launch steam 332335
wait_game_state "$C4" steam 332335 opening 120
wait_game_stage "$C4" updating_client 300
( podman exec -u 0 "$C4" oc-profile close-game --timeout 1 >"$TMP/t11a.out" 2>"$TMP/t11a.err"; echo $? >"$TMP/t11a.rc" ) &
t11a_pid=$!
wait "$t11a_pid" 2>/dev/null || true
assert_eq "$(cat "$TMP/t11a.rc")" "0" "T11-a: close during update failed: $(cat "$TMP/t11a.err")"
assert_not_grep "$(cat "$HOME_A/fake-steam.log")" 'shutdown-while-updating' "T11-a: shutdown asked while Steam replaced its files"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "T11-a: client was never asked to shut down after the update"
wait_game_absent "$C4" 120
t11_cleanup
pass "T11-a: Steam is not asked to shut down during its update"

# T11-d: a launch that fails after starting the client closes it first.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
echo 2 > "$HOME_A/.oc-test-boot-delay"
touch "$HOME_A/.oc-test-launch-fail-after-start"
expect_rc 4 "$C4" oc-profile launch steam 332334
assert_grep "$LAST_ERR" 'failed' "T11-d: launch failure not reported"
assert_grep "$(cat "$HOME_A/fake-steam.log")" '^invoke -gamepadui' "T11-d: client was not started before failure"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "T11-d: failed launch did not close its client"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T11-d: failed launch left the client running"
fi
wait_game_absent "$C4" 120
t11_cleanup
pass "T11-d: a launch failure after starting the client closes it before reporting"

# T11-2: ProcessingShaderCache waiting is not a question (no attention), while
# a real launch option question still raises attention after the delay.
t11_cleanup
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
echo ProcessingShaderCache > "$HOME_A/.oc-test-wait-step"
rm -f "$HOME_A/.oc-test/wait-answered"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 332311
wait_game_state "$C4" steam 332311 opening 120
for _ in $(seq 1 200); do
    grep -q 'waiting for user response to ProcessingShaderCache' "$HOME_A/.local/share/Steam/logs/console_log.txt" 2>/dev/null && break
    sleep 0.05
done
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")" 'waiting for user response to ProcessingShaderCache' "T11: shader cache wait step not modeled"
sleep 2.2
game_json_of "$C4"
st=$(printf '%s' "$GAME_JSON" | python3 -c 'import json,sys; g=json.load(sys.stdin).get("game") or {}; print(g.get("state","-"), g.get("attention",False))')
[ "$st" = "opening False" ] || fail "T11: ProcessingShaderCache wait raised attention: $st"
touch "$HOME_A/.oc-test/wait-answered"
wait_game_state "$C4" steam 332311 running 200
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
rm -f "$HOME_A/.oc-test-wait-step" "$HOME_A/.oc-test/wait-answered"
# real question still raises attention
run_ok "$C4" oc-profile pick a
echo ShowLaunchOption > "$HOME_A/.oc-test-wait-step"
rm -f "$HOME_A/.oc-test/wait-answered"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 332312
wait_game_state "$C4" steam 332312 opening 120
wait_attention "$C4" yes 200
game_state_of "$C4"
assert_eq "$GAME_STATE" "opening" "T11: launch option question ended opening"
touch "$HOME_A/.oc-test/wait-answered"
wait_game_state "$C4" steam 332312 running 200
wait_attention "$C4" no 120
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
t11_cleanup
pass "T11: ProcessingShaderCache wait does not raise attention; a real launch option question does"

# T11-3: slow graceful shutdown (cloud upload model): helpers outlive the main
# pid; close-game answers only once all client processes are gone.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
printf '4\n' > "$HOME_A/.oc-test-slow-shutdown"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332320
wait_game_state "$C4" steam 332320 running 120
( podman exec -u 0 "$C4" oc-profile close-game --timeout 2 >"$TMP/t11-close.out" 2>"$TMP/t11-close.err"; echo $? >"$TMP/t11-close.rc" ) &
T11_CLOSE=$!
wait_game_state "$C4" steam 332320 closing 120
wait_game_stage "$C4" closing_client 200
wait_log_grep "$HOME_A/fake-steam.log" 'invoke -shutdown' "T11: slow shutdown was not requested"
for _ in $(seq 1 200); do
    if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]teamwebhelper"'; then break; fi
    sleep 0.05
done
podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]teamwebhelper"' \
    || fail "T11: slow shutdown helper did not outlive the main pid"
sleep 0.5
[ ! -e "$TMP/t11-close.rc" ] || fail "T11: close-game answered while the client helper was still alive"
wait_game_state "$C4" steam 332320 closing 120
game_stage_now "$C4"
assert_eq "$G_STAGE" "closing_client" "T11: closing helper state lost before the helper ended"
wait "$T11_CLOSE" 2>/dev/null || true
assert_eq "$(cat "$TMP/t11-close.rc")" "0" "T11: slow close failed: $(cat "$TMP/t11-close.err")"
assert_grep "$(cat "$TMP/t11-close.out")" '^outcome=closed$' "T11: slow close outcome"
wait_game_absent "$C4" 120
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]teamwebhelper"'; then
    fail "T11: close-game returned with a client helper still alive"
fi
podman exec -u 0 "$C4" sh -c 'grep -q "requesting steam -shutdown" /run/oc-ctl/game-watch.log' \
    || fail "T11: client shutdown request not logged"
podman exec -u 0 "$C4" sh -c 'grep -q "client closed gracefully" /run/oc-ctl/game-watch.log' \
    || fail "T11: graceful client close not logged"
t11_cleanup
pass "T11: slow graceful shutdown waits for all client processes before close-game answers"

# T11-4: a client that refuses to close gets TERM then KILL, truthfully logged,
# within the shortened bound.
t11_cleanup
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
touch "$HOME_A/.oc-test-refuse-shutdown" "$HOME_A/.oc-test-ignore-term"
: > "$HOME_A/fake-steam.log"
podman exec -u 0 "$C4" sh -c 'echo 400 > /run/oc-ctl/test-client-close-timeout-ms'
run_ok "$C4" oc-profile launch steam 332321
wait_game_state "$C4" steam 332321 running 120
gw_before=$(podman exec -u 0 "$C4" sh -c 'wc -c < /run/oc-ctl/game-watch.log')
t0=$(date +%s)
run_ok "$C4" oc-profile close-game --timeout 1
t1=$(date +%s)
assert_grep "$LAST_OUT" '^outcome=closed$' "T11: stubborn client close outcome"
[ $((t1 - t0)) -ge 1 ] || fail "T11: stubborn client close returned too fast (${t0}-${t1}s)"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'invoke -shutdown' "T11: stubborn client did not receive shutdown request"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'stubborn: ignored shutdown' "T11: stubborn model not active"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'term-ignored' "T11: stubborn client did not receive TERM before KILL"
wait_game_absent "$C4" 120
podman exec -u 0 "$C4" sh -c 'grep -q "sending SIGTERM" /run/oc-ctl/game-watch.log && grep -q "sending SIGKILL" /run/oc-ctl/game-watch.log && grep -q "client closed after SIGKILL" /run/oc-ctl/game-watch.log' \
    || fail "T11: TERM/KILL escalation was not logged truthfully"
assert_not_grep "$(podman exec -u 0 "$C4" sh -c "tail -c +$((gw_before + 1)) /run/oc-ctl/game-watch.log")" 'client closed gracefully' \
    "T11: forced kill was logged as a graceful close"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T11: stubborn client survived SIGKILL"
fi
t11_cleanup
pass "T11: a client that refuses to close is TERM then KILL with truthful logs"

# T11-5: a client dying by itself while its game runs still lets the game end
# properly (no stuck closing, ended exited).
t11_cleanup
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
sleep 6
exit 0
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 332322
wait_game_state "$C4" steam 332322 running 120
touch "$HOME_A/.oc-test-steam-kill"
wait_log_grep "$HOME_A/fake-steam.log" 'steam-dying' "T11: client did not die while the game ran"
sleep 0.4
game_state_of "$C4"
assert_eq "$GAME_SOURCE/$GAME_ID/$GAME_STATE" "steam/332322/running" "T11: client death hid the running game"
wait_game_absent "$C4" 240
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"332322","reason":"exited"\}' "T11: game did not end exited after its client died"
t11_cleanup
pass "T11: a client dying by itself while its game runs still ends the game properly"

# T11-6: a cold opening whose client updates itself (new pid) follows the new
# client and reports updating_client progress; the game opens once.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
printf '7\n' > "$HOME_A/.oc-test-update"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
T11_OBS="$TMP/t11-update.jsonl"; : > "$T11_OBS"
( podman exec -u 0 "$C4" oc-profile launch steam 332323 >"$TMP/t11-upd.out" 2>"$TMP/t11-upd.err"; echo $? >"$TMP/t11-upd.rc" ) &
T11_UPD=$!
for _ in $(seq 1 400); do
    game_json_of "$C4"
    printf '%s\n' "$GAME_JSON" >> "$T11_OBS"
    if [ -f "$TMP/t11-upd.rc" ] && grep -q '"state":"running"' "$T11_OBS"; then break; fi
    sleep 0.05
done
wait "$T11_UPD" 2>/dev/null || true
assert_eq "$(cat "$TMP/t11-upd.rc")" "0" "T11: update launch failed: $(cat "$TMP/t11-upd.err")"
wait_game_state "$C4" steam 332323 running 400
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "2" "T11: update restart did not replace the client process"
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/332323' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "T11: update restart delivered the game wrong number of times"
python3 - "$T11_OBS" <<'PYX' || fail "T11: updating_client stage/progress not observed"
import json,sys
obs=[]
for line in open(sys.argv[1]):
    d=json.loads(line); g=d.get("game")
    if g: obs.append(g)
assert any(g.get("stage")=="updating_client" for g in obs), "no updating_client"
assert any(g.get("stage")=="updating_client" and isinstance(g.get("progress"),int) for g in obs), "no updating_client progress"
assert any(g.get("state")=="running" for g in obs), "no running"
PYX
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T11: close after update restart"
wait_game_absent "$C4" 120
t11_cleanup
pass "T11: cold client self-update restart follows the new pid and reports updating progress"

# T11-7: two close-game calls at once join the one client shutdown; one wins.
t11_cleanup
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
printf '2\n' > "$HOME_A/.oc-test-slow-shutdown"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332324
wait_game_state "$C4" steam 332324 running 120
( set +e; podman exec -u 0 "$C4" oc-profile close-game --timeout 2 >"$TMP/t11-c1.out" 2>"$TMP/t11-c1.err"; echo $? >"$TMP/t11-c1.rc" ) &
T11_C1=$!
( set +e; podman exec -u 0 "$C4" oc-profile close-game --timeout 2 >"$TMP/t11-c2.out" 2>"$TMP/t11-c2.err"; echo $? >"$TMP/t11-c2.rc" ) &
T11_C2=$!
wait "$T11_C1" 2>/dev/null || true
wait "$T11_C2" 2>/dev/null || true
rcs="$(cat "$TMP/t11-c1.rc") $(cat "$TMP/t11-c2.rc")"
case "$rcs" in
    "0 2"|"2 0") ;;
    *) fail "T11: two concurrent close-game calls returned '$rcs'" ;;
esac
assert_eq "$(grep -c 'invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "T11: concurrent close-game sent two shutdowns"
if [ "$(cat "$TMP/t11-c1.rc")" = "0" ]; then
    assert_grep "$(cat "$TMP/t11-c1.out")" '^outcome=closed$' "T11: concurrent close outcome"
else
    assert_grep "$(cat "$TMP/t11-c2.out")" '^outcome=closed$' "T11: concurrent close outcome"
fi
wait_game_absent "$C4" 120
t11_cleanup
pass "T11: close-game twice at once joins one shutdown (one closed, one no_game)"

# T11-8: profile change while the client is closing joins the shared close,
# never deadlocks, never sends a second shutdown, and the next profile works.
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
sleep 1
exit 0
GCMD
: > "$HOME_A/.oc-test-game"
printf '4\n' > "$HOME_A/.oc-test-slow-shutdown"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332325
wait_game_state "$C4" steam 332325 running 120
wait_game_stage "$C4" closing_client 160
wait_log_grep "$HOME_A/fake-steam.log" 'invoke -shutdown' "T11: natural end did not start client close"
t0=$(date +%s)
run_ok "$C4" oc-profile pick b
t1=$(date +%s)
[ $((t1 - t0)) -le 40 ] || fail "T11: profile change during closing_client took ${t0}-${t1}s"
parse_status "$C4"
assert_eq "$S_PROFILE" "b" "T11: profile change during closing_client did not activate b"
assert_eq "$S_RUNNING" "true" "T11: profile b not running"
game_state_of "$C4"
assert_eq "$GAME_STATE" "-" "T11: game survived profile change during closing_client"
assert_eq "$(grep -c 'invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "T11: profile change sent a second shutdown"
run_ok "$C4" oc-profile stop --timeout 5
t11_cleanup
pass "T11: profile change during closing_client joins the close and switches cleanly"

# T11-9: leftover client helpers never make Steam look alive; the next opening
# starts from zero (fresh cold client, action ids from 1, clean URL delivery).
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332326
wait_game_state "$C4" steam 332326 running 120
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
# Plant a leftover helper (not a main -gamepadui process) before the next open.
podman exec -d -u 0 "$C4" sh -c '
    exec nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- \
    setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
    --bounding-set=-all --no-new-privs -- \
    env -i HOME=/home/player PATH=/usr/bin:/bin \
    sh -c "exec -a /home/player/.local/share/Steam/ubuntu12_64/steamwebhelper sleep 8"
' >/dev/null 2>&1 </dev/null || true
sleep 0.2
before_gp=$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")
: > "$HOME_A/.local/share/Steam/logs/console_log.txt"
run_ok "$C4" oc-profile launch steam 332327
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "T11: leftover helper hid the cold launch"
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "$((before_gp + 1))" "T11: leftover helper made launch think Steam was alive"
wait_game_state "$C4" steam 332327 running 120
assert_eq "$(grep -c 'ExecuteSteamURL:.*steam://rungameid/332327' "$HOME_A/.local/share/Steam/logs/console_log.txt")" "1" "T11: next opening delivered wrong count"
assert_grep "$(cat "$HOME_A/.local/share/Steam/logs/console_log.txt")" 'GameAction \[AppID 332327, ActionID 1\]' "T11: next opening did not restart action ids"
podman exec -u 0 "$C4" pkill -KILL -f 'steamwebhelper sleep 8' 2>/dev/null || true
t11_cleanup
run_ok "$C4" oc-profile stop --timeout 5
pass "T11: leftover client helpers never look alive; the next opening starts from zero"

# T11-start-begin
# Steam's real cold start has a gap with no matching process (steam.sh ->
# wrapper -> steam re-exec): opening must tolerate it, dying for good must
# fail only after the grace, cancel during the gap must close quickly with
# one close and nothing left, and a late game start stays unseen and closed.

# Opening through the gap (0.8 s and 2 s) succeeds with stages in order and
# no closing report or shutdown request.
for gap in 0.8 2; do
    t11_startup_reset
    run_ok "$C4" oc-profile stop --timeout 10
    run_ok "$C4" oc-profile pick a
    write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
    : > "$HOME_A/.oc-test-game"
    : > "$HOME_A/fake-steam.log"
    : > "$GAME_API4_LOG"
    printf '0.15\n' > "$HOME_A/.oc-test-stage-delay"
    printf '%s\n' "$gap" > "$HOME_A/.oc-test-startup"
    run_ok "$C4" oc-profile launch steam 332340
    assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "T11-start: opening with gap $gap was not queued"
    wait_game_state "$C4" steam 332340 running 400
    assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "2" "T11-start: gap $gap did not start the client twice (first pid, new pid)"
    [ -f "$HOME_A/.oc-test/startup-gap" ] || fail "T11-start: gap $gap did not model the start-up gap"
    [ -f "$HOME_A/.oc-test/startup-second" ] || fail "T11-start: gap $gap did not model the new pid"
    wait_for_file "$HOME_A/.oc-test/startup-ready" "T11-start: gap $gap client never became ready"
    assert_eq "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "0" "T11-start: gap $gap sent a shutdown while opening"
    python3 - "$GAME_API4_LOG" 332340 <<'PYX' || fail "T11-start: gap $gap stages were not in order or a closing report appeared"
import json, sys
api=[]
for line in open(sys.argv[1]):
    line=line.strip()
    if not line: continue
    d=json.loads(line)
    if d.get("source")!="steam" or d.get("id")!=sys.argv[2]: continue
    api.append((d.get("state"), d.get("stage")))
order=["starting_client","signing_in","launching","installing","syncing"]
stages=[st for state,st in api if st in order]
assert "closing" not in [state for state,_ in api], ("closing reported while opening through gap", api)
assert not any(state=="ended" for state,_ in api), ("ended reported while opening through gap", api)
first={}
for i,st in enumerate(stages): first.setdefault(st,i)
for want in order: assert want in first, ("missing stage "+want, api)
assert [first[w] for w in order] == sorted(first[w] for w in order), ("stages out of order", api)
assert any(state=="running" for state,_ in api), ("never running", api)
PYX
    game_stage_now "$C4"
    assert_eq "$G_STAGE" "-" "T11-start: running did not clear the stage"
    run_ok "$C4" oc-profile close-game --timeout 2
    assert_grep "$LAST_OUT" '^outcome=closed$' "T11-start: close after opening through gap $gap"
    assert_eq "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "T11-start: normal close after opening through gap $gap sent one shutdown"
    wait_game_absent "$C4" 120
done
t11_startup_reset
pass "T11-start: opening through the start-up gap succeeds with stages in order and no closing report"

# A Steam that dies for good while opening fails only after the grace, not on
# one scan, and still reports the safe failed message.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '0.8\n' > "$HOME_A/.oc-test-startup"
printf '0.7\n' > "$HOME_A/.oc-test-startup-first"
touch "$HOME_A/.oc-test-startup-strand"
podman exec -u 0 "$C4" sh -c 'echo 4000 > /run/oc-ctl/test-source-gone-grace-ms'
run_ok "$C4" oc-profile launch steam 332341
assert_grep "$LAST_OUT" 'Steam is starting, launch queued' "T11-start: dying opening was not queued"
wait_for_file "$HOME_A/.oc-test/startup-gap" "T11-start: dying opening never exited its first process"
wait_game_state "$C4" steam 332341 opening 120
sleep 0.6
game_state_of "$C4"
assert_eq "$GAME_STATE" "opening" "T11-start: source death failed the opening on one scan instead of after the grace"
wait_game_absent "$C4" 200
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"332341","reason":"failed","message":"the source ended before the game started"\}' "T11-start: a source dying for good during opening did not fail after the grace"
assert_eq "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "0" "T11-start: dying during opening sent a shutdown without a client"
t11_startup_reset
pass "T11-start: Steam dying for good during opening fails after the grace"

# Cancelling an opening in the first second, during the gap and just after it
# ends closes in <15 s, in one close, with requests repeated until the
# starting client can hear them, never showing or leaving a late game.
for iter in 1 2 3 4 5; do
    case "$iter" in
        1) mode=early; gap=0.8 ;;
        2) mode=gap; gap=0.8 ;;
        3) mode=after; gap=0.8 ;;
        4) mode=gap; gap=2 ;;
        5) mode=after; gap=2 ;;
    esac
    t11_startup_reset
    run_ok "$C4" oc-profile stop --timeout 10
    run_ok "$C4" oc-profile pick a
    write_game_cmd <<'GCMD'
#!/bin/bash
echo started > "$HOME/.oc-test/start-cancel-game"
exec -a oc-start-cancel-game sleep 300
GCMD
    : > "$HOME_A/.oc-test-game"
    : > "$HOME_A/fake-steam.log"
    : > "$GAME_API4_LOG"
    printf '%s\n' "$gap" > "$HOME_A/.oc-test-startup"
    printf '3\n' > "$HOME_A/.oc-test-startup-ready"
    : > "$HOME_A/.oc-test-startup-game-early"
    ( podman exec -u 0 "$C4" oc-profile launch steam 332342 >"$TMP/t11-start-launch.out" 2>"$TMP/t11-start-launch.err"; echo $? >"$TMP/t11-start-launch.rc" ) &
    lp=$!
    case "$mode" in
        early)
            sleep 0.3
            ;;
        gap)
            wait_for_file "$HOME_A/.oc-test/startup-gap" "T11-start: gap did not open before cancel"
            sleep 0.1
            ;;
        after)
            wait_for_file "$HOME_A/.oc-test/startup-second" "T11-start: new pid did not start before cancel"
            sleep 0.05
            ;;
    esac
    t0=$(date +%s)
    run_ok "$C4" oc-profile close-game --timeout 2
    t1=$(date +%s)
    assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "T11-start: cancel $iter did not report cancel_requested"
    [ $((t1 - t0)) -lt 15 ] || fail "T11-start: cancel $iter took ${t0}-${t1}s (expected < 15s)"
    wait "$lp" 2>/dev/null || true
    assert_eq "$(cat "$TMP/t11-start-launch.rc")" "0" "T11-start: launch $iter failed: $(cat "$TMP/t11-start-launch.err")"
    wait_game_absent "$C4" 120
    assert_not_grep "$(cat "$GAME_API4_LOG")" '"state":"running","source":"steam","id":"332342"' "T11-start: cancel $iter showed the late game as running"
    if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -qE "[s]team -gamepadui|[o]c-start-cancel-game"'; then
        fail "T11-start: cancel $iter left a client or late game process running"
    fi
    if [ "$mode" = "gap" ]; then
        [ -f "$HOME_A/.oc-test/start-cancel-game" ] \
            || fail "T11-start: cancel $iter never had a late game start (test invalid)"
        assert_grep "$(cat "$HOME_A/fake-steam.log")" 'shutdown-before-ready' "T11-start: cancel $iter never asked in the start-up gap"
        [ "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" -ge 2 ] \
            || fail "T11-start: cancel $iter did not repeat a request the starting client could not hear"
    fi
done
t11_startup_reset
pass "T11-start: cancelling an opening at 0.3 s, in and after the gap closes quickly (<15 s) with one close and nothing left (5 times)"
# T11-verify-update-begin
# B1: Steam killed during its self-update has no client process at all; the
# longer update absence grace is finite, the opening fails, nothing is left and
# the next opening works.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '12\n' > "$HOME_A/.oc-test-update"
podman exec -u 0 "$C4" sh -c 'echo 2000 > /run/oc-ctl/test-update-gone-grace-ms'
run_ok "$C4" oc-profile launch steam 332350
wait_game_stage "$C4" updating_client 200
t0=$(date +%s)
podman exec -u 0 "$C4" pkill -KILL -f 'steam -gamepadui'
wait_game_absent "$C4" 120
t1=$(date +%s)
printf '[test] T11: self-update death opening ended in %ss\n' "$((t1 - t0))"
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"332350","reason":"failed","message":"the source ended before the game started"\}' "T11: Steam dying during its self-update did not fail the opening after the update grace"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T11: Steam dying during its self-update left a client process running"
fi
rm -f "$HOME_A/.oc-test-update"
t11_startup_reset
: > "$HOME_A/.oc-test-game"
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332351
wait_game_state "$C4" steam 332351 running 200
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
t11_startup_reset
pass "T11: Steam dying during its self-update ends the opening"

# B1 cancel: cancelling an opening after the client died during its update
# closes in a bounded time, leaves nothing and the next opening works.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
printf '12\n' > "$HOME_A/.oc-test-update"
podman exec -u 0 "$C4" sh -c 'echo 2000 > /run/oc-ctl/test-update-gone-grace-ms; echo 8000 > /run/oc-ctl/test-client-close-timeout-ms'
run_ok "$C4" oc-profile launch steam 332352
wait_game_stage "$C4" updating_client 200
podman exec -u 0 "$C4" pkill -KILL -f 'steam -gamepadui'
t0=$(date +%s)
run_ok "$C4" oc-profile close-game --timeout 2
t1=$(date +%s)
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "T11: cancelling after a self-update death did not report cancel_requested"
printf '[test] T11: cancel after self-update death: %ss\n' "$((t1 - t0))"
[ $((t1 - t0)) -le 10 ] || fail "T11: cancelling after a self-update death took ${t0}-${t1}s (expected <= 10s)"
wait_game_absent "$C4" 120
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T11: cancelling after a self-update death left a client process running"
fi
rm -f "$HOME_A/.oc-test-update"
t11_startup_reset
: > "$HOME_A/.oc-test-game"
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332353
wait_game_state "$C4" steam 332353 running 200
run_ok "$C4" oc-profile close-game --timeout 2
wait_game_absent "$C4" 120
t11_startup_reset
pass "T11: cancelling after a Steam self-update death closes quickly and leaves nothing"

# T11-verify-update-end

# T11-verify-close-begin
# A3: once the client is listening, at most one repeat after 5 s without any
# sign of closing (at most 2 requests total). A client that never answers
# (45 s to close in the field) is shortened with the close-timeout hook.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
touch "$HOME_A/.oc-test-refuse-shutdown"
: > "$HOME_A/fake-steam.log"
podman exec -u 0 "$C4" sh -c 'echo 6000 > /run/oc-ctl/test-client-close-timeout-ms'
run_ok "$C4" oc-profile launch steam 332354
wait_game_state "$C4" steam 332354 running 200
run_ok "$C4" oc-profile close-game --timeout 1
assert_grep "$LAST_OUT" '^outcome=closed$' "T11: silent client close outcome"
wait_game_absent "$C4" 120
nsh=$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)
printf '[test] T11: silent listening client shutdown requests: %s\n' "$nsh"
assert_eq "$nsh" "2" "T11: a listening client that showed no sign of closing got more than one repeat"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'stubborn: ignored shutdown' "T11: silent client model not active"
podman exec -u 0 "$C4" sh -c 'grep -q "requesting steam -shutdown once more" /run/oc-ctl/game-watch.log' \
    || fail "T11: the single repeat for a silent listening client was not logged"
t11_startup_reset
pass "T11: once listening, at most one shutdown repeat is sent"

# A normal slow close (6 s here; 4-7 s in real Steam) writes Steam's own
# accepted-shutdown log line and gets exactly one request.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
printf '6\n' > "$HOME_A/.oc-test-close-delay"
: > "$HOME_A/fake-steam.log"
run_ok "$C4" oc-profile launch steam 332355
wait_game_state "$C4" steam 332355 running 200
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T11: normal slow close outcome"
wait_game_absent "$C4" 120
nsh=$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)
printf '[test] T11: normal close shutdown requests: %s\n' "$nsh"
assert_eq "$nsh" "1" "T11: a normal close that accepted the shutdown sent more than one request"
t11_startup_reset
pass "T11: a normal close signs its accepted shutdown and gets one request"
# T11-verify-close-end

# T11-verify-handover-begin
# A3 hand-over signal: real Steam writes Shutdown during the first-process
# hand-over, before the second Startup; cancelling in that window must keep
# the 1 s repeats (the hand-over Shutdown is not "the client heard us"), five
# times each, under 15 s and leaving nothing.
for iter in 1 2 3 4 5; do
    t11_startup_reset
    run_ok "$C4" oc-profile stop --timeout 10
    run_ok "$C4" oc-profile pick a
    write_game_cmd <<'GCMD'
#!/bin/bash
exec -a oc-start-handover-game sleep 300
GCMD
    : > "$HOME_A/.oc-test-game"
    : > "$HOME_A/fake-steam.log"
    : > "$GAME_API4_LOG"
    printf '0.8\n' > "$HOME_A/.oc-test-startup"
    printf '1.5\n' > "$HOME_A/.oc-test-startup-ready"
    touch "$HOME_A/.oc-test-startup-hold" "$HOME_A/.oc-test-startup-slowlog"
    ( podman exec -u 0 "$C4" oc-profile launch steam 332360 >"$TMP/t11-ho-launch.out" 2>"$TMP/t11-ho-launch.err"; echo $? >"$TMP/t11-ho-launch.rc" ) &
    lp=$!
    wait_for_file "$HOME_A/.oc-test/startup-handover" "T11 hand-over: Shutdown was never logged"
    [ ! -e "$HOME_A/.oc-test/startup-second" ] || fail "T11 hand-over: second Startup escaped the hold"
    t0=$(date +%s)
    ( podman exec -u 0 "$C4" oc-profile close-game --timeout 2 >"$TMP/t11-ho-close.out" 2>"$TMP/t11-ho-close.err"; echo $? >"$TMP/t11-ho-close.rc" ) &
    cp=$!
    sleep 0.3
    rm -f "$HOME_A/.oc-test-startup-hold"
    wait "$cp" 2>/dev/null || true
    t1=$(date +%s)
    assert_eq "$(cat "$TMP/t11-ho-close.rc")" "0" "T11 hand-over: close failed: $(cat "$TMP/t11-ho-close.err")"
    assert_grep "$(cat "$TMP/t11-ho-close.out")" '^outcome=cancel_requested$' "T11 hand-over: did not report cancel_requested"
    [ $((t1 - t0)) -lt 15 ] || fail "T11 hand-over: cancel between Shutdown and Startup took ${t0}-${t1}s (expected <15s)"
    wait "$lp" 2>/dev/null || true
    assert_eq "$(cat "$TMP/t11-ho-launch.rc")" "0" "T11 hand-over: launch failed: $(cat "$TMP/t11-ho-launch.err")"
    wait_game_absent "$C4" 120
    assert_not_grep "$(cat "$GAME_API4_LOG")" '"state":"running","source":"steam","id":"332360"' "T11 hand-over: late game was shown as running"
    if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -qE "[s]team -gamepadui|[o]c-start-handover-game"'; then
        fail "T11 hand-over: cancel between Shutdown and Startup left a process running"
    fi
done
t11_startup_reset
pass "T11: cancelling between the hand-over Shutdown and the second Startup repeats and closes in <15 s (5 times)"

for iter in 1 2 3 4 5; do
    t11_startup_reset
    run_ok "$C4" oc-profile stop --timeout 10
    run_ok "$C4" oc-profile pick a
    write_game_cmd <<'GCMD'
#!/bin/bash
exec -a oc-start-handover-game sleep 300
GCMD
    : > "$HOME_A/.oc-test-game"
    : > "$HOME_A/fake-steam.log"
    : > "$GAME_API4_LOG"
    printf '0.8\n' > "$HOME_A/.oc-test-startup"
    printf '1.5\n' > "$HOME_A/.oc-test-startup-ready"
    touch "$HOME_A/.oc-test-startup-slowlog"
    ( podman exec -u 0 "$C4" oc-profile launch steam 332361 >"$TMP/t11-ho-launch.out" 2>"$TMP/t11-ho-launch.err"; echo $? >"$TMP/t11-ho-launch.rc" ) &
    lp=$!
    wait_for_file "$HOME_A/.oc-test/startup-second" "T11 hand-over: second Startup was never logged"
    [ -e "$HOME_A/.oc-test/startup-handover" ] || fail "T11 hand-over: hand-over Shutdown missing before second Startup"
    sleep 0.05
    t0=$(date +%s)
    run_ok "$C4" oc-profile close-game --timeout 2
    t1=$(date +%s)
    assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "T11 hand-over: just-after cancel did not report cancel_requested"
    [ $((t1 - t0)) -lt 15 ] || fail "T11 hand-over: cancel just after Startup took ${t0}-${t1}s (expected <15s)"
    wait "$lp" 2>/dev/null || true
    assert_eq "$(cat "$TMP/t11-ho-launch.rc")" "0" "T11 hand-over: launch failed: $(cat "$TMP/t11-ho-launch.err")"
    wait_game_absent "$C4" 120
    assert_not_grep "$(cat "$GAME_API4_LOG")" '"state":"running","source":"steam","id":"332361"' "T11 hand-over: late game was shown as running"
    if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -qE "[s]team -gamepadui|[o]c-start-handover-game"'; then
        fail "T11 hand-over: cancel just after Startup left a process running"
    fi
done
t11_startup_reset
pass "T11: cancelling just after the second Startup repeats and closes in <15 s (5 times)"
# T11-verify-handover-end

# T11-start-end

fi

# L126 focused checks (also run in the full T11 subset).
if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "update_death" ]; then

# The real grace is measured from the last client process with the launch
# helper still present: 15 s while an update was seen, 5 s for an ordinary
# opening, and a client dying during an update is still reported.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '8\n' > "$HOME_A/.oc-test-update"
run_ok "$C4" oc-profile launch steam 332370
wait_game_stage "$C4" updating_client 300
t0=$(date +%s%3N)
podman exec -u 0 "$C4" pkill -KILL -f 'steam -gamepadui'
wait_game_absent "$C4" 300
t1=$(date +%s%3N)
elapsed=$((t1 - t0))
printf '[test] T11: update death opening grace elapsed %sms\n' "$elapsed"
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"332370","reason":"failed","message":"the source ended before the game started"\}' "T11: update death did not fail the opening after the update grace"
[ "$elapsed" -ge 14500 ] || fail "T11: update death grace was ${elapsed}ms, expected 15 s (not about 10 s)"
[ "$elapsed" -le 18500 ] || fail "T11: update death opening took ${elapsed}ms, expected the 15 s bound (not 20 s)"
rm -f "$HOME_A/.oc-test-update"
t11_startup_reset
pass "T11: update death opening grace is 15 s with the launch helper present"

fi

if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "ordinary_death" ]; then

# An ordinary opening (no update) keeps its 5 s grace from the last client
# process, also with the launch helper still present.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '30\n' > "$HOME_A/.oc-test-boot-delay"
run_ok "$C4" oc-profile launch steam 332372
t0=$(date +%s%3N)
podman exec -u 0 "$C4" pkill -KILL -f 'steam -gamepadui'
wait_game_absent "$C4" 300
t1=$(date +%s%3N)
elapsed=$((t1 - t0))
rm -f "$HOME_A/.oc-test-boot-delay"
printf '[test] T11: ordinary opening grace elapsed %sms\n' "$elapsed"
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"332372","reason":"failed","message":"the source ended before the game started"\}' "T11: ordinary source death did not fail the opening"
[ "$elapsed" -ge 4500 ] || fail "T11: ordinary opening grace was ${elapsed}ms, expected 5 s"
[ "$elapsed" -le 8500 ] || fail "T11: ordinary opening grace took ${elapsed}ms, expected the 5 s bound"
t11_startup_reset
pass "T11: ordinary opening grace is 5 s with the launch helper present"

fi

if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "update_restart_death" ]; then

# After an update restart, the new client dying before the game still gets
# the 15 s update grace (not the ordinary 5 s plus the helper's 5 s).
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '4\n' > "$HOME_A/.oc-test-update"
echo ShowEula > "$HOME_A/.oc-test-wait-step"
rm -f "$HOME_A/.oc-test/wait-answered"
run_ok "$C4" oc-profile launch steam 332373
wait_log_grep "$HOME_A/.local/share/Steam/logs/console_log.txt" 'LaunchApp waiting for user response to ShowEula' "T11: update restart did not wait in the opening"
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "2" "T11: update restart did not start the new client"
game_state_of "$C4"
assert_eq "$GAME_STATE" "opening" "T11: update restart wait was not in opening"
t0=$(date +%s%3N)
podman exec -u 0 "$C4" pkill -KILL -f 'steam -gamepadui'
podman exec -u 0 "$C4" pkill -KILL -f '[l]aunch.sh --watch' || true
wait_game_absent "$C4" 300
t1=$(date +%s%3N)
elapsed=$((t1 - t0))
printf '[test] T11: post-update-restart death grace elapsed %sms\n' "$elapsed"
assert_grep "$(cat "$GAME_API4_LOG")" '\{"state":"ended","source":"steam","id":"332373","reason":"failed","message":"the source ended before the game started"\}' "T11: post-update-restart death did not fail the opening"
[ "$elapsed" -ge 14500 ] || fail "T11: post-update-restart grace was ${elapsed}ms, expected 15 s"
[ "$elapsed" -le 18500 ] || fail "T11: post-update-restart grace took ${elapsed}ms, expected the 15 s bound"
rm -f "$HOME_A/.oc-test-update"
t11_startup_reset
pass "T11: a client dying after an update restart keeps the 15 s update grace"

fi

if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "close_restart" ]; then

# A client that already ran a game and restarts during the close becomes not
# listening again; the watcher retries every second while it starts and asks
# the new client to shut down once it listens.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 332371
wait_game_state "$C4" steam 332371 running 200
printf '8.0\n' > "$HOME_A/.oc-test-restart-ready-delay"
touch "$HOME_A/.oc-test-restart-on-shutdown"
podman exec -u 0 "$C4" sh -c 'echo 13000 > /run/oc-ctl/test-client-close-timeout-ms'
run_ok "$C4" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "L126 restart: close outcome"
wait_game_absent "$C4" 150
[ -f "$HOME_A/.oc-test/restart-ready" ] || fail "L126 restart: restarted client never became ready"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'restart-on-shutdown' "L126 restart: first shutdown did not trigger the restart"
assert_grep "$(cat "$HOME_A/fake-steam.log")" 'restart-shutdown-accepted' "L126 restart: no shutdown request reached the restarted client after it listened"
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "2" "L126 restart: restarted client count"
podman exec -u 0 "$C4" sh -c 'grep -q "client closed gracefully" /run/oc-ctl/game-watch.log' \
    || fail "L126 restart: restarted client was not closed gracefully"
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "L126 restart: a client process was left running"
fi
t11_startup_reset
pass "L126: a client that already ran a game and restarts during close is asked to shut down again once it listens"

fi

if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "normal_close" ]; then

# A normal close asks once and confirms in 1 s, also when the source's
# shutdown helper outlives the client's main process.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
run_ok "$C4" oc-profile launch steam 332374
wait_game_state "$C4" steam 332374 running 200
t0=$(date +%s%3N)
run_ok "$C4" oc-profile close-game --timeout 2
t1=$(date +%s%3N)
elapsed=$((t1 - t0))
assert_grep "$LAST_OUT" '^outcome=closed$' "L126 normal close: outcome"
assert_eq "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "L126 normal close: shutdown requests"
printf '[test] T11: normal close elapsed %sms\n' "$elapsed"
[ "$elapsed" -le 4500 ] || fail "L126 normal close took ${elapsed}ms, expected <= 4500ms"
wait_game_absent "$C4" 120
t11_startup_reset
pass "L126: a normal close asks once and ends in <= 4500 ms with the shutdown helper outliving the client"

fi

if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "cancel_startup" ]; then

# Cancelling during start-up closes in its earlier ~6 s window, also when the
# shutdown helper outlives the client's main process.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
echo started > "$HOME/.oc-test/start-cancel-game"
exec -a oc-start-cancel-game sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
printf '0.8\n' > "$HOME_A/.oc-test-startup"
printf '4.5\n' > "$HOME_A/.oc-test-startup-ready"
: > "$HOME_A/.oc-test-startup-game-early"
( podman exec -u 0 "$C4" oc-profile launch steam 332375 >"$TMP/l126-cancel-launch.out" 2>"$TMP/l126-cancel-launch.err"; echo $? >"$TMP/l126-cancel-launch.rc" ) &
lp=$!
wait_for_file "$HOME_A/.oc-test/startup-second" "L126 cancel: new pid did not start before cancel"
sleep 0.05
t0=$(date +%s%3N)
run_ok "$C4" oc-profile close-game --timeout 2
t1=$(date +%s%3N)
elapsed=$((t1 - t0))
assert_grep "$LAST_OUT" '^outcome=cancel_requested$' "L126 cancel: cancel_requested outcome"
printf '[test] T11: cancel during start-up elapsed %sms\n' "$elapsed"
[ "$elapsed" -le 8500 ] || fail "L126 cancel during start-up took ${elapsed}ms, expected about 6 s (<= 8500ms)"
wait "$lp" 2>/dev/null || true
assert_eq "$(cat "$TMP/l126-cancel-launch.rc")" "0" "L126 cancel: launch failed: $(cat "$TMP/l126-cancel-launch.err")"
wait_game_absent "$C4" 120
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -qE "[s]team -gamepadui|[o]c-start-cancel-game"'; then
    fail "L126 cancel: cancel during start-up left a client or late game process running"
fi
t11_startup_reset
pass "L126: cancelling during start-up closes in about 6 s (${elapsed}ms)"

fi

if [ -z "${OC_TEST_ONLY_L126_CASE:-}" ] || [ "${OC_TEST_ONLY_L126_CASE:-}" = "lingering_child" ]; then

# A lingering child of the old client carrying the main token is not a
# restarted client: normal close still confirms in 1 s.
t11_startup_reset
run_ok "$C4" oc-profile stop --timeout 10
run_ok "$C4" oc-profile pick a
write_game_cmd <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
: > "$HOME_A/.oc-test-game"
: > "$HOME_A/fake-steam.log"
: > "$GAME_API4_LOG"
touch "$HOME_A/.oc-test-lingering-child"
run_ok "$C4" oc-profile launch steam 332376
wait_game_state "$C4" steam 332376 running 200
wait_for_file "$HOME_A/.oc-test/lingering-child.pid" "L126 lingering child: child did not start"
t0=$(date +%s%3N)
run_ok "$C4" oc-profile close-game --timeout 2
t1=$(date +%s%3N)
elapsed=$((t1 - t0))
assert_grep "$LAST_OUT" '^outcome=closed$' "L126 lingering child: outcome"
assert_eq "$(grep -c '^invoke -shutdown' "$HOME_A/fake-steam.log" || true)" "1" "L126 lingering child: shutdown requests"
printf '[test] T11: close with lingering child elapsed %sms\n' "$elapsed"
[ "$elapsed" -le 4500 ] || fail "L126 lingering child close took ${elapsed}ms, expected <= 4500ms"
wait_game_absent "$C4" 120
if podman exec -u 0 "$C4" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "L126 lingering child: a client process was left running"
fi
t11_startup_reset
pass "L126: a lingering child carrying the main token is not a restarted client"

fi

# T11-10: idle watcher CPU stays low (no busy polling from the log reader).
run_ok "$C4" oc-profile pick a
sleep 0.3
wp=$(podman exec -u 0 "$C4" sh -c 'pgrep -x oc-game-watch | head -n1')
[ -n "$wp" ] || fail "T11: watcher missing for idle CPU check"
hz=$(getconf CLK_TCK)
t0=$(podman exec -u 0 "$C4" sh -c "awk '{print \$14+\$15}' /proc/$wp/stat")
sleep 6
t1=$(podman exec -u 0 "$C4" sh -c "awk '{print \$14+\$15}' /proc/$wp/stat" 2>/dev/null || echo "$t0")
pct=$(python3 -c "print(f'{($t1-$t0)/$hz/6*100:.2f}')")
printf '[test] T11 idle watcher CPU: %s%% of a core\n' "$pct"
python3 -c "import sys; sys.exit(0 if $pct <= 2.0 else 1)" \
    || fail "T11: idle watcher CPU too high: ${pct}%"
run_ok "$C4" oc-profile stop --timeout 5
pass "T11: idle watcher CPU stays low (${pct}% of a core)"

kill "$GAME_API4_PID" 2>/dev/null || true
wait "$GAME_API4_PID" 2>/dev/null || true

if [ "${OC_TEST_ONLY_T11:-}" = 1 ] || [ "${OC_TEST_ONLY_L126:-}" = 1 ]; then
    printf '[test] all checks passed (T11 only)\n'
    exit 0
fi

if [ -z "${OC_TEST_ONLY_T6B2:-}" ]; then
# Requested INT stop exits 0 (TERM is covered by the P3 stop above).
podman kill --signal INT "$C1" >/dev/null
wait_real_stopped "$C1" || fail "console did not stop on INT"
int_rc=$(podman inspect -f '{{.State.ExitCode}}' "$C1")
assert_eq "$int_rc" "0" "requested INT stop must exit 0"
pass "requested INT stop exits 0"
fi

# --- T6d: launcher Tauri program in the real product session -------------
# Real product session (labwc, Xwayland, Sunshine, WebKitGTK launcher, held
# virtual keyboard, profile helper) with a fake slot API on /run/oc-api, a
# fake regular pad event file and synthetic game windows in the profile
# namespace. No GPU, Steam or Moonlight. Screenshots are left in
# /tmp/oc-slot-shots/.
E2E_API_DIR="$TMP/e2e-api"
E2E_CTL="$TMP/e2e-ctl.sock"
E2E_PROFILES="$TMP/e2e-profiles"
E2E_LIB="$TMP/e2e-library"
E2E_STATE="$TMP/e2e-state"
E2E_LOCAL_GAMES="$TMP/e2e-local-games"
E2E_LOCAL_META="$TMP/e2e-local-meta"
E2E_LOCAL_COMPAT="$TMP/e2e-local-compat"
SHOTS="/tmp/oc-slot-shots"
mkdir -p "$E2E_API_DIR" "$E2E_LIB/steamapps/common" "$E2E_STATE" "$SHOTS" \
    "$E2E_LOCAL_GAMES/demo" "$E2E_LOCAL_META" "$E2E_LOCAL_COMPAT/GE-Proton11-14" \
    "$E2E_LIB/steamapps/common/SteamLinuxRuntime_4"
chmod 0755 "$E2E_API_DIR"
printf 'fake local game\n' > "$E2E_LOCAL_GAMES/demo/Fake Game.exe"
printf '%s\0' runner proton proton GE-Proton11-14 exe "Fake Game.exe" > "$E2E_LOCAL_META/demo"
cat > "$E2E_LOCAL_COMPAT/GE-Proton11-14/toolmanifest.vdf" <<'EOF'
"manifest"
{
  "version" "2"
  "commandline" "/proton %verb%"
  "require_tool_appid" "4183110"
}
EOF
cat > "$E2E_LOCAL_COMPAT/GE-Proton11-14/proton" <<'EOF'
#!/bin/bash
set -u
[ "${1:-}" = "run" ] || exit 2
shift
exe=${1:-}
[ -n "$exe" ] || exit 2
scr="$HOME/.oc-test/local-game-script"
[ -x "$scr" ] || exit 3
game_dir=${exe%/*}
game=${game_dir##*/}
( exec -a "Z:\\games\\$game\\${exe##*/}" bash "$scr" "$@" ) &
exit 0
EOF
chmod 0755 "$E2E_LOCAL_COMPAT/GE-Proton11-14/proton"
cat > "$E2E_LIB/steamapps/appmanifest_4183110.acf" <<'EOF'
"AppState"
{
	"appid"		"4183110"
	"name"		"Steam Linux Runtime 4.0"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"SteamLinuxRuntime_4"
}
EOF
printf 'slr tool manifest\n' > "$E2E_LIB/steamapps/common/SteamLinuxRuntime_4/toolmanifest.vdf"
cat > "$E2E_LIB/steamapps/common/SteamLinuxRuntime_4/_v2-entry-point" <<'EOF'
#!/bin/bash
set -u
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
[ $# -gt 0 ] && shift
exec "$@"
EOF
chmod 0755 "$E2E_LIB/steamapps/common/SteamLinuxRuntime_4/_v2-entry-point"
for p in a b; do
    mkdir -p "$E2E_PROFILES/$p/home" "$E2E_PROFILES/$p/lib-upper" "$E2E_PROFILES/$p/lib-work"
    printf 'profile %s\n' "$p" > "$E2E_PROFILES/$p/home/IDENTITY"
    : > "$E2E_PROFILES/$p/.steamapps-v2"
done
# A labwc config in the session's or a profile's HOME must not add to or
# replace the image's root-owned -C config (labwc merges XDG only with -m).
mkdir -p "$E2E_STATE/session/.config/labwc" "$E2E_PROFILES/a/home/.config/labwc"
printf '<not-valid-session-config' > "$E2E_STATE/session/.config/labwc/rc.xml"
printf '<not-valid-profile-config' > "$E2E_PROFILES/a/home/.config/labwc/rc.xml"

api_ctl() { # ctl-socket json
    python3 - "$1" "$2" <<'PYX'
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
s.sendall((sys.argv[2] + "\n").encode())
data = b""
s.settimeout(10)
while not data.endswith(b"\n"):
    c = s.recv(65536)
    if not c:
        break
    data += c
print(data.decode().strip())
PYX
}
api_set() { # key json-value
    local out
    out=$(api_ctl "$E2E_CTL" "{\"cmd\":\"set\",\"key\":\"$1\",\"value\":$2}")
    assert_grep "$out" '"ok": true' "fake API set $1 failed: $out"
}
wait_api_game_running() { # control-socket [ticks]
    local ctl=$1 ticks=${2:-100} i out
    for i in $(seq 1 "$ticks"); do
        out=$(api_ctl "$ctl" '{"cmd":"snapshot"}')
        if printf '%s' "$out" | python3 -c 'import json,sys; d=json.load(sys.stdin); g=(d.get("snapshot",{}).get("session",{}) or {}).get("game") or {}; sys.exit(0 if g.get("state")=="running" else 1)' 2>/dev/null; then
            return 0
        fi
        sleep 0.05
    done
    fail "fake API game did not become running: $out"
}
pad_reset() { # container path
    podman exec -u0 "$1" sh -c "mkdir -p /dev/input; rm -f '$2'; : > '$2'; chmod 0666 '$2'"
}
pad_send() { # container path type code value
    podman exec -u0 "$1" python3 -c 'import struct,sys,time
p,t,c,v=sys.argv[1],int(sys.argv[2]),int(sys.argv[3]),int(sys.argv[4])
n=time.time(); s=int(n); u=int((n-s)*1e6)
open(p,"ab",buffering=0).write(struct.pack("<qqHHi",s,u,t,c,v))' "$2" "$3" "$4" "$5"
}
pad_key() { # container path code
    pad_send "$1" "$2" 1 "$3" 1
    sleep 0.06
    pad_send "$1" "$2" 1 "$3" 0
}
pad_hat() { # container path code value
    pad_send "$1" "$2" 3 "$3" "$4"
    sleep 0.06
    pad_send "$1" "$2" 3 "$3" 0
}
pad_chord() { # container path: SELECT(314)+START(315)
    pad_send "$1" "$2" 1 314 1
    sleep 0.05
    pad_send "$1" "$2" 1 315 1
    sleep 0.08
    pad_send "$1" "$2" 1 315 0
    pad_send "$1" "$2" 1 314 0
}
session_run() { # container args...
    local c=$1; shift
    podman exec -u 0 "$c" nsenter --mount=/run/oc-ctl/session.mnt \
        --pid=/run/oc-ctl/session.pidns -- \
        setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
        --bounding-set=-all --no-new-privs -- \
        env XDG_RUNTIME_DIR=/run/oc-session/run WAYLAND_DISPLAY=wayland-0 \
        HOME=/var/lib/oc-slot "$@"
}
launcher_pid() {
    session_run "$1" sh -c 'pgrep -f "^/usr/local/bin/open-console-launcher$" | head -n1' | tr -d '\r\n'
}
launcher_log() { printf '%s' "$E2E_STATE/session/logs/launcher.log"; }
wait_log_count() { # file regex min ticks
    local f=$1 pat=$2 min=$3 ticks=${4:-150} i n
    for i in $(seq 1 "$ticks"); do
        if [ -f "$f" ]; then
            n=$(grep -cE -- "$pat" "$f" 2>/dev/null || true)
            [ "$n" -ge "$min" ] && return 0
        fi
        sleep 0.1
    done
    [ -f "$f" ] && tail -80 "$f" >&2 || true
    fail "launcher log did not reach $min matches of /$pat/"
}
last_state() { grep -E 'state: screen=' "$(launcher_log)" 2>/dev/null | tail -n 1 || true; }
wait_state() { # regex ticks
    local pat=$1 ticks=${2:-150} i
    for i in $(seq 1 "$ticks"); do
        if grep -qE -- "$pat" <<<"$(last_state)"; then return 0; fi
        sleep 0.1
    done
    fail "launcher state did not match /$pat/ (last: $(last_state)); log tail: $(tail -20 "$(launcher_log)" | tr '\n' ' | ')"
}
last_focus() { grep -E 'window: focused=' "$(launcher_log)" 2>/dev/null | tail -n 1 || true; }
wait_focus() { # true|false ticks
    local want=$1 ticks=${2:-80} i
    for i in $(seq 1 "$ticks"); do
        if grep -qE "focused=$want label=main" <<<"$(last_focus)"; then return 0; fi
        sleep 0.1
    done
    fail "launcher focus never became $want (last: $(last_focus))"
}
last_visibility() { grep -E 'window: (show fullscreen|hide)' "$(launcher_log)" 2>/dev/null | tail -n 1 || true; }
wait_seen() { # show|hide ticks
    local want=$1 ticks=${2:-80} i pat
    if [ "$want" = show ]; then pat='window: show fullscreen'; else pat='window: hide'; fi
    for i in $(seq 1 "$ticks"); do
        if grep -qF -- "$pat" <<<"$(last_visibility)"; then return 0; fi
        sleep 0.1
    done
    fail "launcher visibility never became $want (last: $(last_visibility))"
}
wait_launcher_new() { # old-pid old-ready-count ticks
    local old=$1 old_count=$2 ticks=${3:-150} i p
    for i in $(seq 1 "$ticks"); do
        p=$(launcher_pid "$E2E_C")
        if [ -n "$p" ] && [ "$p" != "$old" ]; then
            if [ "$(grep -c 'page: ready' "$(launcher_log)" 2>/dev/null || true)" -ge $((old_count + 1)) ]; then
                return 0
            fi
        fi
        sleep 0.1
    done
    tail -40 "$(launcher_log)" >&2 || true
    fail "launcher did not restart cleanly (old pid $old)"
}
set_mode() { session_run "$E2E_C" wlr-randr --output HEADLESS-1 --custom-mode "$1" >/dev/null; }
shot_one() { # name width height
    local name=$1 w=$2 h=$3
    local out="$SHOTS/$name.png"
    session_run "$E2E_C" grim - > "$out" || fail "grim failed for $name"
    python3 - "$out" "$w" "$h" <<'PYX' || fail "screenshot $name has wrong dimensions"
import struct, sys
data = open(sys.argv[1], "rb").read(32)
assert data[:8] == b"\x89PNG\r\n\x1a\n"
w, h = struct.unpack(">II", data[16:24])
assert (w, h) == (int(sys.argv[2]), int(sys.argv[3])), (w, h)
PYX
}
shot_pair() { # base-name
    local name=$1
    shot_one "$name-1920x1080" 1920 1080
    set_mode 1280x720
    sleep 0.8
    shot_one "$name-1280x720" 1280 720
    set_mode 1920x1080
    sleep 0.8
}
pixel_center() { # png-file -> "r g b"
    python3 - "$1" <<'PYX'
import sys, struct, zlib
fn = sys.argv[1]
data = open(fn, "rb").read()
assert data[:8] == b"\x89PNG\r\n\x1a\n"
pos = 8
idat = b""
w = h = ct = None
while pos < len(data):
    ln = struct.unpack(">I", data[pos:pos + 4])[0]
    tag = data[pos + 4:pos + 8]
    chunk = data[pos + 8:pos + 8 + ln]
    pos += 12 + ln
    if tag == b"IHDR":
        w, h, bd, ct, _, _, _ = struct.unpack(">IIBBBBB", chunk)
    elif tag == b"IDAT":
        idat += chunk
    elif tag == b"IEND":
        break
bpp = {2: 3, 6: 4}[ct]
raw = zlib.decompress(idat)
stride = w * bpp
prev = bytearray(stride)
i = 0
target = h // 2
row_data = None
for row in range(target + 1):
    f = raw[i]
    i += 1
    cur = bytearray(raw[i:i + stride])
    i += stride
    for j in range(stride):
        a = cur[j - bpp] if j >= bpp else 0
        b = prev[j]
        c = prev[j - bpp] if j >= bpp else 0
        if f == 1:
            cur[j] = (cur[j] + a) & 255
        elif f == 2:
            cur[j] = (cur[j] + b) & 255
        elif f == 3:
            cur[j] = (cur[j] + ((a + b) // 2)) & 255
        elif f == 4:
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            pr = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
            cur[j] = (cur[j] + pr) & 255
    prev = cur
    if row == target:
        row_data = cur
x = w // 2
o = x * bpp
print(row_data[o], row_data[o + 1], row_data[o + 2])
PYX
}
shot_center_rgb() { # name
    local name=$1 out
    out="$SHOTS/$name.png"
    session_run "$E2E_C" grim - > "$out" || fail "grim failed for $name"
    pixel_center "$out"
}
spawn_testwin() { # container profile title app-id role [--iconify-on-focus-loss] [--color 0xrrggbb]
    local c=$1 prof=$2 title=$3 appid=$4 role=$5 i extra="" opt val
    shift 5
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --iconify-on-focus-loss)
                extra="$extra --iconify-on-focus-loss"; shift ;;
            --focus-on-signal)
                extra="$extra --focus-on-signal"; shift ;;
            --color)
                [ "$#" -ge 2 ] || fail "spawn_testwin: --color needs a value"
                val=$2
                case "$val" in 0x[0-9a-fA-F]*) ;; *) fail "spawn_testwin: bad color $val" ;; esac
                extra="$extra --color $val"; shift 2 ;;
            *) fail "spawn_testwin: unsupported option $1" ;;
        esac
    done
    podman exec -d -u 0 "$c" sh -c "exec nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs -- env -i HOME=/home/player USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin LANG=en_US.UTF-8 DISPLAY=:0 WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/tmp/xdg-player OC_PROFILE=$prof /usr/local/bin/oc-testwin --title '$title' --app-id '$appid' --log /home/player/$role.log$extra" >/dev/null
    for i in $(seq 1 80); do
        [ -f "$E2E_PROFILES/$prof/home/$role.log" ] \
            && grep -q 'event=shown' "$E2E_PROFILES/$prof/home/$role.log" 2>/dev/null && return 0
        sleep 0.1
    done
    fail "synthetic game window $title did not appear"
}
kill_testwin() { # container signal
    podman exec -u0 "$1" sh -c "pkill -$2 -f '^/usr/local/bin/oc-testwin ' || true" >/dev/null 2>&1 || true
}

pass "T6d: launcher E2E fixture ready (fakes only, no GPU/Steam/Moonlight)"

python3 "$DIR/test/fake-slot-api.py" --api-dir "$E2E_API_DIR" --control "$E2E_CTL" \
    >"$TMP/e2e-api.log" 2>&1 &
E2E_API_PID=$!
EXTRA_PIDS+=("$E2E_API_PID")
for _ in $(seq 1 80); do [ -S "$E2E_API_DIR/ocd.sock" ] && [ -S "$E2E_CTL" ] && break; sleep 0.05; done
[ -S "$E2E_API_DIR/ocd.sock" ] || fail "fake slot API did not create its socket"
podman build -q --build-arg "PRODUCT_IMAGE=$PRODUCT_IMAGE" -t "$E2E_IMAGE" -f "$DIR/test/E2E.Containerfile" "$DIR" >/dev/null

E2E_C="${PREFIX}-e2e"
CONTAINERS+=("$E2E_C")
E2E_LOG="$E2E_STATE/session/logs/launcher.log"
T_START=$(date +%s%3N)
podman run -d --name "$E2E_C" \
    --userns=keep-id --user 0 --security-opt no-new-privileges \
    --cap-add SYS_ADMIN --init --network=none \
    -e OC_CONSOLE=7 -e OC_PORT=29589 -e OC_NAME="Sala de prueba" \
    -e OC_SLOT_TAG=oc-console-7 -e OC_SLOT_GID=2017 -e OC_CONTRACT=5 -e WLR_RENDERER=pixman \
    -e TZ=Etc/GMT+5 \
    -v "$E2E_STATE:/var/lib/oc-slot" \
    -v "$E2E_PROFILES:/run/oc-profiles" \
    -v "$E2E_LIB/steamapps:/run/oc-library:ro" \
    -v "$HOSTDEV:/run/oc-host-dev:ro" \
    -v "$E2E_API_DIR:/run/oc-api:ro" \
    -v "$E2E_LOCAL_GAMES:/run/oc-games:ro" \
    -v "$E2E_LOCAL_META:/run/oc-games-meta:ro" \
    -v "$E2E_LOCAL_COMPAT:/run/oc-compat-tools:ro" \
    "$E2E_IMAGE" >/dev/null
for _ in $(seq 1 600); do
    if [ -f "$E2E_LOG" ] && grep -q 'window: show fullscreen' "$E2E_LOG" 2>/dev/null \
        && grep -q 'page: ready' "$E2E_LOG" 2>/dev/null; then break; fi
    sleep 0.02
done
T_FIRST=$(date +%s%3N)
FIRST_FRAME_MS=$((T_FIRST - T_START))
wait_session "$E2E_C"
sleep 0.5
wait_log_count "$E2E_LOG" 'window: app_id=open-console-launcher' 1 60
wait_log_count "$E2E_LOG" 'window: focused=true label=main' 1 60
wait_state 'screen=profiles connection=ok profile=- game=-' 60
# Root-owned read-only labwc config loaded with -C; session/profile HOME
# configs were planted but cannot replace or extend it.
cfg_meta=$(podman exec -u 0 "$E2E_C" stat -c '%u:%g %a' /usr/local/lib/oc-session/labwc /usr/local/lib/oc-session/labwc/rc.xml | tr '\n' ' ')
assert_grep "$cfg_meta" '0:0 555 .*0:0 444' "labwc config is not root-owned read-only: $cfg_meta"
write_rc=0
podman exec -u 1000 "$E2E_C" sh -c ': > /usr/local/lib/oc-session/labwc/x' >/dev/null 2>&1 || write_rc=$?
[ "$write_rc" != 0 ] || fail "uid 1000 could write the labwc config directory"
labwc_cmd=$(podman exec -u 0 "$E2E_C" sh -c 'p=$(pgrep -x labwc | head -n1); tr "\0" " " < /proc/$p/cmdline' 2>/dev/null || true)
assert_grep "$labwc_cmd" 'labwc -C /usr/local/lib/oc-session/labwc' "labwc did not load the root-owned config with -C: $labwc_cmd"
assert_not_grep "$(cat "$E2E_LOG")" 'input:' "launcher received input before any pad event"
assert_eq "$(session_run "$E2E_C" sh -c "wlr-randr --output HEADLESS-1 | grep -o '1920x1080' | head -n1" | tr -d '\r\n')" "1920x1080" "session output is not 1920x1080"
assert_grep "$(cat "$E2E_LOG")" 'TZ=Some\("Etc/GMT\+5"\)' "launcher did not receive the container TZ"
assert_eq "$(session_run "$E2E_C" sh -c 'date +%z' | tr -d '\r\n')" "-0500" "slot did not use the passed local timezone"
pass "T6d launcher appeared by itself with keyboard focus and no input (container start -> first frame ${FIRST_FRAME_MS} ms, page ready); slot TZ passed through (Etc/GMT+5 -> -0500)"

# Pad device exists (no events yet), profiles list comes from the fake API.
pad_reset "$E2E_C" /dev/input/event90
wait_state 'screen=profiles connection=ok profile=- game=- pad=true' 60
shot_pair profiles
pass "T6d profiles screen rendered at 1920x1080 and 1280x720 from the API profile list"

# Pick profile a with a slow pick: the page must not offer cancel while a
# profile opens; back/accept do nothing until the profile finishes.
api_set pick_delay 3
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_profile connection=ok' 60
pad_key "$E2E_C" /dev/input/event90 305
sleep 0.4
wait_state 'screen=opening_profile connection=ok' 5
assert_not_grep "$(cat "$E2E_LOG")" 'page: action CancelOpening' "page offered cancel while profile opens"
wait_state 'screen=games connection=ok profile=a game=-' 120
api_set pick_delay 0

# Real profile namespace for the synthetic game window and isolation checks.
run_ok "$E2E_C" oc-profile pick a
parse_status "$E2E_C"
assert_eq "$S_PROFILE" "a" "real profile a not active"
assert_eq "$S_RUNNING" "true" "real profile a not running"
LPID=$(launcher_pid "$E2E_C")
[ -n "$LPID" ] || fail "launcher pid not found in session namespace"
prof_check=$(podman exec -u0 "$E2E_C" sh -c '
    nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- \
        setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
        --bounding-set=-all --no-new-privs -- sh -c "
            echo api=\$(ls -A /run/oc-api 2>/dev/null | tr \"\n\" \" \")
            if test -e /proc/$1; then echo visible=yes; else echo visible=no; fi
            found=no
            for p in /proc/[0-9]*; do
                cmd=\$(tr \"\\0\" \" \" < \"\$p/cmdline\" 2>/dev/null || true)
                case \"\$cmd\" in /usr/local/bin/open-console-launcher*) found=yes ;; esac
            done
            echo cmdline=\$found
            if test -e /var/lib/oc-slot/session/logs/launcher.log; then echo home=yes; else echo home=no; fi
        " sh "$1"' sh "$LPID")
assert_grep "$prof_check" '^api=$' "profile sees /run/oc-api"
assert_grep "$prof_check" '^visible=no$' "launcher pid visible in profile PID namespace"
assert_grep "$prof_check" '^cmdline=no$' "launcher process visible to profile"
assert_grep "$prof_check" '^home=no$' "launcher/session HOME visible to profile"
pass "T6d launcher isolation: session uid 1000 sees /run/oc-api; profile PID/mount namespaces hide launcher pid, /run/oc-api and session HOME (profiles share X11/Wayland/network by accepted design)"

# Games list, details and image protocol (200s and a 404 for a missing image).
wait_log_count "$E2E_LOG" 'image: ok url=oc-image://.*cover' 1 80
wait_log_count "$E2E_LOG" 'image: 404 url=oc-image://.*/cover reason=not_found' 1 40
REQS=$(api_ctl "$E2E_CTL" '{"cmd":"requests"}')
assert_grep "$REQS" '"path": "/games"' "launcher did not fetch /games"
wait_state 'screen=games connection=ok profile=a game=- pad=true' 20
shot_pair games
pass "T6d games screen and image scheme (oc-image 200 + missing image 404, never a path) at both sizes"

# Launch and cancel while the game is opening. The opening screen ignores
# A/B for the first 2.5 s after it appears (W3), so wait out the guard before
# pressing back; otherwise this races the guard boundary under fast rendering.
api_set running_delay 20
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 60
shot_pair opening
sleep 3
pad_key "$E2E_C" /dev/input/event90 305
wait_log_count "$E2E_LOG" 'page: action CancelOpening' 1 40
wait_state 'screen=games connection=ok profile=a game=-' 120
REQS=$(api_ctl "$E2E_CTL" '{"cmd":"requests"}')
assert_grep "$REQS" '"path": "/session/close-game"' "cancel_opening did not ask to close the opening game"
api_set running_delay 1
api_set close_delay 1
pass "T6d opening screen at both sizes; cancelling an opening game uses cancel_opening/close-game and returns to games"

# Launch a game; its window comes to the front; the launcher ignores input
# while the game is in front; SELECT+START raises the menu.
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 100
wait_api_game_running "$E2E_CTL"
sleep 0.3
# F3/F4: running without a window is Playing with the waiting view; A/B
# never close/cancel it and the visible menu option opens the menu.
wait_state 'screen=playing connection=ok profile=a game=running' 40
wait_focus true 40
shot_pair waiting
api_ctl "$E2E_CTL" '{"cmd":"requests","clear":true}' >/dev/null
pad_key "$E2E_C" /dev/input/event90 304
sleep 0.2
pad_key "$E2E_C" /dev/input/event90 305
sleep 0.3
wait_state 'screen=playing connection=ok profile=a game=running' 20
assert_eq "$(last_focus | grep -c 'focused=true label=main' || true)" "1" "waiting view left the launcher"
REQS=$(api_ctl "$E2E_CTL" '{"cmd":"requests"}')
assert_not_grep "$REQS" '"path": "/session/close-game"' "A/B closed a running game from the waiting view"
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=menu connection=ok profile=a game=running' 40
pad_key "$E2E_C" /dev/input/event90 305
wait_state 'screen=playing connection=ok profile=a game=running' 40
sleep 0.2
spawn_testwin "$E2E_C" a "Sendero de Faroles" steam_app_100 game-main
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus false 50
assert_grep "$(cat "$E2E_PROFILES/a/home/game-main.log")" 'event=shown title=Sendero de Faroles app_id=steam_app_100' "game window did not show"
IN_BEFORE=$(grep -c 'input:' "$E2E_LOG" || true)
ACT_BEFORE=$(grep -c 'page: action' "$E2E_LOG" || true)
STATE_BEFORE=$(last_state)
pad_key "$E2E_C" /dev/input/event90 304
pad_hat "$E2E_C" /dev/input/event90 16 1
sleep 0.5
assert_eq "$(grep -c 'input:' "$E2E_LOG" || true)" "$IN_BEFORE" "pad input reached the launcher while a game was in front"
assert_eq "$(grep -c 'page: action' "$E2E_LOG" || true)" "$ACT_BEFORE" "launcher took an action while a game was in front"
assert_eq "$(last_state)" "$STATE_BEFORE" "launcher state changed from pad input over a game"
assert_grep "$(last_focus)" 'focused=false label=main' "game did not keep focus"
measure=$(session_run "$E2E_C" python3 -c 'import os,time
def procs():
    out=[]
    for p in os.listdir("/proc"):
        if not p.isdigit(): continue
        try:
            cmd=open(f"/proc/{p}/cmdline","rb").read().decode("utf-8","replace")
            if "open-console-launcher" not in cmd and "WebKit" not in cmd: continue
            st=open(f"/proc/{p}/stat").read().rsplit(")",1)[1].split()
            rss=int(open(f"/proc/{p}/statm").read().split()[1])*os.sysconf("SC_PAGE_SIZE")
            out.append((p,rss,int(st[11])+int(st[12])))
        except OSError: pass
    return out
a=procs(); t0=time.time(); time.sleep(4); b=procs(); t1=time.time()
rss=sum(x[1] for x in b); ticks=sum(x[2] for x in b)-sum(x[2] for x in a)
hz=os.sysconf("SC_CLK_TCK")
print(f"launcher_memory_rss_kb={rss//1024} launcher_cpu_percent={100.0*ticks/(hz*(t1-t0)):.2f}")')
assert_grep "$measure" 'launcher_memory_rss_kb=[0-9]+' "missing launcher memory measurement"
MEM_KB=$(printf '%s\n' "$measure" | sed -n 's/.*launcher_memory_rss_kb=\([0-9]*\).*/\1/p')
CPU_PCT=$(printf '%s\n' "$measure" | sed -n 's/.*launcher_cpu_percent=\([0-9.]*\).*/\1/p')
python3 - "$CPU_PCT" <<'PYX' || fail "launcher CPU while a game is in front is not close to zero ($CPU_PCT%)"
import sys
assert float(sys.argv[1]) < 5.0, sys.argv[1]
PYX
pass "T6d game window came to front; no pad input reached launcher over game; memory ${MEM_KB} kB RSS, CPU ${CPU_PCT}% while game front"

pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=menu connection=ok profile=a game=running' 60
wait_seen show 40
wait_focus false 40
shot_pair menu
# Pad menu input reaches the page (which ignores it) while the logic toggles.
IN_BEFORE=$(grep -c 'input: menu' "$E2E_LOG" || true)
ACT_BEFORE=$(grep -c 'page: action' "$E2E_LOG" || true)
pad_chord "$E2E_C" /dev/input/event90
wait_log_count "$E2E_LOG" 'input: menu' $((IN_BEFORE + 1)) 40
wait_state 'screen=playing connection=ok profile=a game=running' 40
wait_focus false 40
assert_eq "$(grep -c 'page: action' "$E2E_LOG" || true)" "$ACT_BEFORE" "page acted on the pad menu input"
pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=menu connection=ok profile=a game=running' 40
wait_seen show 40
wait_focus false 40
pass "T6d SELECT+START raises the menu over the game and toggles back; pad menu input is ignored by the page and handled by logic; menu screen captured at both sizes"

# F2: close the game from the menu confirmation while ocd has not reported
# closing yet; the closing screen keeps the launcher front at once and never
# jumps back to the game. Then it returns to games over leftover windows.
api_set close_report_delay 1.2
pad_hat "$E2E_C" /dev/input/event90 17 1
pad_key "$E2E_C" /dev/input/event90 304
sleep 0.3
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_log_count "$E2E_LOG" 'page: action CloseGame' 1 40
wait_state 'screen=closing_game connection=ok profile=a game=closing' 40
sleep 0.4
assert_grep "$(last_visibility)" 'window: show fullscreen' "closing screen hid the launcher"
assert_grep "$(last_focus)" 'focused=false label=main' "closing screen took the seat focus from the game window"
REQS=$(api_ctl "$E2E_CTL" '{"cmd":"requests"}')
assert_grep "$REQS" '"path": "/session/close-game"' "close-game was not requested"
wait_state 'screen=games connection=ok profile=a game=-' 120
wait_seen show 40
wait_focus false 40
api_set close_report_delay 0
kill_testwin "$E2E_C" TERM
sleep 0.4
assert_grep "$(cat "$E2E_PROFILES/a/home/game-main.log")" 'event=closing' "test game did not close on menu close"
pass "T6d closing the game from the menu keeps launcher front while closing and returns to games over leftover windows"

# F1: Close game request fails: the Error screen stays in front with the pad
# even though ocd's game is still running.
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 100
wait_api_game_running "$E2E_CTL"
sleep 0.2
spawn_testwin "$E2E_C" a "Sendero de Faroles" steam_app_100 game-failclose
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus false 40
pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=menu connection=ok profile=a game=running' 40
wait_seen show 40
wait_focus false 40
api_set fail_close true
pad_hat "$E2E_C" /dev/input/event90 17 1
pad_key "$E2E_C" /dev/input/event90 304
sleep 0.3
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_log_count "$E2E_LOG" 'page: action CloseGame' 2 40
wait_state 'screen=error connection=ok profile=a game=running' 60
sleep 0.3
assert_grep "$(last_visibility)" 'window: show fullscreen' "Error screen hid the launcher"
assert_grep "$(last_focus)" 'focused=false label=main' "Error screen took the seat focus from the running game window"
api_set fail_close false
kill_testwin "$E2E_C" TERM
api_ctl "$E2E_CTL" '{"cmd":"end_game","reason":"exited"}' >/dev/null
wait_state 'screen=error connection=ok profile=a game=-' 60
pad_key "$E2E_C" /dev/input/event90 305
wait_state 'screen=games connection=ok profile=a game=-' 80
wait_focus true 40
pass "T6d failed close shows Error in front with the pad and dismisses back to games"

# Game ends normally; game crashes; both return focus to the launcher.
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 100
wait_api_game_running "$E2E_CTL"
sleep 0.3
spawn_testwin "$E2E_C" a "Islas de Papel" steam_app_200 game-end
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus false 50
kill_testwin "$E2E_C" TERM
sleep 0.4
assert_grep "$(cat "$E2E_PROFILES/a/home/game-end.log")" 'event=closing' "normal game end did not close window"
api_ctl "$E2E_CTL" '{"cmd":"end_game","reason":"exited"}' >/dev/null
wait_state 'screen=games connection=ok profile=a game=-' 80
wait_focus true 40
pass "T6d normal game end returns launcher to the front and games screen"

pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 100
wait_api_game_running "$E2E_CTL"
sleep 0.3
spawn_testwin "$E2E_C" a "Carrera Nocturna" steam_app_300 game-crash
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus false 50
kill_testwin "$E2E_C" KILL
api_ctl "$E2E_CTL" '{"cmd":"end_game","reason":"exited"}' >/dev/null
wait_state 'screen=games connection=ok profile=a game=-' 80
wait_focus true 40
pass "T6d crashed game returns launcher to the front and games screen"

# Leave profile from games, then kill the launcher at each step: supervisor
# restarts it with the right screen while the session and game continue.
pad_key "$E2E_C" /dev/input/event90 305
wait_state 'screen=profiles connection=ok profile=- game=-' 80
wait_focus true 30
SESS_PID=$(run_ok "$E2E_C" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")

# Kill at profiles.
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
SHOW=$(grep -c 'window: show fullscreen' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
wait_state 'screen=profiles connection=ok profile=- game=- pad=true' 80
wait_focus true 40
wait_log_count "$E2E_LOG" 'window: show fullscreen' $((SHOW + 1)) 40
assert_eq "$(run_ok "$E2E_C" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESS_PID" "session pid changed after launcher kill at profiles"
pass "T6d launcher killed at profiles restarts focused on profiles (session pid stable)"

# Kill while a profile opens (slow pick keeps going after the old client dies).
api_set pick_delay 3
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_profile connection=ok' 60
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
wait_state 'screen=games connection=ok profile=a game=-' 120
api_set pick_delay 0
pass "T6d launcher killed while a profile opens recovers to games when the pick completes"

# Kill at games.
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
SHOW=$(grep -c 'window: show fullscreen' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
wait_state 'screen=games connection=ok profile=a game=- pad=true' 100
wait_focus true 40
wait_log_count "$E2E_LOG" 'window: show fullscreen' $((SHOW + 1)) 40
pass "T6d launcher killed at games restarts focused on games"

# Kill while the game is opening (no game window yet).
api_set running_delay 15
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 60
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
SHOW=$(grep -c 'window: show fullscreen' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
wait_state 'screen=opening_game connection=ok profile=a game=opening' 80
wait_focus true 40
wait_log_count "$E2E_LOG" 'window: show fullscreen' $((SHOW + 1)) 40
pass "T6d launcher killed while a game opens restarts on opening_game"

# Game running with its window in front: kill launcher -> restart hidden,
# game unaffected. Running without a window shows the waiting view in front
# until the new window appears after running.
api_ctl "$E2E_CTL" '{"cmd":"game_state","state":"running"}' >/dev/null
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus true 40
spawn_testwin "$E2E_C" a "Sendero de Faroles" steam_app_100 game-main2
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus false 50
GAME_BEFORE=$(grep -E 'event=(shown|closing)' "$E2E_PROFILES/a/home/game-main2.log")
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
SHOW=$(grep -c 'window: show fullscreen' "$E2E_LOG")
HID_BEFORE=$(grep -c 'window: created hidden' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
sleep 0.4
wait_state 'screen=playing connection=ok profile=a game=running' 60
wait_log_count "$E2E_LOG" 'window: created hidden' $((HID_BEFORE + 1)) 40
assert_eq "$(grep -c 'window: show fullscreen' "$E2E_LOG")" "$SHOW" "launcher mapped itself on restart over a running game window"
assert_eq "$(grep -E 'event=(shown|closing)' "$E2E_PROFILES/a/home/game-main2.log")" "$GAME_BEFORE" "game window was shown/closed again after launcher restart"
assert_eq "$(grep -o 'event=\(focused\|unfocused\)' "$E2E_PROFILES/a/home/game-main2.log" | tail -n1)" "event=focused" "game window did not keep the seat focus after launcher restart"
assert_eq "$(run_ok "$E2E_C" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESS_PID" "session pid changed after launcher kill with game running"
pass "T6d launcher killed with a game in front restarts hidden; game and session continue"

# Bring the menu with the new launcher, kill it in menu, restart hidden and
# verify the chord still works over the surviving game.
pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=menu connection=ok profile=a game=running' 60
wait_seen show 40
wait_focus false 40
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
SHOW=$(grep -c 'window: show fullscreen' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
sleep 0.4
wait_state 'screen=playing connection=ok profile=a game=running' 60
assert_eq "$(grep -c 'window: show fullscreen' "$E2E_LOG")" "$SHOW" "launcher mapped itself on menu restart over the game"
pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=menu connection=ok profile=a game=running' 60
wait_seen show 40
wait_focus false 40
pass "T6d launcher killed in menu restarts hidden over the game; chord raises menu again"

# Change profile over a running game: close_game is sent before releasing.
api_ctl "$E2E_CTL" '{"cmd":"requests","clear":true}' >/dev/null
pad_hat "$E2E_C" /dev/input/event90 17 1
pad_hat "$E2E_C" /dev/input/event90 17 1
pad_key "$E2E_C" /dev/input/event90 304
sleep 0.3
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_log_count "$E2E_LOG" 'page: action LeaveProfile' 1 40
wait_state 'screen=closing_game connection=ok profile=a game=closing' 60
kill_testwin "$E2E_C" KILL
wait_state 'screen=profiles connection=ok profile=- game=-' 120
wait_focus true 40
REQS=$(api_ctl "$E2E_CTL" '{"cmd":"requests"}')
ORDER=$(printf '%s' "$REQS" | python3 -c 'import json,sys; r=json.loads(sys.stdin.read())["requests"]; paths=[x["path"] for x in r]; print(paths.index("/session/close-game") if "/session/close-game" in paths else -1, paths.index("/session/profile") if "/session/profile" in paths else -1)')
read -r CI DI <<<"$ORDER"
[ "$CI" -ge 0 ] && [ "$DI" -ge 0 ] && [ "$CI" -lt "$DI" ] || fail "changing profile over a running game did not close the game before releasing: $ORDER ($REQS)"
pass "T6d changing profile over a running game closes the game first, then releases the profile"

# Pick another profile and restart the API (ocd restart): the launcher
# reconnects and rebuilds the games screen from the fresh snapshot.
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=games connection=ok profile=b game=-' 80
run_ok "$E2E_C" oc-profile pick b
assert_eq "$(run_ok "$E2E_C" cat /run/oc-ctl/session.pid; printf '%s' "$LAST_OUT")" "$SESS_PID" "session pid changed when changing profile"
REC_BEFORE=$(grep -c 'connection=reconnecting' "$E2E_LOG" || true)
api_ctl "$E2E_CTL" '{"cmd":"restart"}' >/dev/null
wait_log_count "$E2E_LOG" 'connection=reconnecting' $((REC_BEFORE + 1)) 60
wait_state 'screen=games connection=ok profile=b game=-' 120
pass "T6d changing profile and restarting ocd (slot socket recreated) reconnects to the right screen"

# Error screen: API refuses the pick; page shows mapped text; dismiss returns.
pad_key "$E2E_C" /dev/input/event90 305
wait_state 'screen=profiles connection=ok profile=- game=-' 80
api_ctl "$E2E_CTL" '{"cmd":"set","key":"fail_profile","value":{"id":"a","code":"profile_in_use"}}' >/dev/null
for _ in 1 2 3 4 5; do pad_hat "$E2E_C" /dev/input/event90 16 -1; done
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=error connection=ok' 80
shot_pair error
pad_key "$E2E_C" /dev/input/event90 305
wait_state 'screen=profiles connection=ok profile=- game=-' 80
api_set fail_profile null
pass "T6d API pick failure shows the error screen at both sizes and dismiss returns to profiles"


# --- T6f: opening like a console (attention, source view, front ownership) ---
spawn_pad_reader() { # container profile
    local c=$1 prof=$2
    podman exec -d -u 0 "$c" sh -c "exec nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs -- env -i HOME=/home/player USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin python3 -c '
import os,time,sys
p=\"/dev/input/event90\"; log=\"/home/player/pad-recv.log\"
open(log,\"w\").close(); off=os.path.getsize(p)
end=time.time()+60
while time.time()<end:
    f=open(p,\"rb\")
    try:
        sz=os.path.getsize(p)
        if sz>off:
            f.seek(off); d=f.read(sz-off)
            if d:
                open(log,\"ab\").write(d); off=sz
    finally:
        f.close()
    time.sleep(0.02)
'" >/dev/null
}

# Choose profile a and land on its games (source window must not bury us).
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=games connection=ok profile=a game=-' 80
run_ok "$E2E_C" oc-profile pick a
spawn_testwin "$E2E_C" a "Steam" steam t6f-games-src
sleep 0.5
assert_grep "$(cat "$E2E_PROFILES/a/home/t6f-games-src.log")" 'event=focused' "source window did not keep the seat focus on games"
wait_focus false 40
wait_seen show 40
assert_grep "$(last_focus)" 'focused=false label=main' "launcher took focus from the source window on games"
SRC_RGB=$(shot_center_rgb t6f-games-src-on-top)
[ "$SRC_RGB" != "21 36 30" ] || fail "source window covered the launcher on games (center pixel $SRC_RGB)"
kill_testwin "$E2E_C" TERM
sleep 0.3
wait_focus true 40

# Launch a game; Steam's source window appears while opening: launcher keeps
# the front and its opening screen offers the source view.
api_set running_delay 20
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 60
spawn_testwin "$E2E_C" a "Steam" steam t6f-opening-src
sleep 0.5
wait_focus false 40
wait_seen show 40
wait_state 'screen=opening_game connection=ok profile=a game=opening' 10
assert_grep "$(cat "$E2E_PROFILES/a/home/t6f-opening-src.log")" 'event=shown title=Steam app_id=steam' "source window did not appear while opening"
assert_grep "$(cat "$E2E_PROFILES/a/home/t6f-opening-src.log")" 'event=focused' "source window did not keep the seat focus while opening"
SRC_RGB=$(shot_center_rgb t6f-opening-src-on-top)
[ "$SRC_RGB" != "21 36 30" ] || fail "source window covered the launcher while opening (center pixel $SRC_RGB)"
pass "T6f launcher stays seen on top while a game opens and the source window keeps focus"

# Attention: the source window comes to the front with the pad working there,
# and the launcher returns when the answer arrives.
spawn_pad_reader "$E2E_C" a
sleep 0.3
IN_BEFORE=$(grep -c 'input:' "$E2E_LOG" || true)
api_ctl "$E2E_CTL" '{"cmd":"attention","value":true}' >/dev/null
wait_seen hide 40
wait_focus false 40
SRC_RGB=$(shot_center_rgb t6f-attention-source)
[ "$SRC_RGB" = "21 36 30" ] || fail "attention did not hide the launcher to show the source (center pixel $SRC_RGB)"
pad_key "$E2E_C" /dev/input/event90 304
for _ in $(seq 1 40); do [ -s "$E2E_PROFILES/a/home/pad-recv.log" ] && break; sleep 0.05; done
[ -s "$E2E_PROFILES/a/home/pad-recv.log" ] || fail "source window did not receive the pad while attention was pending"
assert_eq "$(grep -c 'input:' "$E2E_LOG" || true)" "$IN_BEFORE" "launcher received pad input while behind the source window"
api_ctl "$E2E_CTL" '{"cmd":"attention","value":false}' >/dev/null
wait_seen show 40
wait_focus false 40
wait_state 'screen=opening_game connection=ok profile=a game=opening' 10
pass "T6f attention shows the source window with the pad working there and the launcher returns afterwards"

# Ver qué está pasando: the L95 W3 default focus is already the source
# button after the 2.5 s guard; the pad moves focus away and back to it, then A
# shows the source and the chord brings the launcher back.
sleep 3
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_hat "$E2E_C" /dev/input/event90 16 1
pad_key "$E2E_C" /dev/input/event90 304
wait_log_count "$E2E_LOG" 'page: action ShowSource' 1 40
wait_seen hide 40
wait_focus false 40
pad_chord "$E2E_C" /dev/input/event90
wait_seen show 40
wait_focus false 40
pass "T6f Ver qué está pasando shows the source and SELECT+START brings the launcher back"

# Game becomes running while the old source window is still open: the screen
# is Playing and the launcher stays in front with the waiting view (the old
# window is not eligible); A shows it, chord opens the menu, and a window
# appearing AFTER running takes the front by itself.
api_ctl "$E2E_CTL" '{"cmd":"game_state","state":"running"}' >/dev/null
wait_state 'screen=playing connection=ok profile=a game=running' 60
sleep 0.4
wait_seen show 40
wait_focus false 40
SHOW_BEFORE=$(grep -c 'page: action ShowSource' "$E2E_LOG" || true)
pad_key "$E2E_C" /dev/input/event90 304
wait_log_count "$E2E_LOG" 'page: action ShowSource' $((SHOW_BEFORE + 1)) 40
wait_seen hide 40
wait_focus false 40
pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=menu connection=ok profile=a game=running' 40
wait_seen show 40
wait_focus false 40
# Remove the old source window while the menu is open so resuming returns to
# the launcher's waiting view; the new game window then takes the front.
kill_testwin "$E2E_C" TERM
sleep 0.3
pad_chord "$E2E_C" /dev/input/event90
wait_state 'screen=playing connection=ok profile=a game=running' 40
wait_focus true 40
spawn_testwin "$E2E_C" a "Juego" steam_app_100 t6f-game-win
wait_state 'screen=playing connection=ok profile=a game=running' 80
wait_focus false 50
assert_eq "$(last_state | grep -o 'screen=playing')" "screen=playing" "launcher left playing when the game window appeared"
pass "T6f waiting view keeps front while running without a window; A shows source, chord opens menu, a new window takes the front"

# End the game and leave a source window behind; restart the launcher over
# it on the games screen and make sure it still owns the front.
kill_testwin "$E2E_C" TERM
api_ctl "$E2E_CTL" '{"cmd":"end_game","reason":"exited"}' >/dev/null
wait_state 'screen=games connection=ok profile=a game=-' 80
wait_focus true 40
sleep 0.3
spawn_testwin "$E2E_C" a "Steam" steam t6f-leftover-src
sleep 0.4
wait_focus false 40
wait_seen show 40
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -9 $OLD"
wait_launcher_new "$OLD" "$RDY"
wait_state 'screen=games connection=ok profile=a game=-' 80
wait_seen show 40
wait_focus false 40
pass "T6f launcher restarted over a leftover source window is seen on games with focus kept on the source"

# Z1: real launcher + real image watcher + fake-steam. Steam's UI works only
# while its window has the seat focus; with the launcher seen on top it must
# keep focus, load its UI and open the game without attention flashing.
kill_testwin "$E2E_C" TERM
sleep 0.3
wait_focus true 40
ZFOC="$E2E_PROFILES/a/home"
rm -rf "$ZFOC/.oc-test" "$ZFOC/source-window.log" "$ZFOC/fake-steam.log"
mkdir -p "$ZFOC/.oc-test"
: > "$ZFOC/.oc-test-focus-ui"
: > "$ZFOC/.oc-test-window"
: > "$ZFOC/.oc-test-game"
cat > "$ZFOC/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
chmod 0755 "$ZFOC/.oc-test-game-cmd"
rm -f "$ZFOC/.config/labwc/rc.xml" 2>/dev/null || true
run_ok "$E2E_C" oc-profile stop --timeout 10
run_ok "$E2E_C" oc-profile pick a
run_ok "$E2E_C" oc-profile launch steam 100
assert_grep "$LAST_OUT" 'Steam is starting' "Z1 real fake-steam launch was not queued"
wait_for_file "$ZFOC/.oc-test/ui-ready" "Z1: fake Steam UI never became ready (window lost focus while loading)"
wait_state 'screen=opening_game connection=ok profile=a game=opening' 80
wait_seen show 40
wait_focus false 40
assert_grep "$(cat "$ZFOC/source-window.log")" 'event=shown title=Steam app_id=steam' "Z1: Steam source window did not appear"
assert_grep "$(cat "$ZFOC/source-window.log")" 'event=focused' "Z1: Steam window never got the seat focus while the launcher was seen"
assert_grep "$(cat "$E2E_LOG")" 'window: event toplevel id=[0-9]+ app_id=' "Z1: launcher window event log missing"
assert_grep "$(cat "$E2E_LOG")" 'window: front see=(true|false) ' "Z1: launcher front decision log missing"
ZRGB=$(shot_center_rgb z1-real-steam-on-top)
[ "$ZRGB" != "21 36 30" ] || fail "Z1: Steam window covered the seen launcher (center pixel $ZRGB)"
wait_state 'screen=playing connection=ok profile=a game=running' 120
wait_seen show 40
wait_focus false 40
ZCPU=$(session_run "$E2E_C" python3 -c 'import os,time
def procs():
    out=[]
    for p in os.listdir("/proc"):
        if not p.isdigit(): continue
        try:
            cmd=open(f"/proc/{p}/cmdline","rb").read().decode("utf-8","replace")
            if "open-console-launcher" not in cmd and "WebKit" not in cmd: continue
            st=open(f"/proc/{p}/stat").read().rsplit(")",1)[1].split()
            out.append((int(st[11])+int(st[12])))
        except OSError: pass
    return out
a=procs(); t0=time.time(); time.sleep(3); b=procs(); t1=time.time()
ticks=sum(b)-sum(a); hz=os.sysconf("SC_CLK_TCK")
print(f"{100.0*ticks/(hz*(t1-t0)):.2f}")')
python3 - "$ZCPU" <<'PYX' || fail "Z1 idle launcher CPU too high ($ZCPU%)"
import sys
assert float(sys.argv[1]) < 5.0, sys.argv[1]
PYX
run_ok "$E2E_C" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "Z1 real fake-steam close outcome"
wait_state 'screen=games connection=ok profile=a game=-' 100
kill_testwin "$E2E_C" TERM
run_ok "$E2E_C" oc-profile stop --timeout 10
sleep 0.3
wait_focus true 40
pass "Z1: seen launcher stays on top while the source window keeps seat focus and Steam's UI opens the game (idle launcher CPU ${ZCPU}%)"

# Z1/local: a local game window gets focus and is shown with no Steam client
# (T11: nothing prepares or starts Steam beside a local game).
ZFOC="$E2E_PROFILES/a/home"
mkdir -p "$ZFOC/.oc-test"
kill_testwin "$E2E_C" TERM
sleep 0.3
wait_focus true 40
LOC_LOCAL="$ZFOC/local-game.log"
cat > "$ZFOC/.oc-test/local-game-script" <<'GCMD'
#!/bin/bash
/usr/local/bin/oc-testwin --title "Juego Local" --app-id local_game --color 0x445566 \
    --log /home/player/local-game.log >/dev/null 2>&1 &
child=$!
trap 'kill -TERM "$child" 2>/dev/null; wait "$child" 2>/dev/null; exit 0' TERM INT
wait "$child"
GCMD
chmod 0755 "$ZFOC/.oc-test/local-game-script"
rm -f "$LOC_LOCAL" "$ZFOC/fake-steam.log" "$ZFOC/.oc-test-focus-ui" \
    "$ZFOC/.oc-test-window" "$ZFOC/.oc-test/ui-ready" "$ZFOC/.oc-test/ui-stalled" \
    "$ZFOC/.oc-test/ui-loading"
run_ok "$E2E_C" oc-profile stop --timeout 10
run_ok "$E2E_C" oc-profile pick a
[ ! -e "$ZFOC/fake-steam.log" ] || [ ! -s "$ZFOC/fake-steam.log" ] \
    || fail "Z1/local: pick started Steam (prepare still exists)"
run_ok "$E2E_C" oc-profile launch local demo
assert_grep "$LAST_OUT" 'launch started by source local' "Z1/local: local launch did not start"
wait_state 'screen=playing connection=ok profile=a game=running' 140
wait_seen hide 60
wait_focus false 60
wait_log_grep "$LOC_LOCAL" 'event=shown title=Juego Local app_id=local_game' \
    "Z1/local: local game window did not appear"
wait_log_grep "$LOC_LOCAL" 'event=focused' "Z1/local: local game window did not get seat focus"
LLOCAL_RGB=$(shot_center_rgb z1-local-game-front)
assert_eq "$LLOCAL_RGB" "68 85 102" "Z1/local: local game window not shown in front (center pixel $LLOCAL_RGB)"
if podman exec -u 0 "$E2E_C" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "Z1/local: Steam started while a local game runs"
fi
if [ -f "$ZFOC/fake-steam.log" ] && [ -s "$ZFOC/fake-steam.log" ]; then
    fail "Z1/local: fake Steam was invoked while a local game runs"
fi
run_ok "$E2E_C" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "Z1/local: close local game outcome"
wait_state 'screen=games connection=ok profile=a game=-' 100
wait_seen show 60
wait_focus true 60
kill_testwin "$E2E_C" TERM
sleep 0.3
run_ok "$E2E_C" oc-profile stop --timeout 10
wait_focus true 40
pass "Z1 local game: its window gets focus and is shown; no Steam client starts while a local game runs, and the launcher returns when it closes"

kill_testwin "$E2E_C" TERM
sleep 0.3
wait_state 'screen=games connection=ok profile=a game=-' 80
wait_seen show 40
wait_focus true 40
# Z1/local stopped the profile above; pick it again for the synthetic windows'
# profile namespace (the fake slot API still has profile a active).
run_ok "$E2E_C" oc-profile pick a

# --- resume defect: same-source Steam client is never the game --------------
# A fake Steam client window (`steam`) plus a game window that iconifies
# itself on focus loss (Wine fullscreen behaviour): open menu -> resume three
# times, checking the game is on screen, focused, unminimized in X and chosen
# by the launcher.
RLOG="$E2E_PROFILES/a/home"
RSTEAM_LOG="$RLOG/resume-steam.log"
RGAME_LOG="$RLOG/resume-game.log"
: > "$RSTEAM_LOG"
: > "$RGAME_LOG"
api_set running_delay 0.5
pad_key "$E2E_C" /dev/input/event90 304
wait_state 'screen=opening_game connection=ok profile=a game=opening' 80
spawn_testwin "$E2E_C" a "Steam" steam resume-steam --color 0x884422
wait_api_game_running "$E2E_CTL" 120
wait_state 'screen=playing connection=ok profile=a game=running' 80
spawn_testwin "$E2E_C" a "Juego Reanudar" steam_app_332310 resume-game --iconify-on-focus-loss --color 0x2266aa
wait_log_grep "$RGAME_LOG" 'event=shown title=Juego Reanudar app_id=steam_app_332310' "resume: game window did not appear"
wait_focus false 60
sleep 0.3
assert_eq "$(shot_center_rgb resume-before-menu)" "34 102 170" "resume: game window not on screen before menu"
api_set running_delay 1
for cycle in 1 2 3; do
    L_FROM=$(( $(wc -l < "$(launcher_log)" 2>/dev/null || echo 0) + 1 ))
    G_FROM=$(( $(wc -l < "$RGAME_LOG" 2>/dev/null || echo 0) + 1 ))
    pad_chord "$E2E_C" /dev/input/event90
    wait_state 'screen=menu connection=ok profile=a game=running' 60
    wait_seen show 40
    # The fake Steam client window activates under the menu and steals focus;
    # the game minimizes itself on focus loss (Wine fullscreen behaviour).
    podman exec -u 0 "$E2E_C" sh -c "pkill -TERM -f '^/usr/local/bin/oc-testwin .*--log /home/player/resume-steam.log' || true" >/dev/null 2>&1 || true
    sleep 0.2
    : > "$RSTEAM_LOG"
    spawn_testwin "$E2E_C" a "Steam" steam resume-steam --color 0x884422 --focus-on-signal
    sleep 0.1
    podman exec -u 0 "$E2E_C" sh -c "pkill -USR2 -f '^/usr/local/bin/oc-testwin .*--log /home/player/resume-steam.log' || true" >/dev/null 2>&1 || true
    wait_log_grep_after "$RGAME_LOG" "$G_FROM" 'event=iconified' "resume cycle $cycle: game did not iconify on focus loss"
    assert_grep "$(last_visibility)" 'window: show fullscreen' "resume cycle $cycle: menu not seen"
    pad_chord "$E2E_C" /dev/input/event90
    wait_state 'screen=playing connection=ok profile=a game=running' 60
    wait_seen hide 60
    wait_log_grep_after "$RGAME_LOG" "$G_FROM" 'event=focused' "resume cycle $cycle: game window did not regain focus"
    last_focus_event=""
    for _ in $(seq 1 60); do
        last_focus_event=$(tail -n +"$G_FROM" "$RGAME_LOG" | grep -oE 'event=(focused|unfocused)' | tail -n1 || true)
        [ "$last_focus_event" = event=focused ] && break
        sleep 0.1
    done
    assert_eq "$last_focus_event" "event=focused" "resume cycle $cycle: game window lost focus after resume"
    sleep 0.3
    RGB=$(shot_center_rgb "resume-cycle$cycle")
    assert_eq "$RGB" "34 102 170" "resume cycle $cycle: game window not shown on screen (center pixel $RGB)"
    ST_FROM=$(( $(wc -l < "$RGAME_LOG" 2>/dev/null || echo 0) + 1 ))
    podman exec -u 0 "$E2E_C" sh -c "pkill -USR1 -f '^/usr/local/bin/oc-testwin .*--log /home/player/resume-game.log' || true" >/dev/null 2>&1 || true
    st=""
    for _ in $(seq 1 60); do
        st=$(tail -n +"$ST_FROM" "$RGAME_LOG" 2>/dev/null | grep -E 'event=state atoms=' | tail -n1 || true)
        [ -n "$st" ] && break
        sleep 0.1
    done
    [ -n "$st" ] || fail "resume cycle $cycle: game window state was not logged"
    assert_not_grep "$st" 'HIDDEN' "resume cycle $cycle: game window still minimized ($st)"
    SEG=$(tail -n +"$L_FROM" "$(launcher_log)")
    assert_grep "$SEG" 'window: show fullscreen' "resume cycle $cycle: menu did not show the launcher"
    assert_grep "$SEG" 'window: hide' "resume cycle $cycle: resume did not hide the launcher"
    assert_grep "$SEG" 'front focus id=[0-9]+ app_id="steam_app_332310"' "resume cycle $cycle: game window was not focused"
    assert_not_grep "$SEG" 'front focus id=[0-9]+ app_id="steam"' "resume cycle $cycle: Steam client window was focused"
    focus_cmds=$(printf '%s\n' "$SEG" | grep -c 'front focus id=' || true)
    [ "$focus_cmds" -le 8 ] || fail "resume cycle $cycle: focus fight was not bounded ($focus_cmds commands)"
    pass "resume cycle $cycle: game shown (center pixel $RGB), focused, unminimized and selected from the launcher log"
done
kill_testwin "$E2E_C" TERM
sleep 0.3
api_ctl "$E2E_CTL" '{"cmd":"end_game","reason":"exited"}' >/dev/null
wait_state 'screen=games connection=ok profile=a game=-' 100
# Leave the real profile stopped as the preceding Z1/local block did, so the
# following blocks see the same state they saw before this block existed.
run_ok "$E2E_C" oc-profile stop --timeout 10
sleep 0.3
wait_focus true 60
pass "resume: three menu/resume cycles keep the game front and never pick the Steam client window"

kill_testwin "$E2E_C" TERM
sleep 0.3
pad_key "$E2E_C" /dev/input/event90 305
wait_state 'screen=profiles connection=ok profile=- game=-' 80


# --- T6f (L86): broker exposes only this console's event nodes -------------
BPROF="$TMP/broker-profiles"
BROKER_HOSTDEV="$TMP/broker-hostdev"
BSTATE="$TMP/broker-state"
mkdir -p "$BPROF/a/home" "$BPROF/a/lib-upper" "$BPROF/a/lib-work" \
    "$BROKER_HOSTDEV/input" "$BSTATE"
: > "$BPROF/a/.steamapps-v2"
: > "$BROKER_HOSTDEV/input/event90"
: > "$BROKER_HOSTDEV/input/event91"
: > "$BROKER_HOSTDEV/hidraw7"
BK="${PREFIX}-broker"
CONTAINERS+=("$BK")
podman run -d --name "$BK" \
    --userns=keep-id --user 0 --security-opt no-new-privileges \
    --cap-add SYS_ADMIN --init --network=none \
    -e OC_CONSOLE=5 -e OC_PORT=29489 -e OC_NAME="Broker 5" \
    -e OC_SLOT_TAG=oc-console-5 -e OC_SLOT_GID=2015 -e OC_CONTRACT=5 \
    -v "$BSTATE:/var/lib/oc-slot" \
    -v "$BPROF:/run/oc-profiles" \
    -v "$LIB:/run/oc-library:ro" \
    -v "$BROKER_HOSTDEV:/run/oc-host-dev" \
    --entrypoint /bin/bash "$TEST_IMAGE" -c '
        set -eu
        mount -t tmpfs tmpfs /sys
        mkdir -p /sys/class/input/event90/device /sys/class/input/event91/device \
            /sys/class/hidraw/hidraw7/device /usr/local/sbin /dev/input
        printf "1:3\n" > /sys/class/input/event90/dev
        printf "f/input@oc-console-5\n" > /sys/class/input/event90/device/phys
        printf "FakeEvent\n" > /sys/class/input/event90/device/name
        printf "1:3\n" > /sys/class/input/event91/dev
        printf "f/input@oc-console-5\n" > /sys/class/input/event91/device/phys
        printf "FakeEvent2\n" > /sys/class/input/event91/device/name
        printf "1:3\n" > /sys/class/hidraw/hidraw7/dev
        printf "f/hid@oc-console-5\n" > /sys/class/hidraw/hidraw7/device/phys
        printf "FakeHid\n" > /sys/class/hidraw/hidraw7/device/name
        printf "#!/bin/sh\necho devtmpfs\n" > /usr/local/sbin/findmnt
        chmod 0755 /usr/local/sbin/findmnt
        mount --bind /dev/null /run/oc-host-dev/input/event90
        mount --bind /dev/null /run/oc-host-dev/input/event91
        mount --bind /dev/null /run/oc-host-dev/hidraw7
        # Leftover hidraw bind from a previous image version must be cleaned.
        : > /dev/hidraw7
        mount --bind /dev/null /dev/hidraw7
        # Leftover published symlink/target and old placeholder must be cleaned.
        mkdir -p /dev/.oc-input
        : > /dev/.oc-input/event99
        /usr/bin/mount --bind /dev/null /dev/.oc-input/event99
        ln -s /dev/.oc-input/event99 /dev/input/event99
        : > /dev/input/event98
        # Test-only slow bind into /dev/input: a placeholder/bind race must be
        # observable on the first IN_CREATE (old assembly fails deterministically).
        cat > /usr/local/sbin/mount <<"MNT"
#!/bin/sh
case "$*" in
    *" /dev/input/"*) sleep 0.3 ;;
esac
exec /usr/bin/mount "$@"
MNT
        chmod 0755 /usr/local/sbin/mount
        exec /usr/local/bin/oc-slot-root
    ' >/dev/null
wait_session "$BK"
for _ in $(seq 1 100); do
    broker_log=$(podman exec -u 0 "$BK" cat /run/oc-ctl/broker.log 2>/dev/null || true)
    grep -qF '+ /dev/input/event90 (1:3) FakeEvent' <<<"$broker_log" && break
    sleep 0.1
done
broker_log=$(podman exec -u 0 "$BK" cat /run/oc-ctl/broker.log 2>/dev/null || true)
assert_grep "$broker_log" '^\[broker\] \+ /dev/input/event90 \(1:3\) FakeEvent$' "broker did not bind the tagged event node"
assert_grep "$broker_log" '^\[broker\] \+ /dev/input/event91 \(1:3\) FakeEvent2$' "broker did not bind the second event node"
assert_grep "$broker_log" '^\[broker\] - stale /dev/hidraw7$' "broker did not clean the stale hidraw bind"
assert_not_grep "$broker_log" '\[broker\] \+ /dev/hidraw' "broker bound a hidraw node"
# Hot-plugged hidraw stays excluded too.
podman exec -u 0 "$BK" sh -c '
    mkdir -p /sys/class/hidraw/hidraw8/device
    printf "1:3\n" > /sys/class/hidraw/hidraw8/dev
    printf "f/hid@oc-console-5\n" > /sys/class/hidraw/hidraw8/device/phys
    printf "FakeHid2\n" > /sys/class/hidraw/hidraw8/device/name'
sleep 0.5
broker_log=$(podman exec -u 0 "$BK" cat /run/oc-ctl/broker.log 2>/dev/null || true)
assert_not_grep "$broker_log" '\[broker\] \+ /dev/hidraw' "broker bound a hot-plugged hidraw node"
run_ok "$BK" test -c /dev/input/event90
if podman exec -u 0 "$BK" test -e /dev/hidraw7; then fail "hidraw7 is present in the container"; fi
if podman exec -u 0 "$BK" test -e /dev/hidraw8; then fail "hidraw8 is present in the container"; fi
# Container capabilities are the pre-T6f ones (SYS_ADMIN only, no SYS_PTRACE).
caps=$(podman exec -u 0 "$BK" sh -c 'awk "/^CapBnd:/{print \$2}" /proc/self/status' | tr -d '\r\n')
assert_eq "$caps" "00000000802405fb" "container CapBnd changed from the pre-T6f value"
# No profile process can open a hidraw node; event nodes are visible.
run_ok "$BK" oc-profile pick a
prof_run_broker() { # container sh-script
    podman exec -u 0 "$1" nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- \
        setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
        --bounding-set=-all --no-new-privs -- sh -c "$2"
}
prof_out=$(prof_run_broker "$BK" '
    test -c /dev/input/event90 && echo event90=char
    test -c /dev/input/event91 && echo event91=char
    if ls /dev/hidraw* >/dev/null 2>&1; then echo hidraw_nodes_present; fi
    if cat /dev/hidraw7 >/dev/null 2>&1; then echo hidraw7_readable; else echo hidraw7_denied; fi
    if cat /dev/hidraw8 >/dev/null 2>&1; then echo hidraw8_readable; else echo hidraw8_denied; fi
' 2>&1 || true)
assert_grep "$prof_out" '^event90=char$' "profile does not see event90"
assert_grep "$prof_out" '^event91=char$' "profile does not see event91"
assert_grep "$prof_out" '^hidraw7_denied$' "profile could open hidraw7"
assert_grep "$prof_out" '^hidraw8_denied$' "profile could open hidraw8"
assert_not_grep "$prof_out" 'hidraw_nodes_present' "profile sees hidden hidraw nodes"
pass "T6f L86: broker binds only event nodes (never hidraw), clears stale hidraw binds, keeps pre-T6f caps, and profiles cannot open hidraw"

# --- T14/S14: a pad that appears after the game sees one atomic IN_CREATE ---
# Wine in pressure-vessel (no udev in the container) and SDL discover pads by
# watching /dev/input with inotify. The broker must publish the node with one
# IN_CREATE whose path already opens as the verified character device (not an
# empty placeholder followed by a bind mount that produces no new event).
cat > "$TMP/oc-test-inotify.py" <<'PYWATCH'
import ctypes, os, select, stat, struct, sys, time
dirp, out, ready = sys.argv[1:4]
IN_CREATE, IN_DELETE, IN_MOVED_TO = 0x100, 0x200, 0x80
libc = ctypes.CDLL(None, use_errno=True)
libc.inotify_init1.argtypes = [ctypes.c_int]
libc.inotify_init1.restype = ctypes.c_int
libc.inotify_add_watch.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
libc.inotify_add_watch.restype = ctypes.c_int
fd = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
if fd < 0:
    raise OSError(ctypes.get_errno(), "inotify_init1")
if libc.inotify_add_watch(fd, dirp.encode(), IN_CREATE | IN_DELETE | IN_MOVED_TO) < 0:
    raise OSError(ctypes.get_errno(), "inotify_add_watch")
with open(ready, "w") as f:
    f.write("ready\n")
log = open(out, "a", buffering=1)
deadline = time.time() + 120
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.5)
    if not r:
        continue
    data = os.read(fd, 65536)
    off = 0
    while off + 16 <= len(data):
        wd, mask, cookie, length = struct.unpack_from("iIII", data, off)
        off += 16
        raw = data[off:off + length]
        off += length
        name = raw.split(b"\0", 1)[0].decode("utf-8", "replace")
        if not name.startswith("event"):
            continue
        if mask & IN_CREATE:
            path = os.path.join(dirp, name)
            try:
                dfd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
                st = os.fstat(dfd)
                os.close(dfd)
                if stat.S_ISCHR(st.st_mode):
                    kind = "char"
                elif stat.S_ISREG(st.st_mode):
                    kind = "reg"
                else:
                    kind = "other"
                rdev = "%d:%d" % (os.major(st.st_rdev), os.minor(st.st_rdev))
                log.write("CREATE name=%s type=%s rdev=%s\n" % (name, kind, rdev))
            except OSError as e:
                log.write("CREATE name=%s open_err=%s\n" % (name, e.errno))
        elif mask & (IN_DELETE | IN_MOVED_TO):
            log.write("DELETE name=%s\n" % name)
PYWATCH
podman exec -i -u 0 "$BK" sh -c 'cat > /usr/local/bin/oc-test-inotify.py && chmod 0755 /usr/local/bin/oc-test-inotify.py' < "$TMP/oc-test-inotify.py"

wait_watch_line() { # file regex message [ticks]
    local f=$1 pat=$2 msg=$3 ticks=${4:-120} i
    for i in $(seq 1 "$ticks"); do
        [ -f "$f" ] && grep -qE -- "$pat" "$f" && return 0
        sleep 0.05
    done
    fail "$msg (pattern /$pat/ not in $f: $(cat "$f" 2>/dev/null || true))"
}
wait_bk_absent() { # path ticks message
    local path=$1 ticks=${2:-160} msg=$3 i
    for i in $(seq 1 "$ticks"); do
        if podman exec -u 0 "$BK" sh -c "[ ! -e '$path' ] && [ ! -L '$path' ]" 2>/dev/null; then
            return 0
        fi
        sleep 0.05
    done
    fail "$msg ($path is still present)"
}
watch_create_line() { # file event-name
    grep -E "^CREATE name=$2 " "$1" 2>/dev/null | head -n 1 || true
}
watch_create_count() { # file event-name
    grep -cE "^CREATE name=$2 " "$1" 2>/dev/null || true
}

# Disconnect the initial pads, then start watchers before any pad exists.
podman exec -u 0 "$BK" sh -c 'rm -rf /sys/class/input/event90 /sys/class/input/event91'
wait_bk_absent /dev/input/event90 160 "initial event90 was not withdrawn"
wait_bk_absent /dev/input/event91 160 "initial event91 was not withdrawn"
P_WATCH_OUT="$BPROF/a/home/watch-profile.log"
N_WATCH_OUT="$BPROF/a/home/watch-nested.log"
podman exec -d -u 0 "$BK" sh -c '
    exec nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- \
      setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
      --bounding-set=-all --no-new-privs -- env -i HOME=/home/player \
      PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin python3 /usr/local/bin/oc-test-inotify.py \
      /dev/input /home/player/watch-profile.log /home/player/watch-profile.ready
' >/dev/null
podman exec -d -u 0 "$BK" sh -c '
    exec nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns -- \
      setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
      --bounding-set=-all --no-new-privs -- env -i HOME=/home/player \
      PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin bwrap --ro-bind / / --dev-bind /dev /dev \
      --bind /home/player /home/player --proc /proc --tmpfs /tmp -- \
      python3 /usr/local/bin/oc-test-inotify.py /dev/input \
      /home/player/watch-nested.log /home/player/watch-nested.ready
' >/dev/null
wait_for_file "$BPROF/a/home/watch-profile.ready" "profile inotify watcher did not start"
wait_for_file "$BPROF/a/home/watch-nested.ready" "nested pressure-vessel-like watcher did not start"

# A pad appears after the watcher exists: the first IN_CREATE must open as the
# verified character device in the profile and in the nested /dev bind.
podman exec -u 0 "$BK" sh -c '
    mkdir -p /sys/class/input/event90/device
    printf "1:3\n" > /sys/class/input/event90/dev
    printf "f/input@oc-console-5\n" > /sys/class/input/event90/device/phys
    printf "FakeEvent\n" > /sys/class/input/event90/device/name'
wait_watch_line "$P_WATCH_OUT" '^CREATE name=event90 ' "profile watcher saw no IN_CREATE for event90"
wait_watch_line "$N_WATCH_OUT" '^CREATE name=event90 ' "nested watcher saw no IN_CREATE for event90"
line=$(watch_create_line "$P_WATCH_OUT" event90)
assert_eq "$line" "CREATE name=event90 type=char rdev=1:3" "profile first IN_CREATE did not open a character device"
line=$(watch_create_line "$N_WATCH_OUT" event90)
assert_eq "$line" "CREATE name=event90 type=char rdev=1:3" "nested /dev bind first IN_CREATE did not open a character device"
assert_eq "$(watch_create_count "$P_WATCH_OUT" event90)" "1" "profile got more than one IN_CREATE for one pad"
assert_not_grep "$(cat "$P_WATCH_OUT")" '^CREATE name=event90 type=reg' "profile saw an empty regular placeholder on IN_CREATE"
assert_eq "$(podman exec -u 0 "$BK" readlink /dev/input/event90)" "/dev/.oc-input/event90" "published node is not the verified hidden mount symlink"
pass "T14: a pad appearing after start produces one IN_CREATE that opens a character device in profile and nested /dev namespace"

# Disconnect and reconnect with the same event number.
podman exec -u 0 "$BK" sh -c 'rm -rf /sys/class/input/event90'
wait_bk_absent /dev/input/event90 160 "event90 symlink survived disconnect"
wait_bk_absent /dev/.oc-input/event90 160 "event90 hidden mount survived disconnect"
podman exec -u 0 "$BK" sh -c '
    mkdir -p /sys/class/input/event90/device
    printf "1:3\n" > /sys/class/input/event90/dev
    printf "f/input@oc-console-5\n" > /sys/class/input/event90/device/phys
    printf "FakeEvent\n" > /sys/class/input/event90/device/name'
for _ in $(seq 1 120); do
    [ "$(watch_create_count "$P_WATCH_OUT" event90)" -ge 2 ] && break
    sleep 0.05
done
[ "$(watch_create_count "$P_WATCH_OUT" event90)" = "2" ] || fail "same-number reconnect did not produce a second IN_CREATE: $(cat "$P_WATCH_OUT")"
line=$(watch_create_line "$P_WATCH_OUT" event90)
assert_eq "$line" "CREATE name=event90 type=char rdev=1:3" "reconnect same number did not open a character device"
for _ in $(seq 1 120); do
    [ "$(watch_create_count "$N_WATCH_OUT" event90)" -ge 2 ] && break
    sleep 0.05
done
assert_eq "$(watch_create_count "$N_WATCH_OUT" event90)" "2" "nested namespace did not see the same-number reconnect"
pass "T14: disconnect/reconnect with the same event number gives a fresh IN_CREATE opening a character device"

# Reconnect with another event number.
podman exec -u 0 "$BK" sh -c 'rm -rf /sys/class/input/event90'
wait_bk_absent /dev/input/event90 160 "event90 symlink survived second disconnect"
podman exec -u 0 "$BK" sh -c '
    mkdir -p /sys/class/input/event91/device
    printf "1:3\n" > /sys/class/input/event91/dev
    printf "f/input@oc-console-5\n" > /sys/class/input/event91/device/phys
    printf "FakeEvent2\n" > /sys/class/input/event91/device/name'
wait_watch_line "$P_WATCH_OUT" '^CREATE name=event91 ' "profile watcher saw no IN_CREATE for event91"
wait_watch_line "$N_WATCH_OUT" '^CREATE name=event91 ' "nested watcher saw no IN_CREATE for event91"
line=$(watch_create_line "$P_WATCH_OUT" event91)
assert_eq "$line" "CREATE name=event91 type=char rdev=1:3" "new event number did not open a character device"
assert_eq "$(watch_create_count "$P_WATCH_OUT" event91)" "1" "new event number produced extra IN_CREATE events"
pass "T14: reconnect with another event number publishes it with one IN_CREATE opening a character device"

# Another slot's pad or a host device reusing the number must never become
# visible, even when the switch happens between broker checks.
before91=$(watch_create_count "$P_WATCH_OUT" event91)
podman exec -u 0 "$BK" sh -c '
    rm -rf /sys/class/input/event91
    mkdir -p /sys/class/input/event91/device
    printf "1:3\n" > /sys/class/input/event91/dev
    printf "f/input@oc-console-6\n" > /sys/class/input/event91/device/phys
    printf "ForeignPad\n" > /sys/class/input/event91/device/name'
wait_bk_absent /dev/input/event91 160 "event91 symlink survived reuse by another slot"
wait_bk_absent /dev/.oc-input/event91 160 "event91 hidden mount survived reuse by another slot"
podman exec -u 0 "$BK" sh -c '
    rm -rf /sys/class/input/event91
    mkdir -p /sys/class/input/event91/device
    printf "1:3\n" > /sys/class/input/event91/dev
    printf "f/input/not-ours\n" > /sys/class/input/event91/device/phys
    printf "HostDevice\n" > /sys/class/input/event91/device/name'
sleep 0.8
podman exec -u 0 "$BK" sh -c '[ ! -e /dev/input/event91 ] && [ ! -L /dev/input/event91 ] && [ ! -e /dev/.oc-input/event91 ] && [ ! -L /dev/.oc-input/event91 ]' \
    || fail "event91 became visible for an untagged host device"
assert_eq "$(watch_create_count "$P_WATCH_OUT" event91)" "$before91" "reused number produced an IN_CREATE for a foreign device"
# The number becoming ours again is published afresh.
podman exec -u 0 "$BK" sh -c '
    rm -rf /sys/class/input/event91
    mkdir -p /sys/class/input/event91/device
    printf "1:3\n" > /sys/class/input/event91/dev
    printf "f/input@oc-console-5\n" > /sys/class/input/event91/device/phys
    printf "FakeEvent2\n" > /sys/class/input/event91/device/name'
for _ in $(seq 1 120); do
    [ "$(watch_create_count "$P_WATCH_OUT" event91)" -gt "$before91" ] && break
    sleep 0.05
done
[ "$(watch_create_count "$P_WATCH_OUT" event91)" = "$((before91 + 1))" ] || fail "restored pad did not produce exactly one new IN_CREATE"
line=$(watch_create_line "$P_WATCH_OUT" event91)
assert_eq "$line" "CREATE name=event91 type=char rdev=1:3" "restored pad did not open a character device"
pass "T14: an event number reused by another slot or a host device is never published, and becomes ours cleanly when restored"

# Failed verification leaves nothing visible in /dev/input or the hidden dir.
podman exec -u 0 "$BK" sh -c '
    : > /run/oc-host-dev/input/event92
    mount --bind /dev/null /run/oc-host-dev/input/event92
    mkdir -p /sys/class/input/event92/device
    printf "2:3\n" > /sys/class/input/event92/dev
    printf "f/input@oc-console-5\n" > /sys/class/input/event92/device/phys
    printf "BadDev\n" > /sys/class/input/event92/device/name'
sleep 0.8
podman exec -u 0 "$BK" sh -c '
    [ ! -e /dev/input/event92 ] && [ ! -L /dev/input/event92 ] &&
    [ ! -e /dev/.oc-input/event92 ] && [ ! -L /dev/.oc-input/event92 ] &&
    [ ! -e /run/oc-ctl/broker-stage/event92 ] && [ ! -L /run/oc-ctl/broker-stage/event92 ]
' || fail "failed verification left event92 visible or staged"
broker_log=$(podman exec -u 0 "$BK" cat /run/oc-ctl/broker.log 2>/dev/null || true)
assert_not_grep "$broker_log" '\[broker\] \+ /dev/input/event92' "broker published an event node that failed verification"
assert_eq "$(watch_create_count "$P_WATCH_OUT" event92)" "0" "failed verification produced an IN_CREATE"
assert_eq "$(watch_create_count "$N_WATCH_OUT" event92)" "0" "failed verification produced a nested IN_CREATE"
pass "T14: failed verification leaves no visible node, hidden mount or staged file"

# Stale entries seeded before broker start are gone; both directories are
# root-owned and not writable by the player.
podman exec -u 0 "$BK" sh -c '
    for p in /dev/input/event98 /dev/input/event99 /dev/.oc-input/event99; do
        if [ -e "$p" ] || [ -L "$p" ]; then exit 1; fi
    done
    [ "$(stat -c "%u:%g %a" /dev/input)" = "0:0 755" ] || exit 2
    [ "$(stat -c "%u:%g %a" /dev/.oc-input)" = "0:0 711" ] || exit 3
' || fail "broker did not clean stale symlink/target/placeholder or left directories writable"
pass "T14: broker cleans stale published symlink/target/placeholder and keeps /dev/input and /dev/.oc-input root-only"

# Player isolation: cannot create, replace or remove entries in either dir.
prof_out=$(prof_run_broker "$BK" '
    test -c /dev/input/event91 && echo event91=char
    [ "$(readlink /dev/input/event91)" = "/dev/.oc-input/event91" ] && echo event91=hidden-link
    if ( : > /dev/input/oc-probe ) 2>/dev/null; then echo input_writable; else echo input_denied; fi
    if ( : > /dev/.oc-input/oc-probe ) 2>/dev/null; then echo hidden_writable; else echo hidden_denied; fi
    if ln -sf /dev/null /dev/input/event91 2>/dev/null; then echo input_replaced; else echo input_replace_denied; fi
    if rm -f /dev/input/event91 2>/dev/null && [ ! -L /dev/input/event91 ]; then echo input_removed; else echo input_remove_denied; fi
    if rm -f /dev/.oc-input/event91 2>/dev/null && [ ! -e /dev/.oc-input/event91 ]; then echo hidden_removed; else echo hidden_remove_denied; fi
' 2>&1 || true)
assert_grep "$prof_out" '^event91=char$' "profile does not see event91 char device"
assert_grep "$prof_out" '^event91=hidden-link$' "profile does not follow event91 to the hidden mount"
assert_grep "$prof_out" '^input_denied$' "profile could create an entry in /dev/input"
assert_grep "$prof_out" '^hidden_denied$' "profile could create an entry in /dev/.oc-input"
assert_grep "$prof_out" '^input_replace_denied$' "profile could replace the event91 symlink"
assert_grep "$prof_out" '^input_remove_denied$' "profile could remove the event91 symlink"
assert_grep "$prof_out" '^hidden_remove_denied$' "profile could remove the hidden mount placeholder"
assert_not_grep "$prof_out" 'writable|removed|replaced' "profile modified broker directories"
pass "T14: session/profile uid 1000 cannot create, replace or remove entries in /dev/input or /dev/.oc-input"

podman exec -u 0 "$BK" pkill -f oc-test-inotify.py >/dev/null 2>&1 || true

# SIGTERM: launcher exits cleanly and releases the pad; supervisor restarts it.
OLD=$(launcher_pid "$E2E_C")
RDY=$(grep -c 'page: ready' "$E2E_LOG")
pad_reset "$E2E_C" /dev/input/event90
session_run "$E2E_C" sh -c "kill -TERM $OLD"
for _ in $(seq 1 60); do grep -q 'shutdown: complete (pad released)' "$E2E_LOG" && break; sleep 0.1; done
assert_grep "$(cat "$E2E_LOG")" 'shutdown: complete \(pad released\)' "SIGTERM did not shut the launcher down cleanly"
wait_launcher_new "$OLD" "$RDY"
wait_state 'screen=profiles connection=ok profile=- game=- pad=true' 80
pass "T6d launcher exits cleanly on SIGTERM, releases the pad, and the supervisor restarts it"

# Requested container stop with the real session+launcher exits 0 promptly.
timeout 30 podman stop -t 10 "$E2E_C" >/dev/null || fail "requested stop of launcher container failed or timed out"
assert_eq "$(podman inspect -f '{{.State.ExitCode}}' "$E2E_C")" "0" "launcher container stop must exit 0"
pass "T6d stop of the real session with the launcher exits 0 (first frame ${FIRST_FRAME_MS} ms, ${MEM_KB} kB RSS, ${CPU_PCT}% CPU while game front)"



# --- source client audio silence (S4/S8): root-owned pulse rule -----------
# Startup playback of Steam's own clients must never reach the captured sink
# (the stream) while games, child processes and the launcher stay audible.
# Synthetic pacat clients run inside the real profile namespace; commands
# execute the real product session's PipeWire/WirePlumber/pipewire-pulse and
# a null sink standing in for Sunshine's captured stereo sink.
AUDIO_STATE="$TMP/audio-state"
AUDIO_PROFILES="$TMP/audio-profiles"
AUDIO_LIB="$TMP/audio-library"
AUDIO_C="${PREFIX}-audio"
CONTAINERS+=("$AUDIO_C")
mkdir -p "$AUDIO_STATE/session/.config/pipewire/pipewire-pulse.conf.d" \
    "$AUDIO_STATE/session/.local/state/wireplumber" \
    "$AUDIO_PROFILES/a/home/.audio-test/bin" \
    "$AUDIO_PROFILES/a/home/.config/pipewire/pipewire-pulse.conf.d" \
    "$AUDIO_PROFILES/a/lib-upper" "$AUDIO_PROFILES/a/lib-work" \
    "$AUDIO_LIB/steamapps/common"
: > "$AUDIO_PROFILES/a/.steamapps-v2"
printf 'profile a\n' > "$AUDIO_PROFILES/a/home/IDENTITY"
# Session/profile HOME must not override the image's root-owned config: a
# HOME drop-in would otherwise silence every normal game stream.
for cfg in "$AUDIO_STATE/session/.config/pipewire/pipewire-pulse.conf.d/99-bad.conf" \
    "$AUDIO_PROFILES/a/home/.config/pipewire/pipewire-pulse.conf.d/99-bad.conf"; do
    cat > "$cfg" <<'EOF'
pulse.rules = [ { matches = [ { application.process.binary = "normalplayer" } ] actions = { update-props = { target.object = "oc-silenced" } } } ]
EOF
done
# Seed WirePlumber's stream restore target as if it had remembered another
# sink for Chromium; the rule must still win for steamwebhelper.
cat > "$AUDIO_STATE/session/.local/state/wireplumber/stream-properties" <<'EOF'
[stream-properties]
Output/Audio:application.name:Chromium={"channelVolumes":[1.000000, 1.000000], "mute":false, "volume":1.000000, "target":"sink-sunshine-stereo"}
EOF
python3 - "$AUDIO_PROFILES/a/home/.audio-test/tone.raw" <<'PYX'
import math, struct, sys
rate, amp = 48000, 12000
step = 2.0 * math.pi * 440.0 / rate
with open(sys.argv[1], "wb") as f:
    chunk = []
    for i in range(rate * 8):
        v = int(amp * math.sin(step * i))
        chunk.append(struct.pack("<hh", v, v))
        if len(chunk) >= 4096:
            f.write(b"".join(chunk)); chunk = []
    if chunk:
        f.write(b"".join(chunk))
PYX
chmod -R a+rX "$AUDIO_PROFILES/a/home"
podman run -d --name "$AUDIO_C" \
    --userns=keep-id --user 0 --security-opt no-new-privileges \
    --cap-add SYS_ADMIN --init --network=none \
    -e OC_CONSOLE=9 -e OC_PORT=29889 -e OC_NAME="Audio 9" \
    -e OC_SLOT_TAG=oc-console-9 -e OC_SLOT_GID=2019 -e OC_CONTRACT=5 -e WLR_RENDERER=pixman \
    -e TZ=Etc/GMT+5 \
    -v "$AUDIO_STATE:/var/lib/oc-slot" \
    -v "$AUDIO_PROFILES:/run/oc-profiles" \
    -v "$AUDIO_LIB/steamapps:/run/oc-library:ro" \
    -v "$HOSTDEV:/run/oc-host-dev:ro" \
    "$E2E_IMAGE" >/dev/null
wait_session "$AUDIO_C"
audio_profile_run() { # container args...
    local c=$1; shift
    podman exec -u 0 "$c" nsenter --mount=/run/oc-ctl/profile.mnt \
        --pid=/run/oc-ctl/profile.pidns -- \
        setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
        --bounding-set=-all --no-new-privs -- \
        env -i HOME=/home/player USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin \
        LANG=en_US.UTF-8 XDG_RUNTIME_DIR=/tmp/xdg-player WAYLAND_DISPLAY=wayland-0 DISPLAY=:0 \
        PULSE_SERVER=unix:/tmp/xdg-player/pulse/native "$@"
}
audio_launch_client() { # binary client-name stream-name
    local bin=$1 cname=$2 sname=$3
    podman exec -d -u 0 "$AUDIO_C" sh -c "exec nsenter --mount=/run/oc-ctl/profile.mnt \
        --pid=/run/oc-ctl/profile.pidns -- \
        setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all \
        --bounding-set=-all --no-new-privs -- \
        env -i HOME=/home/player USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin \
        LANG=en_US.UTF-8 XDG_RUNTIME_DIR=/tmp/xdg-player WAYLAND_DISPLAY=wayland-0 DISPLAY=:0 \
        PULSE_SERVER=unix:/tmp/xdg-player/pulse/native \
        timeout 8 /home/player/.audio-test/bin/$bin --raw --client-name=$cname --stream-name=$sname \
        --format=s16le --rate=48000 --channels=2 /home/player/.audio-test/tone.raw \
        >/dev/null 2>&1" >/dev/null
}
audio_stop_clients() {
    audio_profile_run "$AUDIO_C" sh -c 'pkill -f "^(timeout 8 )?/home/player/.audio-test/bin/" >/dev/null 2>&1 || true' \
        >/dev/null 2>&1 || true
    sleep 0.25
}
audio_record() { # out.raw seconds
    local out=$1 secs=${2:-1.2}
    session_run "$AUDIO_C" timeout "$secs" pacat --record --raw --format=s16le \
        --rate=48000 --channels=2 --latency-msec=20 --device="$AUDIO_MON" \
        > "$out" 2>/dev/null || true
}
audio_peak() { # raw file -> max abs sample
    python3 - "$1" <<'PYX'
import struct, sys
b = open(sys.argv[1], "rb").read()
if len(b) < 2:
    print(0); raise SystemExit
if len(b) % 2:
    b = b[:-1]
s = struct.unpack("<%dh" % (len(b) // 2), b)
print(max(abs(x) for x in s))
PYX
}
audio_stream_sink() { # binary -> sink name or '-'
    session_run "$AUDIO_C" sh -c 'pactl list sink-inputs' > "$TMP/audio-inputs.txt"
    session_run "$AUDIO_C" sh -c 'pactl list short sinks' > "$TMP/audio-sinks.txt"
    python3 - "$TMP/audio-inputs.txt" "$TMP/audio-sinks.txt" "$1" <<'PYX'
import re, sys
txt = open(sys.argv[1]).read().replace("\r", "")
sinks = {}
for line in open(sys.argv[2]):
    p = line.split()
    if len(p) >= 2:
        sinks[p[0]] = p[1]
target = sys.argv[3]
for block in re.split(r"Sink Input #", txt)[1:]:
    m = re.search(r"application\.process\.binary = (.*)", block)
    if not m or m.group(1).strip().strip('"') != target:
        continue
    s = re.search(r"\n\s*Sink: (\d+)", block)
    if s:
        print(sinks.get(s.group(1), "-"))
        raise SystemExit
print("-")
PYX
}
audio_wait_sink() { # binary
    local i s
    for i in $(seq 1 30); do
        s=$(audio_stream_sink "$1")
        if [ "$s" != "-" ]; then printf '%s' "$s"; return 0; fi
        sleep 0.1
    done
    printf '%s' "-"
}

# Copy synthetic pulse clients into the profile HOME (copies, so libpulse
# reports the copied file basename as application.process.binary).
podman exec -u 0 "$AUDIO_C" sh -euc '
    d=/run/oc-profiles/a/home/.audio-test/bin
    cp /usr/bin/pacat "$d/steamwebhelper"
    cp /usr/bin/pacat "$d/steam"
    cp /usr/bin/pacat "$d/normalplayer"
    cp /usr/bin/pacat "$d/chromiumgame"
    chown 1000:1000 "$d"/*
    chmod 0755 "$d"/*
'
run_ok "$AUDIO_C" oc-profile pick a
# The uncaptured target sink must not be the default even before Sunshine
# creates its capture sink.
a_idle_default=$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n')
[ "$a_idle_default" != "oc-silenced" ] || fail "uncaptured silence sink became the default sink"
# Stand in for Sunshine's captured virtual sink (created before capture in a
# phone session). It must be the default and must not be replaced by the
# uncaptured null sink.
audio_stub_mod=$(session_run "$AUDIO_C" sh -c 'pactl load-module module-null-sink sink_name=sink-sunshine-stereo sink_properties=device.description=Sunshine priority.session=1000' | tr -d '\r\n')
[ -n "$audio_stub_mod" ] || fail "could not create sink-sunshine-stereo stand-in"
AUDIO_DEFAULT=""
for _ in $(seq 1 100); do
    AUDIO_DEFAULT=$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n' || true)
    [ "$AUDIO_DEFAULT" = "sink-sunshine-stereo" ] && break
    sleep 0.1
done
assert_eq "$AUDIO_DEFAULT" "sink-sunshine-stereo" "audio stand-in sink is not the default"
AUDIO_MON="$AUDIO_DEFAULT.monitor"
audio_record "$TMP/audio-base.raw" 1.0
a_base_peak=$(audio_peak "$TMP/audio-base.raw")
[ "$a_base_peak" -lt 200 ] || fail "captured monitor baseline is not silent (peak $a_base_peak)"

# 1) Steam client binary with application.name Chromium: silent (also with a
# seeded WirePlumber restore target).
audio_launch_client steamwebhelper Chromium Playback
sleep 0.5
audio_record "$TMP/audio-muted1.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-muted1.raw")
[ "$a_peak" -lt 200 ] || fail "steamwebhelper playback audible in captured monitor (peak $a_peak; sink $(audio_wait_sink steamwebhelper))"
a_sink=$(audio_wait_sink steamwebhelper)
assert_eq "$a_sink" "oc-silenced" "steamwebhelper stream not routed to uncaptured sink"
audio_stop_clients

# 2) steam binary: silent.
audio_launch_client steam Steam Playback
sleep 0.5
audio_record "$TMP/audio-muted2.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-muted2.raw")
[ "$a_peak" -lt 200 ] || fail "steam playback audible in captured monitor (peak $a_peak)"
a_sink=$(audio_wait_sink steam)
assert_eq "$a_sink" "oc-silenced" "steam stream not routed to uncaptured sink"
audio_stop_clients
pass "source clients (steamwebhelper Chromium, steam) silent on uncaptured sink"

# 3) A normal binary and Chromium application.name with a normal binary stay
# audible on the default captured sink.
audio_launch_client normalplayer GameAudio Playback
sleep 0.5
a_sink=$(audio_wait_sink normalplayer)
assert_eq "$a_sink" "$AUDIO_DEFAULT" "normal client not on default sink"
audio_record "$TMP/audio-normal.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-normal.raw")
[ "$a_peak" -ge 1000 ] || fail "normal client silent in captured monitor (peak $a_peak)"
audio_stop_clients
audio_launch_client chromiumgame Chromium Playback
sleep 0.5
a_sink=$(audio_wait_sink chromiumgame)
assert_eq "$a_sink" "$AUDIO_DEFAULT" "Chromium-named game not on default sink"
audio_record "$TMP/audio-chromium.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-chromium.raw")
[ "$a_peak" -ge 1000 ] || fail "Chromium application.name with normal binary silent (peak $a_peak)"
audio_stop_clients
pass "games/child processes audible on the default sink (normal binary and Chromium application.name)"

# 4) Two muted streams at once, then a muted plus an audible stream.
audio_launch_client steamwebhelper Chromium Playback
audio_launch_client steam Steam Playback
sleep 0.5
assert_eq "$(audio_wait_sink steamwebhelper)" "oc-silenced" "concurrent steamwebhelper not muted"
assert_eq "$(audio_wait_sink steam)" "oc-silenced" "concurrent steam not muted"
audio_record "$TMP/audio-two-muted.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-two-muted.raw")
[ "$a_peak" -lt 200 ] || fail "two muted streams audible at once (peak $a_peak)"
audio_stop_clients
audio_launch_client steamwebhelper Chromium Playback
audio_launch_client normalplayer GameAudio Playback
sleep 0.5
assert_eq "$(audio_wait_sink steamwebhelper)" "oc-silenced" "mixed muted client not muted"
assert_eq "$(audio_wait_sink normalplayer)" "$AUDIO_DEFAULT" "mixed audible client not on default sink"
audio_record "$TMP/audio-mixed.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-mixed.raw")
[ "$a_peak" -ge 1000 ] || fail "audible stream silent beside a muted one (peak $a_peak)"
audio_stop_clients
pass "rule holds for two streams at once (two muted silent; muted + audible keeps signal)"

# 5) Default sink unchanged; after a WirePlumber restart routing and default
# still hold (with the seeded restore state reloaded).
assert_eq "$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n')" "$AUDIO_DEFAULT" "default sink changed during playback"
OLD_WP=$(session_run "$AUDIO_C" sh -c 'pgrep -x wireplumber | head -n1' | tr -d '\r\n')
[ -n "$OLD_WP" ] || fail "wireplumber not running in session"
session_run "$AUDIO_C" sh -c "kill -TERM $OLD_WP" || true
NEW_WP=""
for _ in $(seq 1 100); do
    NEW_WP=$(session_run "$AUDIO_C" sh -c 'pgrep -x wireplumber | head -n1' 2>/dev/null | tr -d '\r\n' || true)
    if [ -n "$NEW_WP" ] && [ "$NEW_WP" != "$OLD_WP" ]; then break; fi
    sleep 0.1
done
[ -n "$NEW_WP" ] && [ "$NEW_WP" != "$OLD_WP" ] || fail "wireplumber did not restart"
sleep 0.8
assert_eq "$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n')" "$AUDIO_DEFAULT" "default sink changed after wireplumber restart"
audio_launch_client steamwebhelper Chromium Playback
sleep 0.5
audio_record "$TMP/audio-after-wp.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-after-wp.raw")
[ "$a_peak" -lt 200 ] || fail "steamwebhelper audible after wireplumber restart (peak $a_peak)"
assert_eq "$(audio_wait_sink steamwebhelper)" "oc-silenced" "steamwebhelper not muted after wireplumber restart"
audio_stop_clients
audio_launch_client normalplayer GameAudio Playback
sleep 0.5
audio_record "$TMP/audio-after-wp-normal.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-after-wp-normal.raw")
[ "$a_peak" -ge 1000 ] || fail "normal stream silent after wireplumber restart (peak $a_peak)"
audio_stop_clients
# Sunshine adding/removing another sink while a muted stream plays must not
# move the stream or change the default.
a_sur_mod=$(session_run "$AUDIO_C" sh -c 'pactl load-module module-null-sink sink_name=sink-sunshine-surround51 sink_properties=device.description=SunshineSurround priority.session=1000' | tr -d '\r\n')
[ -n "$a_sur_mod" ] || fail "could not create Sunshine surround stand-in"
audio_launch_client steamwebhelper Chromium Playback
sleep 0.5
assert_eq "$(audio_wait_sink steamwebhelper)" "oc-silenced" "steamwebhelper moved when Sunshine added a sink"
audio_record "$TMP/audio-surround.raw" 1.2
a_peak=$(audio_peak "$TMP/audio-surround.raw")
[ "$a_peak" -lt 200 ] || fail "steamwebhelper audible with Sunshine surround sink (peak $a_peak)"
session_run "$AUDIO_C" sh -c "pactl unload-module $a_sur_mod" || true
audio_stop_clients
sleep 0.3
assert_eq "$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n')" "$AUDIO_DEFAULT" "default sink changed after Sunshine surround sink changes"
# Removing Sunshine's stereo sink must fall back to the safe fallback sink,
# never to oc-silenced; recreating it restores the captured sink as default.
session_run "$AUDIO_C" sh -c "pactl unload-module $audio_stub_mod" || true
sleep 0.5
a_no_capture_default=$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n')
[ "$a_no_capture_default" != "oc-silenced" ] || fail "oc-silenced became default after Sunshine stereo sink removal"
audio_stub_mod=$(session_run "$AUDIO_C" sh -c 'pactl load-module module-null-sink sink_name=sink-sunshine-stereo sink_properties=device.description=Sunshine priority.session=1000' | tr -d '\r\n')
[ -n "$audio_stub_mod" ] || fail "could not recreate sink-sunshine-stereo stand-in"
for _ in $(seq 1 100); do
    a_stereo_back=$(session_run "$AUDIO_C" sh -c 'pactl get-default-sink' | tr -d '\r\n' || true)
    [ "$a_stereo_back" = "$AUDIO_DEFAULT" ] && break
    sleep 0.1
done
assert_eq "$a_stereo_back" "$AUDIO_DEFAULT" "default sink not restored after Sunshine stereo sink recreated"
pass "default sink unchanged and audio rule holds after WirePlumber restart and Sunshine sink changes"

# Root-owned read-only audio config loaded explicitly with -c.
a_cfg_meta=$(podman exec -u 0 "$AUDIO_C" stat -c '%u:%g %a' \
    /usr/local/lib/oc-session/audio \
    /usr/local/lib/oc-session/audio/pipewire-pulse.conf | tr '\n' ' ')
assert_grep "$a_cfg_meta" '0:0 555 .*0:0 444' "audio config is not root-owned read-only: $a_cfg_meta"
a_write_rc=0
podman exec -u 1000 "$AUDIO_C" sh -c ': > /usr/local/lib/oc-session/audio/x' >/dev/null 2>&1 || a_write_rc=$?
[ "$a_write_rc" != 0 ] || fail "uid 1000 could write the audio config directory"
a_cfg=$(podman exec -u 0 "$AUDIO_C" cat /usr/local/lib/oc-session/audio/pipewire-pulse.conf)
assert_grep "$a_cfg" 'application.process.binary = "steamwebhelper"' "generated audio config misses steamwebhelper"
assert_grep "$a_cfg" 'application.process.binary = "steam"' "generated audio config misses steam"
a_pp_cmd=$(podman exec -u 0 "$AUDIO_C" sh -c 'p=$(pgrep -x pipewire-pulse | head -n1); tr "\0" " " < /proc/$p/cmdline' 2>/dev/null || true)
assert_grep "$a_pp_cmd" 'pipewire-pulse -c /usr/local/lib/oc-session/audio/pipewire-pulse.conf' \
    "pipewire-pulse did not load the root-owned config with -c: $a_pp_cmd"
pass "audio: root-owned read-only config loaded with -c (session/profile HOME configs ignored)"



# --- pointer hiding (L96, S4/S12): compositor HideCursor + idle ------------
# A separate throwaway real-session container proves the pointer is not drawn
# at start or over the launcher/X11/Wayland windows, comes back on virtual
# mouse motion and hides after the idle delay, never returns on window/focus
# changes, and a locked-pointer client keeps receiving relative motion while
# drawing its own pointer. Captures use grim -c (wlr-screencopy with cursor,
# the same protocol Sunshine captures through).
CUR_STATE="$TMP/cursor-state"
CUR_PROFILES="$TMP/cursor-profiles"
CUR_LIB="$TMP/cursor-library"
CUR_C="${PREFIX}-cursor"
mkdir -p "$CUR_STATE" "$CUR_LIB/steamapps/common" "$SHOTS"
for p in a b; do
    mkdir -p "$CUR_PROFILES/$p/home" "$CUR_PROFILES/$p/lib-upper" "$CUR_PROFILES/$p/lib-work"
    : > "$CUR_PROFILES/$p/.steamapps-v2"
done
cursor_shot() { # name
    session_run "$CUR_C" grim -c - > "$SHOTS/$1.png" || fail "grim -c failed for cursor/$1"
}
cursor_ptr() { # command
    session_run "$CUR_C" sh -c "printf '%s\\n' '$1' > /run/oc-session/run/ptr.fifo"
}
cursor_bg() { # shell-command
    podman exec -d -u 0 "$CUR_C" sh -c "exec nsenter --mount=/run/oc-ctl/session.mnt --pid=/run/oc-ctl/session.pidns -- setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs -- env -i HOME=/var/lib/oc-slot USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin LANG=en_US.UTF-8 XDG_RUNTIME_DIR=/run/oc-session/run WAYLAND_DISPLAY=wayland-0 DISPLAY=:0 $1" >/dev/null
}
cursor_wait_grep() { # file regex ticks
    local f=$1 pat=$2 ticks=${3:-100} i
    for i in $(seq 1 "$ticks"); do
        [ -f "$f" ] && grep -qE -- "$pat" "$f" 2>/dev/null && return 0
        sleep 0.1
    done
    return 1
}
pngdiff() { python3 "$DIR/test/pngdiff.py" "$@"; }
CONTAINERS+=("$CUR_C")
podman run -d --name "$CUR_C" \
    --userns=keep-id --user 0 --security-opt no-new-privileges \
    --cap-add SYS_ADMIN --init --network=none \
    -e OC_CONSOLE=8 -e OC_PORT=29689 -e OC_NAME="Cursor" \
    -e OC_SLOT_TAG=oc-console-8 -e OC_SLOT_GID=2018 -e OC_CONTRACT=5 -e WLR_RENDERER=pixman \
    -e TZ=Etc/GMT+5 \
    -v "$CUR_STATE:/var/lib/oc-slot" \
    -v "$CUR_PROFILES:/run/oc-profiles" \
    -v "$CUR_LIB/steamapps:/run/oc-library:ro" \
    -v "$HOSTDEV:/run/oc-host-dev:ro" \
    -v "$E2E_API_DIR:/run/oc-api:ro" \
    "$E2E_IMAGE" >/dev/null
wait_session "$CUR_C"
CUR_LOG="$CUR_STATE/session/logs/launcher.log"
cursor_wait_grep "$CUR_LOG" 'page: ready' 150 || fail "cursor: launcher page not ready"
sleep 0.6
cursor_shot cursor-start
session_run "$CUR_C" sh -c 'rm -f /run/oc-session/run/ptr.fifo; mkfifo /run/oc-session/run/ptr.fifo'
cursor_bg 'sh -c "exec 3<>/run/oc-session/run/ptr.fifo; exec /usr/local/bin/oc-testpointer <&3 >/var/lib/oc-slot/ptr.log 2>&1"'
CUR_PTRLOG="$CUR_STATE/session/ptr.log"
cursor_wait_grep "$CUR_PTRLOG" '^ready$' 100 || fail "cursor: virtual pointer did not start"
# Over the launcher: hidden at start, shown on motion, hidden after delay.
cursor_ptr "move 960 540"
sleep 0.3
cursor_shot cursor-launcher-visible
sleep 3.8
cursor_shot cursor-launcher-hidden
[ "$(pngdiff diff "$SHOTS/cursor-launcher-visible.png" "$SHOTS/cursor-launcher-hidden.png" 960 540 40)" -ge 100 ] \
    || fail "cursor: launcher did not hide after delay"
[ "$(pngdiff diff "$SHOTS/cursor-start.png" "$SHOTS/cursor-launcher-hidden.png" 104 111 30)" -le 10 ] \
    || fail "cursor: pointer was drawn at session start"
pass "cursor: hidden at start and over the launcher; shown on virtual mouse motion and hidden again after idle"

# The launcher hiding itself (attention/source view) and showing itself again
# must not bring the pointer back (Z1 hide/show with the pointer feature).
api_ctl "$E2E_CTL" '{"cmd":"reset"}' >/dev/null
api_set running_delay 20
pad_reset "$CUR_C" /dev/input/event90
pad_key "$CUR_C" /dev/input/event90 304
cursor_wait_grep "$CUR_LOG" 'state: screen=games .*profile=a' 120 || fail "cursor: profile pick did not reach games"
pad_key "$CUR_C" /dev/input/event90 304
cursor_wait_grep "$CUR_LOG" 'state: screen=opening_game .*game=opening' 120 || fail "cursor: launch did not reach opening"
cursor_ptr "move 40 40"
sleep 0.3
sleep 3.8
cursor_shot cursor-before-hide
cursor_bg '/usr/local/bin/oc-testwin --title ZSrc --app-id zsrc --color 0x334455 --log /var/lib/oc-slot/zsrc.log'
cursor_wait_grep "$CUR_STATE/session/zsrc.log" 'event=shown' 100 || fail "cursor: source window did not show"
api_ctl "$E2E_CTL" '{"cmd":"attention","value":true}' >/dev/null
cursor_wait_grep "$CUR_LOG" 'window: hide' 80 || fail "cursor: launcher did not hide on attention"
sleep 0.4
cursor_shot cursor-launcher-hidden2
[ "$(pngdiff solid "$SHOTS/cursor-launcher-hidden2.png" 600 500 30 0x33 0x44 0x55)" -eq 0 ] \
    || fail "cursor: source window not visible after the launcher hid"
SHOW_BEFORE=$(grep -c 'window: show fullscreen' "$CUR_LOG" || true)
api_ctl "$E2E_CTL" '{"cmd":"attention","value":false}' >/dev/null
for _ in $(seq 1 80); do
    [ "$(grep -c 'window: show fullscreen' "$CUR_LOG" || true)" -gt "$SHOW_BEFORE" ] && break
    sleep 0.1
done
[ "$(grep -c 'window: show fullscreen' "$CUR_LOG" || true)" -gt "$SHOW_BEFORE" ] || fail "cursor: launcher did not show again after attention"
sleep 0.4
cursor_shot cursor-after-show
sleep 3.8
cursor_shot cursor-after-show-hidden
[ "$(pngdiff diff "$SHOTS/cursor-after-show.png" "$SHOTS/cursor-after-show-hidden.png" 40 40 30)" -le 10 ] \
    || fail "cursor: launcher hide/show brought the pointer back"
cursor_ptr "move 40 40"
sleep 0.3
cursor_shot cursor-after-show-visible
[ "$(pngdiff diff "$SHOTS/cursor-after-show-visible.png" "$SHOTS/cursor-after-show-hidden.png" 40 40 30)" -ge 100 ] \
    || fail "cursor: pointer did not show on motion after launcher hide/show"
pass "cursor: pointer stays hidden when the launcher hides and shows itself"
session_run "$CUR_C" sh -c 'p=$(pgrep -f "^/usr/local/bin/oc-testwin --title ZSrc" | head -n1 || true); [ -n "$p" ] && kill -TERM "$p"'
api_ctl "$E2E_CTL" '{"cmd":"reset"}' >/dev/null
api_set running_delay 1.5
sleep 0.3

# Stop the launcher supervisor so the synthetic windows own the front.
session_run "$CUR_C" sh -c 'lp=$(pgrep -f "^/usr/local/bin/open-console-launcher$" | head -n1 || true); if [ -n "$lp" ]; then sp=$(awk "/^PPid:/{print \$2}" /proc/$lp/status); kill -TERM "$sp" 2>/dev/null || true; sleep 0.2; kill -KILL "$lp" 2>/dev/null || true; fi'
sleep 0.3
cursor_bg '/usr/local/bin/oc-testwin --title X11Probe --app-id x11probe --color 0x15241e --log /var/lib/oc-slot/x11.log'
cursor_wait_grep "$CUR_STATE/session/x11.log" 'event=shown' 100 || fail "cursor: X11 window did not show"
sleep 0.3
cursor_shot cursor-x11-idle
cursor_ptr "move 600 500"
sleep 0.3
cursor_shot cursor-x11-visible
sleep 3.8
cursor_shot cursor-x11-hidden
[ "$(pngdiff diff "$SHOTS/cursor-x11-visible.png" "$SHOTS/cursor-x11-hidden.png" 600 500 40)" -ge 100 ] \
    || fail "cursor: X11 window did not hide after delay"
[ "$(pngdiff solid "$SHOTS/cursor-x11-hidden.png" 600 500 30 0x15 0x24 0x1e)" -eq 0 ] \
    || fail "cursor: X11 window still has a pointer after hide delay"
[ "$(pngdiff whole "$SHOTS/cursor-x11-idle.png" "$SHOTS/cursor-x11-hidden.png")" -le 20 ] \
    || fail "cursor: X11 window focus brought the pointer back"
pass "cursor: hidden over an X11 window, shown on motion, hidden again after idle"

cursor_bg '/usr/local/bin/oc-testwayland --title WLProbe --app-id wlprobe --color 0x2a3a4a --fullscreen --log /var/lib/oc-slot/wl1.log'
cursor_wait_grep "$CUR_STATE/session/wl1.log" 'event=shown' 100 || fail "cursor: Wayland window did not show"
cursor_wait_grep "$CUR_STATE/session/wl1.log" 'event=focus-in' 100 || fail "cursor: Wayland window did not get focus"
sleep 0.2
cursor_shot cursor-wayland-idle
[ "$(pngdiff solid "$SHOTS/cursor-wayland-idle.png" 600 500 30 0x2a 0x3a 0x4a)" -eq 0 ] \
    || fail "cursor: Wayland window focus brought the pointer back"
cursor_ptr "move 900 600"
sleep 0.3
cursor_shot cursor-wayland-visible
sleep 3.8
cursor_shot cursor-wayland-hidden
[ "$(pngdiff diff "$SHOTS/cursor-wayland-visible.png" "$SHOTS/cursor-wayland-hidden.png" 900 600 40)" -ge 100 ] \
    || fail "cursor: Wayland window did not hide after delay"
[ "$(pngdiff solid "$SHOTS/cursor-wayland-hidden.png" 900 600 30 0x2a 0x3a 0x4a)" -eq 0 ] \
    || fail "cursor: Wayland window still has a pointer after hide delay"
assert_not_grep "$(cat "$CUR_STATE/session/wl1.log")" 'event=key' "cursor: the hide keybind leaked a key to a client"
# Window open/close/focus changes must not bring the pointer back by itself.
cursor_bg '/usr/local/bin/oc-testwayland --title WL2 --app-id wl2 --color 0x3c4a5e --fullscreen --log /var/lib/oc-slot/wl2.log'
cursor_wait_grep "$CUR_STATE/session/wl2.log" 'event=focus-in' 100 || fail "cursor: second Wayland window did not get focus"
sleep 0.2
cursor_shot cursor-focus-new
[ "$(pngdiff solid "$SHOTS/cursor-focus-new.png" 900 600 30 0x3c 0x4a 0x5e)" -eq 0 ] \
    || fail "cursor: opening a focused window brought the pointer back"
cursor_wait_grep "$CUR_STATE/session/wl1.log" 'event=focus-out' 50 || fail "cursor: first Wayland window did not lose focus"
session_run "$CUR_C" sh -c 'p=$(pgrep -f "^/usr/local/bin/oc-testwayland --title WL2" | head -n1 || true); [ -n "$p" ] && kill -TERM "$p"'
sleep 0.4
cursor_shot cursor-focus-back-wayland
[ "$(pngdiff solid "$SHOTS/cursor-focus-back-wayland.png" 900 600 30 0x2a 0x3a 0x4a)" -eq 0 ] \
    || fail "cursor: closing a window brought the pointer back"
session_run "$CUR_C" sh -c 'p=$(pgrep -f "^/usr/local/bin/oc-testwayland --title WLProbe" | head -n1 || true); [ -n "$p" ] && kill -TERM "$p"'
sleep 0.4
cursor_shot cursor-focus-back-x11
[ "$(pngdiff solid "$SHOTS/cursor-focus-back-x11.png" 900 600 30 0x15 0x24 0x1e)" -eq 0 ] \
    || fail "cursor: returning focus to X11 brought the pointer back"
pass "cursor: hidden over a Wayland window; window open/close and focus changes never bring it back"

cursor_bg '/usr/local/bin/oc-testwayland --title Locked --app-id locked --color 0x1e2a36 --fullscreen --lock-pointer --log /var/lib/oc-slot/lock.log'
cursor_wait_grep "$CUR_STATE/session/lock.log" 'event=shown' 100 || fail "cursor: lock window did not show"
cursor_ptr "move 960 540"
sleep 0.4
cursor_wait_grep "$CUR_STATE/session/lock.log" 'event=lock-active' 100 || fail "cursor: pointer lock did not activate"
sleep 3.8
cursor_shot cursor-lock-hidden
[ "$(pngdiff solid "$SHOTS/cursor-lock-hidden.png" 960 540 30 0x1e 0x2a 0x36)" -eq 0 ] \
    || fail "cursor: system cursor still drawn over locked client after idle"
[ "$(pngdiff solid "$SHOTS/cursor-lock-hidden.png" 100 100 1 255 224 138)" -eq 0 ] \
    || fail "cursor: locked client own pointer marker missing"
cursor_ptr "motion 40 25"
sleep 0.4
cursor_wait_grep "$CUR_STATE/session/lock.log" 'event=relative dx=40\.000 dy=25\.000' 100 \
    || fail "cursor: locked client did not receive relative motion unchanged"
sleep 3.8
cursor_shot cursor-lock-after-motion
[ "$(pngdiff solid "$SHOTS/cursor-lock-after-motion.png" 960 540 30 0x1e 0x2a 0x36)" -eq 0 ] \
    || fail "cursor: system cursor not hidden after lock motion delay"
[ "$(pngdiff solid "$SHOTS/cursor-lock-after-motion.png" 140 125 1 255 224 138)" -eq 0 ] \
    || fail "cursor: locked client own pointer did not move with relative motion"
[ "$(pngdiff solid "$SHOTS/cursor-lock-after-motion.png" 100 100 1 0x1e 0x2a 0x36)" -eq 0 ] \
    || fail "cursor: old locked client own pointer marker remained"
pass "cursor: locked-pointer client receives relative motion unchanged and draws its own pointer while the system cursor hides"

# --- T9: hand-added local games (source local, Proton outside Steam) -------
T9_STATE="$TMP/state-t9"
T9_GAMES="$TMP/local-games"
T9_API_DIR="$TMP/t9-api"
T9_API_LOG="$TMP/t9-api.log"
mkdir -p "$T9_STATE" "$T9_GAMES/demo" "$T9_API_DIR"
chmod 0755 "$T9_API_DIR"
: > "$T9_API_LOG"
python3 "$TMP/game-api.py" "$T9_API_DIR/ocd.sock" "$T9_API_LOG" >/dev/null 2>&1 &
T9_API_PID=$!
EXTRA_PIDS+=("$T9_API_PID")
for _ in $(seq 1 80); do [ -S "$T9_API_DIR/ocd.sock" ] && break; sleep 0.05; done
[ -S "$T9_API_DIR/ocd.sock" ] || fail "T9 game API test server did not start"
printf 'fake windows game\n' > "$T9_GAMES/demo/Fake Game.exe"
printf 'data\n' > "$T9_GAMES/demo/GameData.bin"
printf '%s\0' runner proton proton GE-Proton11-14 exe "Fake Game.exe" arg --windowed \
    > "$LOCAL_META/demo"
# T9b fixture games and one badly named compatibility tool that must be skipped.
mkdir -p "$COMPAT_TOOLS/Bad:Tool"
printf '%s\n' '"manifest"' '{' '"require_tool_appid" "4183110"' '}' \
    > "$COMPAT_TOOLS/Bad:Tool/toolmanifest.vdf"
mkdir -p "$T9_GAMES/startexe" "$T9_GAMES/helpers" "$T9_GAMES/conhost" "$T9_GAMES/biglog"
: > "$T9_GAMES/startexe/start.exe"
: > "$T9_GAMES/helpers/helper.exe"
: > "$T9_GAMES/conhost/console.exe"
: > "$T9_GAMES/biglog/big.exe"
printf '%s\0' runner proton proton GE-Proton11-14 exe "start.exe" > "$LOCAL_META/startexe"
printf '%s\0' runner proton proton GE-Proton11-14 exe "helper.exe" > "$LOCAL_META/helpers"
printf '%s\0' runner proton proton GE-Proton11-14 exe "console.exe" no_conhost 1 > "$LOCAL_META/conhost"
printf '%s\0' runner proton proton GE-Proton11-14 exe "big.exe" > "$LOCAL_META/biglog"
T9_PC_BEFORE=$(cd "$T9_GAMES/demo" && find . -type f -exec sha256sum {} + | sort)

t9_write_script() {
    cat > "$HOME_A/.oc-test/local-game-script"
    chmod 0755 "$HOME_A/.oc-test/local-game-script"
}
rm -rf "$HOME_A/.oc-test"
mkdir -p "$HOME_A/.oc-test"
t9_write_script <<'GCMD'
#!/bin/bash
printf 'game wrote\n' > GameFile.txt
mkdir -p "$STEAM_COMPAT_DATA_PATH/pfx"
printf 'prefix wrote\n' > "$STEAM_COMPAT_DATA_PATH/pfx/save.dat"
trap 'exit 0' TERM
sleep 300 &
wait $!
GCMD
C9="${PREFIX}-t9"
start_console "$C9" "$T9_STATE" "$PROFILES" "$LIB" "$HOSTDEV" 8 29789 "$T9_API_DIR" "$T9_GAMES"
rm -f "$HOME_A/fake-steam.log"
run_ok "$C9" oc-profile pick a
[ ! -e "$HOME_A/fake-steam.log" ] || [ ! -s "$HOME_A/fake-steam.log" ] \
    || fail "T9: pick started Steam (prepare still exists)"
if podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T9: Steam is running after pick"
fi

# A local game runs with no Steam client at all (no prepare).
run_ok "$C9" oc-profile launch local demo
assert_grep "$LAST_OUT" 'launch started by source local' "T9: local launch did not report started"
wait_game_state "$C9" local demo running 120
sleep 0.5
assert_eq "$(cat "$HOME_A/.oc-test/local-runtime.log" 2>/dev/null | tail -n1)" \
    "runtime --verb=run -- /compat-tools/GE-Proton11-14/proton run /games/demo/Fake Game.exe --windowed" \
    "T9: runtime/proton/exe/args invocation"
assert_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" '^uid=1000$' "T9: proton not running as profile uid"
assert_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" '^DATA=/local-games/demo/compatdata$' "T9: wrong prefix path"
assert_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" '^MOUNTS=/games:/local-games:/library:/compat-tools$' "T9: missing pressure-vessel mounts"
assert_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" '^INSTALL=/games/demo$' "T9: wrong install path"
assert_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" '^args --windowed$' "T9: game arguments missing"
assert_not_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" 'conhost.exe=d' \
    "T9b: conhost override must be opt-in, not default"
assert_eq "$(grep -c 'invoke -gamepadui' "$HOME_A/fake-steam.log" 2>/dev/null || echo 0)" "0" "T9: local game launch started Steam"
if podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T9: Steam is running while a local game runs"
fi
assert_grep "$(cat "$PROFILES/a/lib-upper/local/demo/game/GameFile.txt")" '^game wrote$' "T9: game folder write not in profile layer"
assert_grep "$(cat "$PROFILES/a/lib-upper/local/demo/compatdata/pfx/save.dat")" '^prefix wrote$' "T9: prefix write not in profile layer"
[ ! -e "$T9_GAMES/demo/GameFile.txt" ] || fail "T9: game folder write reached the PC folder"
podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[w]inedevice.exe"' \
    || fail "T9: fake Wine helper did not start"
run_ok "$C9" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T9: closing local game outcome"
wait_game_absent "$C9" 80
assert_not_grep "$(cat "$HOME_A/fake-steam.log" 2>/dev/null || true)" 'invoke -shutdown' "T9: closing local game shut Steam down"
assert_eq "$(grep -c 'invoke -gamepadui' "$HOME_A/fake-steam.log" 2>/dev/null || echo 0)" "0" "T9: closing local game started Steam"
podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[w]inedevice.exe"' \
    || fail "T9: Wine helper did not outlive the game (invalid test)"
pass "T9 local game runs through Proton/SLR outside Steam with no client; writes stay in the profile layer and a lingering Wine helper does not keep it running"

# Local -> Steam -> local: each source lives only while its game lives.
touch "$HOME_A/.oc-test-game"
cat > "$HOME_A/.oc-test-game-cmd" <<'GCMD'
#!/bin/bash
exec sleep 300
GCMD
chmod 0755 "$HOME_A/.oc-test-game-cmd"
run_ok "$C9" oc-profile launch steam 100
wait_game_state "$C9" steam 100 running 120
assert_eq "$(grep -c '^invoke -gamepadui steam://rungameid/100$' "$HOME_A/fake-steam.log")" "1" "T9: Steam game did not start cold with the URL"
run_ok "$C9" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T9: close Steam game outcome"
wait_game_absent "$C9" 80
assert_eq "$(grep -c '^invoke -shutdown$' "$HOME_A/fake-steam.log")" "1" "T9: closing Steam game did not close its client"
if podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T9: closing Steam game left the client running"
fi
run_ok "$C9" oc-profile launch local demo
wait_game_state "$C9" local demo running 120
assert_eq "$(grep -c '^invoke -gamepadui' "$HOME_A/fake-steam.log")" "1" "T9: local game after Steam started Steam again"
assert_eq "$(grep -c '^invoke -shutdown$' "$HOME_A/fake-steam.log")" "1" "T9: local game after Steam shut Steam down"
run_ok "$C9" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T9: close second local game outcome"
wait_game_absent "$C9" 80
if podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[s]team -gamepadui"'; then
    fail "T9: local game after Steam left Steam running"
fi
pass "T9 local then Steam then local: each client lives only while its game lives"

# The game's own exit ends it while the helper lingers; profile B stays apart.
t9_write_script <<'GCMD'
#!/bin/bash
printf 'game b\n' > GameFile.txt
mkdir -p "$STEAM_COMPAT_DATA_PATH/pfx"
printf 'prefix b\n' > "$STEAM_COMPAT_DATA_PATH/pfx/save.dat"
sleep 2
exit 0
GCMD
run_ok "$C9" oc-profile launch local demo
wait_game_state "$C9" local demo running 120
wait_game_absent "$C9" 120
assert_grep "$(cat "$PROFILES/a/lib-upper/local/demo/game/GameFile.txt")" '^game b$' "T9: profile A game write after second launch"
run_ok "$C9" oc-profile stop --timeout 5
run_ok "$C9" oc-profile pick b
assert_eq "$([ -e "$PROFILES/b/lib-upper/local/demo/compatdata/pfx/save.dat" ] && echo yes || echo no)" "no" \
    "T9: fresh profile B already has a local prefix"
mkdir -p "$PROFILES/b/home/.oc-test"
cat > "$PROFILES/b/home/.oc-test/local-game-script" <<'GCMD'
#!/bin/bash
printf 'game in b\n' > GameFile.txt
mkdir -p "$STEAM_COMPAT_DATA_PATH/pfx"
printf 'prefix in b\n' > "$STEAM_COMPAT_DATA_PATH/pfx/save.dat"
sleep 300
GCMD
chmod 0755 "$PROFILES/b/home/.oc-test/local-game-script"
run_ok "$C9" oc-profile launch local demo
wait_game_state "$C9" local demo running 120
sleep 0.5
assert_grep "$(cat "$PROFILES/b/lib-upper/local/demo/game/GameFile.txt")" '^game in b$' "T9: profile B game write not isolated"
assert_grep "$(cat "$PROFILES/b/lib-upper/local/demo/compatdata/pfx/save.dat")" '^prefix in b$' "T9: profile B prefix not isolated"
assert_grep "$(cat "$PROFILES/a/lib-upper/local/demo/compatdata/pfx/save.dat")" '^prefix b$' "T9: profile A prefix changed by B"
run_ok "$C9" oc-profile close-game --timeout 2
assert_grep "$LAST_OUT" '^outcome=closed$' "T9: close profile B local game"
wait_game_absent "$C9" 80
T9_PC_AFTER=$(cd "$T9_GAMES/demo" && find . -type f -exec sha256sum {} + | sort)
assert_eq "$T9_PC_AFTER" "$T9_PC_BEFORE" "T9: PC game folder changed"
pass "T9 game exit ends while a Wine helper remains; profiles have separate per-game layers and the PC folder stays read-only"

run_ok "$C9" oc-profile stop --timeout 5
run_ok "$C9" oc-profile pick a

# Closing asks once, waits, then forces a TERM-ignoring game and its child.
rm -f "$HOME_A/.oc-test/local-close-events"
t9_write_script <<'GCMD'
#!/bin/bash
trap 'printf "term-ignored\n" >> "$HOME/.oc-test/local-close-events"' TERM
( exec -a 'Z:\games\demo\Child Game.exe' bash -c 'trap "" TERM; while :; do sleep 0.2; done' ) &
while :; do sleep 0.2; done
GCMD
run_ok "$C9" oc-profile launch local demo
wait_game_state "$C9" local demo running 120
podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[C]hild Game.exe"' \
    || fail "T9: forked game child did not appear"
t0=$(date +%s)
run_ok "$C9" oc-profile close-game --timeout 1
t1=$(date +%s)
assert_grep "$LAST_OUT" '^outcome=closed$' "T9: forcing close outcome"
[ $((t1 - t0)) -ge 1 ] || fail "T9: close did not wait before forcing (${t0}-${t1}s)"
wait_game_absent "$C9" 80
assert_grep "$(cat "$HOME_A/.oc-test/local-close-events")" 'term-ignored' "T9: close did not ask TERM first"
if podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[C]hild Game.exe"'; then
    fail "T9: game child survived forced close"
fi
pass "T9 closing asks, waits and forces a TERM-ignoring local game and its child"

# Failure to start reports the existing failed outcome.
touch "$HOME_A/.oc-test/local-fail"
run_ok "$C9" oc-profile launch local demo
wait_game_absent "$C9" 100
for _ in $(seq 1 100); do
    grep -q '"state":"ended","source":"local","id":"demo","reason":"failed"' "$T9_API_LOG" && break
    sleep 0.1
done
assert_grep "$(cat "$T9_API_LOG")" '"state":"ended","source":"local","id":"demo","reason":"failed"' \
    "T9: failed local start was not reported as failed"
assert_grep "$(cat "$T9_API_LOG")" 'the game could not be opened' \
    "T9: failed local start message missing"
rm -f "$HOME_A/.oc-test/local-fail"
pass "T9 failure to start is reported with the existing failed outcome"

# --- T9b: independent-check blockers ---------------------------------------
# B3: configured executable named like a Wine helper still counts and ends.
t9_write_script <<'GCMD'
#!/bin/bash
sleep 2
exit 0
GCMD
rm -f "$HOME_A/.oc-test/local-proton.log"
run_ok "$C9" oc-profile launch local startexe
assert_grep "$LAST_OUT" 'launch started by source local' "T9b B3: launch startexe"
wait_game_state "$C9" local startexe running 120
wait_game_absent "$C9" 120
pass "T9b B3: configured start.exe is the game, not a Wine helper, and ends cleanly"

# B3/B7: a full-path Windows helper (rundll32.exe) must not keep the game open.
t9_write_script <<'GCMD'
#!/bin/bash
( exec -a 'C:\windows\system32\rundll32.exe' sleep 30 ) &
sleep 2
exit 0
GCMD
rm -f "$HOME_A/.oc-test/local-proton.log"
run_ok "$C9" oc-profile launch local helpers
wait_game_state "$C9" local helpers running 120
wait_game_absent "$C9" 120
podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -qF "C:\\windows\\system32\\rundll32.exe"' \
    || fail "T9b B7: fake rundll32 helper did not outlive the game (invalid test)"
pass "T9b B7: full-path rundll32.exe is a Wine helper and does not keep the game running"

# B5: a detached unrelated profile process must not keep a failed opening alive.
before_failed=$(grep -c '"reason":"failed"' "$T9_API_LOG" || true)
touch "$HOME_A/.oc-test/local-detach"
run_ok "$C9" oc-profile launch local demo
wait_game_absent "$C9" 120
for _ in $(seq 1 100); do
    now_failed=$(grep -c '"reason":"failed"' "$T9_API_LOG" || true)
    [ "$now_failed" -gt "$before_failed" ] && break
    sleep 0.1
done
[ "$(grep -c '"reason":"failed"' "$T9_API_LOG" || true)" -gt "$before_failed" ] \
    || fail "T9b B5: failed opening was hidden by an unrelated profile process"
rm -f "$HOME_A/.oc-test/local-detach"
pass "T9b B5: opening failure ignores a newer detached unrelated profile process"

# B6: --no-conhost is per game and applies conhost.exe=d only to that game.
t9_write_script <<'GCMD'
#!/bin/bash
sleep 2
exit 0
GCMD
rm -f "$HOME_A/.oc-test/local-proton.log"
run_ok "$C9" oc-profile launch local conhost
wait_game_state "$C9" local conhost running 120
assert_grep "$(cat "$HOME_A/.oc-test/local-proton.log")" '^WINEDLLOVERRIDES=.*conhost.exe=d' \
    "T9b B6: no_conhost game did not disable conhost"
wait_game_absent "$C9" 120
pass "T9b B6: conhost override is opt-in per game"

# B11: the local game log is capped by oc-log-cap.
t9_write_script <<'GCMD'
#!/bin/bash
head -c 3000000 /dev/zero | tr '\0' x
sleep 2
exit 0
GCMD
rm -f "$HOME_A/.local/state/open-console/local-biglog.log"
run_ok "$C9" oc-profile launch local biglog
wait_game_state "$C9" local biglog running 120
wait_game_absent "$C9" 120
biglog_size=$(stat -c %s "$HOME_A/.local/state/open-console/local-biglog.log" 2>/dev/null || echo 0)
[ "$biglog_size" -gt 0 ] && [ "$biglog_size" -le 1048576 ] \
    || fail "T9b B11: local game log was not capped (size $biglog_size)"
pass "T9b B11: local game log stays capped (size $biglog_size)"

# B10: image contract is explicit in both directions.
for contract_env in "OC_CONTRACT=2" "NONE"; do
    if [ "$contract_env" = "NONE" ]; then
        if out=$(podman run --rm -e OC_CONSOLE=1 -e OC_PORT=28989 -e OC_NAME=x \
            -e OC_SLOT_TAG=oc-console-1 -e OC_SLOT_GID=2011 "$TEST_IMAGE" 2>&1); then
            rc=0
        else
            rc=$?
        fi
    else
        if out=$(podman run --rm -e OC_CONSOLE=1 -e OC_PORT=28989 -e OC_NAME=x \
            -e OC_SLOT_TAG=oc-console-1 -e OC_SLOT_GID=2011 -e "$contract_env" "$TEST_IMAGE" 2>&1); then
            rc=0
        else
            rc=$?
        fi
    fi
    [ "$rc" -ne 0 ] || fail "T9b B10: mismatched contract ($contract_env) still started"
    grep -q 'contract mismatch' <<<"$out" \
        || fail "T9b B10: mismatched contract ($contract_env) message unclear: $out"
    grep -q 'rebuild the image' <<<"$out" \
        || fail "T9b B10: mismatched contract ($contract_env) did not say to rebuild: $out"
done
pass "T9b B10: image contract mismatch in either direction says what to rebuild"

run_ok "$C9" oc-profile stop --timeout 5
if podman exec -u 0 "$C9" sh -c 'ps -eo args | grep -q "[w]inedevice.exe"'; then
    fail "T9: profile stop left a Wine helper running"
fi
kill "$T9_API_PID" 2>/dev/null || true
wait "$T9_API_PID" 2>/dev/null || true
pass "T9 profile stop clears local game helpers"

printf '[test] all checks passed\n'
