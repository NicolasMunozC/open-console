#!/bin/bash
# Profile setup (mechanism a of ADR 0002 + L20 hardening). Runs as root of the
# console's user namespace as PID 1 of a fresh mount+pid namespace created by
# oc-profile from R. It builds the profile view, proves it, writes
# /run/oc-ctl/ready, waits for oc-profile to pin its namespaces, then drops to
# uid 1000 with no_new_privs and an empty capability bounding set and execs
# the profile reaper + session. Any failure exits non-zero BEFORE the drop.
#
# Library Play view:
#   /library/steamapps        overlay lower=/run/oc-library, upper=profile lib-upper
#   /library/steamapps/common read-only bind of the PC library's common/
#   tool dirs (tool-dirs.sh)  small writable overlays inside common/
# Private /tmp has a fresh runtime dir with only the session's Wayland,
# X11, PipeWire and pulse sockets bind-mounted (via the symlink-safe helper).
set -eu
mode=setup
case "${1:-}" in
    --check-legacy)
        if [ $# -ne 2 ]; then
            echo "[profile-a] usage: setup-a.sh <id> | --check-legacy <id>" >&2
            exit 1
        fi
        mode=check-legacy
        name=$2
        ;;
    *)
        if [ $# -ne 1 ]; then
            echo "[profile-a] usage: setup-a.sh <id> | --check-legacy <id>" >&2
            exit 1
        fi
        name=$1
        ;;
esac
if ! [[ "$name" =~ ^[a-z0-9][a-z0-9_-]{0,31}$ ]]; then
    echo "[profile-a] invalid profile id" >&2
    exit 1
fi
P=/run/oc-profiles/$name
OL=/run/oc-library
SESSION_RT=/run/oc-session/run
BIND=/usr/local/lib/oc-profile/oc-socket-bind

fail() { echo "[profile-a] $*" >&2; exit 1; }

# Refuse symlinks in any path component from /run/oc-profiles down.
check_no_symlink_path() {
    case "$1" in
        /run/oc-profiles/*) ;;
        *) fail "internal path outside the profile store: $1" ;;
    esac
    local cur="" rest=${1#/} part
    while [ -n "$rest" ]; do
        part=${rest%%/*}
        if [ "$part" = "$rest" ]; then rest=""; else rest=${rest#*/}; fi
        cur="$cur/$part"
        if [ -L "$cur" ]; then
            fail "refusing symlink component in profile layer: $cur"
        fi
    done
    return 0
}

# One shared legacy-layer rule: oc-profile runs it as `--check-legacy` before
# stopping the active profile or cleaning the layer, so a refused legacy layer
# is left untouched; setup runs the same check again just before mounting, as
# a guard against the layer changing between the early check and setup.
check_legacy_layer() { # profile dir
    local P=$1 UPPER=$1/lib-upper MARKER=$1/.steamapps-v2 old legacy=0
    check_no_symlink_path "$P"
    check_no_symlink_path "$UPPER"
    check_no_symlink_path "$MARKER"
    if [ ! -d "$P" ] || [ -L "$P" ]; then fail "profile path missing: $P"; fi
    if [ ! -d "$UPPER" ] || [ -L "$UPPER" ]; then fail "profile path missing: $UPPER"; fi
    if [ -e "$MARKER" ] && { [ -L "$MARKER" ] || [ ! -f "$MARKER" ]; }; then
        fail "refusing non-regular $MARKER"
    fi
    if [ -e "$MARKER" ]; then return 0; fi
    if [ -n "$(ls -A "$UPPER" 2>/dev/null)" ]; then legacy=1; fi
    for old in compatdata shadercache; do
        if [ -n "$(ls -A "$P/$old" 2>/dev/null)" ]; then legacy=1; fi
    done
    if [ "$legacy" = 1 ]; then
        fail "legacy lib-upper contains PC-derived files; archive $UPPER and $P/compatdata, $P/shadercache before using the private-lower layout"
    fi
    return 0
}

if [ "$mode" = check-legacy ]; then
    check_legacy_layer "$P"
    exit 0
fi

# Safe mkdir for a directory under the profile store: every existing component
# is checked not to be a symlink, missing dirs are created one level at a time,
# and existing non-directories are refused.
safe_mkdir() {
    check_no_symlink_path "$1"
    local parent
    parent=$(dirname "$1")
    [ -d "$parent" ] || fail "parent is not a directory: $parent"
    check_no_symlink_path "$parent"
    if [ -e "$1" ] || [ -L "$1" ]; then
        if [ -L "$1" ]; then fail "refusing symlink component in profile layer: $1"; fi
        [ -d "$1" ] || fail "expected directory, found non-directory: $1"
    else
        mkdir "$1" || fail "cannot create directory $1"
        if [ -L "$1" ]; then fail "refusing symlink component in profile layer: $1"; fi
        [ -d "$1" ] || fail "created path is not a directory: $1"
    fi
}

safe_chown_1000() {
    check_no_symlink_path "$1"
    [ -d "$1" ] && [ ! -L "$1" ] || fail "refusing chown of non-directory/symlink: $1"
    chown 1000:1000 "$1" || fail "cannot chown $1"
}

safe_empty_file() {
    check_no_symlink_path "$1"
    if [ -L "$1" ] || { [ -e "$1" ] && [ ! -f "$1" ]; }; then
        fail "refusing non-regular profile file: $1"
    fi
    if [ ! -e "$1" ]; then
        : > "$1" || fail "cannot create $1"
    fi
    chown 1000:1000 "$1" || fail "cannot chown $1"
    chmod 0600 "$1" || fail "cannot chmod $1"
}

# Own /proc for the new pid namespace, keeping podman's masks.
masks=$(awk '$5 ~ "^/proc/" {print $5}' /proc/self/mountinfo)
mount -t proc -o nosuid,nodev,noexec proc /mnt || fail "mount proc failed"
for m in $masks; do
    mount --move "$m" "/mnt${m#/proc}" || fail "cannot move proc mask $m"
done
mount --move /mnt /proc || fail "cannot move the new proc over /proc"
[ "$(awk '$5 ~ "^/proc/"' /proc/self/mountinfo | wc -l)" = "$(echo "$masks" | wc -w)" ] \
    || fail "proc masks not all present on the new /proc"

for p in "$P" "$P/home" "$P/lib-upper" "$P/lib-work"; do
    check_no_symlink_path "$p"
    [ -d "$p" ] || fail "profile path missing: $p"
done
check_no_symlink_path "$P/home"
# Identity of the registered HOME as mounted at <id>/home (host path is
# irrelevant); the self-check below proves /home/player is this inode.
home_id=$(stat -c '%d:%i' "$P/home") || fail "cannot stat $P/home"
mount --bind "$P/home" /home/player || fail "bind $P/home -> /home/player failed"

# Library Play overlay. The private lower contains ONLY copies of the PC's
# appmanifest_*.acf files, so every writable library path (compatdata,
# shadercache, workshop, temp, downloading, sourcemods, libraryfolders.vdf)
# is the profile's own upper on one filesystem: writes and renames between
# them never cross mounts. The PC's common/ is a separate read-only bind.
UPPER=$P/lib-upper
MARKER=$P/.steamapps-v2
check_legacy_layer "$P"
if [ ! -e "$MARKER" ]; then
    : > "$MARKER" || fail "cannot create $MARKER"
    chown 0:0 "$MARKER" 2>/dev/null || true
    chmod 0600 "$MARKER" || fail "cannot chmod $MARKER"
fi

# Profile-owned persistent library data, all in lib-upper (the overlay upper).
for d in compatdata shadercache workshop temp downloading sourcemods; do
    safe_mkdir "$UPPER/$d"
    safe_chown_1000 "$UPPER/$d"
    chmod 0700 "$UPPER/$d" || fail "cannot chmod $UPPER/$d"
done

safe_mkdir "$P/lib-work/main"
LOWER=/run/oc-ctl/steamapps-lower
if [ -L "$LOWER" ]; then fail "refusing symlink $LOWER"; fi
if [ ! -e "$LOWER" ]; then mkdir -m 0700 "$LOWER" || fail "cannot create $LOWER"; fi
if [ -L "$LOWER" ] || [ ! -d "$LOWER" ]; then fail "$LOWER is not a directory"; fi
mount -t tmpfs -o mode=0700,size=16m,nosuid,nodev "oc-lib-lower-$name" "$LOWER" \
    || fail "cannot create private steamapps lower"
mkdir -m 0555 "$LOWER/common" || fail "cannot create private lower common mount point"
for f in "$OL"/appmanifest_*.acf; do
    [ -f "$f" ] && [ ! -L "$f" ] || continue
    base=${f##*/}
    timeout 2 cat -- "$f" > "$LOWER/$base" \
        || fail "cannot copy appmanifest $base into private lower"
done
mount -t overlay "oc-lib-$name" \
    -o "lowerdir=$LOWER,upperdir=$UPPER,workdir=$P/lib-work/main,userxattr" \
    /library/steamapps || fail "library overlay failed"

# Game files are read-only by mount; only Steam tool dirs get writable
# overlays below. A stale whiteout/opaque marker hiding common/ was cleaned
# by oc-profile; if it is still not visible, fail closed.
[ -d /library/steamapps/common ] || fail "PC library common/ is not visible through the profile overlay"
mount --bind "$OL/common" /library/steamapps/common \
    || fail "bind of steamapps/common failed"
mount -o remount,ro,bind /library/steamapps/common \
    || fail "cannot make steamapps/common read-only"

TOOLS=()
while IFS= read -r -d '' tool; do
    [ -n "$tool" ] || continue
    case "$tool" in ''|.|..|*/*) fail "invalid tool directory name from manifests" ;; esac
    lower="$OL/common/$tool"
    [ -d "$lower" ] || continue
    upper="$P/lib-upper/common/$tool"
    work="$P/lib-work/tools/$tool"
    safe_mkdir "$P/lib-upper/common"
    safe_mkdir "$upper"
    safe_mkdir "$P/lib-work/tools"
    safe_mkdir "$work"
    safe_chown_1000 "$upper"
    mount -t overlay "oc-tool-$name" \
        -o "lowerdir=$lower,upperdir=$upper,workdir=$work,userxattr" \
        "/library/steamapps/common/$tool" \
        || fail "writable tool overlay for '$tool' failed"
    TOOLS+=("$tool")
done < <(/usr/local/lib/oc-profile/tool-dirs.sh "$OL" 2>/dev/null || true)
# Record every mounted tool in one call: the PC manifests are parsed once per
# pick instead of once per tool (X2), with the same per-tool validation.
if [ "${#TOOLS[@]}" -gt 0 ]; then
    /usr/local/lib/oc-profile/tool-state.sh ensure-records "$P" "$OL" "${TOOLS[@]}"
fi

# T9: local game folders and PC Proton tools are read-only lower layers;
# game-folder writes, prefixes and compatibilitytool locks stay in the
# profile's own layer, per game/profile.
clear_local_opaque() {
    local p=$1
    [ -d "$p" ] || return 0
    setfattr -h -x user.overlay.opaque "$p" 2>/dev/null || true
    setfattr -h -x trusted.overlay.opaque "$p" 2>/dev/null || true
}

mount -t tmpfs -o mode=0755,size=4k oc-games-view /games || fail "cannot mount /games view"
mount -t tmpfs -o mode=0755,size=4k oc-local-games-view /local-games || fail "cannot mount /local-games view"
mount -t tmpfs -o mode=0755,size=4k oc-compat-tools-view /compat-tools || fail "cannot mount /compat-tools view"
mkdir -m 0755 /local-games/config || fail "cannot create local game config view"
mount --bind /run/oc-games-meta /local-games/config || fail "cannot bind local game metadata"
mount -o remount,ro,bind /local-games/config || fail "cannot make local game metadata read-only"

local_game_ids=""
for g in /run/oc-games/*; do
    [ -d "$g" ] || continue
    id=${g##*/}
    if ! [[ "$id" =~ ^[a-z0-9][a-z0-9_-]{0,31}$ ]]; then
        fail "invalid local game id '$id'"
    fi
    meta="/run/oc-games-meta/$id"
    if [ ! -f "$meta" ] || [ -L "$meta" ]; then
        fail "local game metadata is missing for '$id'"
    fi
    safe_mkdir "$UPPER/local"
    safe_mkdir "$UPPER/local/$id"
    safe_mkdir "$UPPER/local/$id/game"
    safe_mkdir "$UPPER/local/$id/compatdata"
    safe_mkdir "$P/lib-work/local"
    safe_mkdir "$P/lib-work/local/$id"
    safe_mkdir "$P/lib-work/local/$id/game"
    safe_chown_1000 "$UPPER/local"
    safe_chown_1000 "$UPPER/local/$id"
    safe_chown_1000 "$UPPER/local/$id/game"
    safe_chown_1000 "$UPPER/local/$id/compatdata"
    safe_chown_1000 "$P/lib-work/local"
    safe_chown_1000 "$P/lib-work/local/$id"
    safe_chown_1000 "$P/lib-work/local/$id/game"
    clear_local_opaque "$UPPER/local"
    clear_local_opaque "$UPPER/local/$id/game"
    mkdir -m 0755 "/games/$id" || fail "cannot create game mount point for '$id'"
    mount -t overlay "oc-game-$name-$id" \
        -o "lowerdir=/run/oc-games/$id,upperdir=$UPPER/local/$id/game,workdir=$P/lib-work/local/$id/game,userxattr" \
        "/games/$id" || fail "game overlay for '$id' failed"
    # Bind the per-game parent so ocd can build a missing prefix on the host
    # atomically (temp sibling then rename over compatdata) while the profile
    # is already mounted; a bind of compatdata itself would pin the old inode.
    mkdir -m 0755 "/local-games/$id" || fail "cannot create local game data dir for '$id'"
    mount --bind "$UPPER/local/$id" "/local-games/$id" \
        || fail "local game data bind for '$id' failed"
    local_game_ids="$local_game_ids $id"
done

for tool_path in /run/oc-compat-tools/*; do
    [ -d "$tool_path" ] || continue
    [ -f "$tool_path/toolmanifest.vdf" ] || continue
    tool=${tool_path##*/}
    case "$tool" in
        ''|.|..|*/*|*:*|*,*|*$'\n'*)
            printf '[setup] skipping compatibility tool with unsupported name %s\n' "$tool" >&2
            continue
            ;;
    esac
    safe_mkdir "$UPPER/compat-tools"
    safe_mkdir "$UPPER/compat-tools/$tool"
    safe_mkdir "$P/lib-work/compat-tools"
    safe_mkdir "$P/lib-work/compat-tools/$tool"
    safe_chown_1000 "$UPPER/compat-tools"
    safe_chown_1000 "$UPPER/compat-tools/$tool"
    safe_chown_1000 "$P/lib-work/compat-tools"
    safe_chown_1000 "$P/lib-work/compat-tools/$tool"
    clear_local_opaque "$UPPER/compat-tools"
    clear_local_opaque "$UPPER/compat-tools/$tool"
    mkdir -m 0755 "/compat-tools/$tool" || fail "cannot create compat tool mount point"
    mount -t overlay "oc-compat-tool-$name-$tool" \
        -o "lowerdir=$tool_path,upperdir=$UPPER/compat-tools/$tool,workdir=$P/lib-work/compat-tools/$tool,userxattr" \
        "/compat-tools/$tool" || fail "compat tool overlay for '$tool' failed"
done

# Private /tmp with a fresh runtime dir; bind only the sockets the profile
# needs (Wayland, X11, PipeWire, pulse). The source paths are session-writable,
# so oc-socket-bind opens them with openat2(NO_SYMLINKS) and requires a Unix
# socket, then mounts the opened inode (never a swapped path).
mount -t tmpfs -o mode=1777,nosuid,nodev,size=512m oc-profile-tmp /mnt \
    || fail "tmpfs /tmp failed"
mkdir -m 0755 /mnt/.X11-unix
mkdir -m 0700 /mnt/xdg-player
mkdir -m 0755 /mnt/xdg-player/pulse
for target in /mnt/.X11-unix/X0 /mnt/xdg-player/wayland-0 \
    /mnt/xdg-player/pipewire-0 /mnt/xdg-player/pulse/native; do
    : > "$target" || fail "cannot create socket placeholder $target"
done
"$BIND" /tmp/.X11-unix/X0 /mnt/.X11-unix/X0 || fail "cannot bind X11 socket"
"$BIND" "$SESSION_RT/wayland-0" /mnt/xdg-player/wayland-0 || fail "cannot bind Wayland socket"
"$BIND" "$SESSION_RT/pipewire-0" /mnt/xdg-player/pipewire-0 || fail "cannot bind PipeWire socket"
"$BIND" "$SESSION_RT/pulse/native" /mnt/xdg-player/pulse/native || fail "cannot bind pulse socket"
chown 1000:1000 /mnt/xdg-player || fail "cannot chown profile runtime dir"
chmod 0700 /mnt/xdg-player
mount --move /mnt /tmp || fail "cannot move the private /tmp into place"
mount -t tmpfs -o mode=1777,nosuid,nodev,size=1g oc-profile-shm /dev/shm \
    || fail "tmpfs /dev/shm failed"

# Detach privileged views and hide the session runtime dir; /etc/machine-id is
# a bind of the root-only per-console id file and survives. /run/oc-api is
# optional (only when the host mounted the slot API) and is for the session
# only, so profiles never see or connect to it (L32).
for m in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot /run/oc-games-meta /run/oc-compat-tools; do
    umount -l "$m" || fail "cannot detach $m"
done
if mountpoint -q /run/oc-games; then
    umount -l /run/oc-games || fail "cannot detach /run/oc-games"
else
    for m in $(awk '$5 ~ "^/run/oc-games/" { print $5 }' /proc/self/mountinfo); do
        umount -l "$m" || fail "cannot detach $m"
    done
fi
if awk '$5 == "/run/oc-api"' /proc/self/mountinfo 2>/dev/null | grep -q .; then
    umount -l /run/oc-api || fail "cannot detach /run/oc-api"
fi
mount -t tmpfs -o mode=0755,size=4k oc-profile-empty /run/oc-session \
    || fail "cannot hide /run/oc-session"
for d in /run/oc-games /run/oc-games-meta /run/oc-compat-tools; do
    mount -t tmpfs -o mode=0755,size=4k "oc-empty-${d##*/}" "$d" \
        || fail "cannot hide $d"
done
if awk '
    $5 == "/run/oc-profiles" || $5 == "/run/oc-library" ||
    $5 == "/run/oc-host-dev" || $5 == "/run/oc-api" ||
    $5 ~ "^/run/oc-games/" ||
    $5 == "/var/lib/oc-slot" { found=1 }
    END { exit !found }' /proc/self/mountinfo; then
    fail "a privileged view is still mounted"
fi
for d in /run/oc-games /run/oc-games-meta /run/oc-compat-tools; do
    [ "$(awk -v d="$d" '$5 == d { for (i = 1; i <= NF; i++) if ($i == "-") { print $(i + 1); exit } }' /proc/self/mountinfo | head -n 1)" = "tmpfs" ] \
        || fail "$d still exposes host mounts"
done
for d in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot /run/oc-session /run/oc-api /run/oc-games /run/oc-games-meta /run/oc-compat-tools; do
    [ -z "$(ls -A "$d" 2>/dev/null)" ] || fail "$d still has content"
done
[ ! -e /run/oc-session/run ] || fail "session runtime dir still visible"

# Self-checks before dropping privileges.
awk '$5 == "/home/player" { found=1 } END { exit !found }' /proc/self/mountinfo \
    || fail "profile HOME not mounted"
live_home_id=$(stat -c '%d:%i' /home/player 2>/dev/null) || fail "cannot stat /home/player"
[ "$live_home_id" = "$home_id" ] || fail "profile HOME is not the registered profile home"
awk '$5 == "/library/steamapps" { found=1 } END { exit !found }' /proc/self/mountinfo \
    || fail "library not mounted"
awk '$5 == "/library/steamapps/common" { found=1 } END { exit !found }' /proc/self/mountinfo \
    || fail "read-only common not mounted"
common_opts=$(awk '$5=="/library/steamapps/common"{print $6}' /proc/self/mountinfo | head -n 1)
case ",$common_opts," in
    *,ro,*) ;;
    *) fail "steamapps/common is not mounted read-only" ;;
esac
if ( : > /library/steamapps/common/.oc-ro-probe ) 2>/dev/null; then
    fail "steamapps/common is writable in Play mode"
fi

# Private lower / single overlay self-checks: the lower holds only PC
# appmanifests; all profile data directories are in the one upper and are
# writable by uid 1000; no separate mount sits on them.
lib_line=$(awk '$5 == "/library/steamapps" { print; exit }' /proc/self/mountinfo)
case "$lib_line" in
    *"lowerdir=$LOWER"*) ;;
    *) fail "steamapps overlay lower is not the private lower: $lib_line" ;;
esac
case "$lib_line" in
    *"upperdir=$UPPER"*) ;;
    *) fail "steamapps overlay upper is not $UPPER: $lib_line" ;;
esac
for name in compatdata shadercache workshop temp downloading sourcemods; do
    target="/library/steamapps/$name"
    [ -d "$target" ] && [ ! -L "$target" ] || fail "$target missing from the steamapps overlay"
    if awk -v t="$target" '$5 == t { found=1 } END { exit !found }' /proc/self/mountinfo; then
        fail "$target is a separate mount; profile renames would cross mounts"
    fi
    [ "$(stat -c '%u' "$target")" = 1000 ] || fail "$target is not owned by uid 1000"
    case "$(stat -c '%A' "$target")" in
        drwx*) ;;
        *) fail "$target is not writable by its owner" ;;
    esac
done
for e in "$LOWER"/* "$LOWER"/.[!.]*; do
    [ -e "$e" ] || continue
    case "${e##*/}" in
        appmanifest_*.acf) ;;
        common)
            [ -d "$e" ] && [ ! -L "$e" ] && [ -z "$(ls -A "$e")" ] \
                || fail "private lower common is not an empty directory" ;;
        *) fail "private steamapps lower has unexpected entry ${e##*/}" ;;
    esac
done
if [ -e /run/oc-library/compatdata ] || [ -e /run/oc-library/shadercache ] \
    || [ -e /run/oc-library/workshop ] || [ -e /run/oc-library/temp ] \
    || [ -e /run/oc-library/downloading ]; then
    fail "PC per-user library data is reachable through the detached lower view"
fi
[ -s /etc/machine-id ] || fail "per-console /etc/machine-id is missing"
[ -S /tmp/.X11-unix/X0 ] || fail "X11 socket not bound in profile runtime"
[ -S /tmp/xdg-player/wayland-0 ] || fail "Wayland socket not bound in profile runtime"
[ -S /tmp/xdg-player/pipewire-0 ] || fail "PipeWire socket not bound in profile runtime"
[ -S /tmp/xdg-player/pulse/native ] || fail "pulse socket not bound in profile runtime"
[ "$(ls -A /tmp/xdg-player | LC_ALL=C sort | tr '\n' ' ')" = "pipewire-0 pulse wayland-0 " ] \
    || fail "profile runtime dir has unexpected entries"
mountpoint -q /games || fail "/games view is not mounted"
mountpoint -q /local-games || fail "/local-games view is not mounted"
mountpoint -q /compat-tools || fail "/compat-tools view is not mounted"
for id in $local_game_ids; do
    [ -f "/local-games/config/$id" ] || fail "metadata for local game '$id' is not readable"
    [ -d "/games/$id" ] || fail "game folder for '$id' is missing"
    [ -d "/local-games/$id/compatdata" ] || fail "prefix for '$id' is missing"
done

echo ok > /run/oc-ctl/ready
for _ in $(seq 200); do
    [ -e /run/oc-ctl/pinned ] && break
    sleep 0.05
done
[ -e /run/oc-ctl/pinned ] || fail "profile namespaces were not pinned"

# Drop stdio root fds before the profile session starts.
exec </dev/null >/dev/null 2>&1
# shellcheck disable=SC2046
exec setpriv --reuid=1000 --regid=1000 $(cat /run/oc-ctl/groups) --inh-caps=-all \
    --bounding-set=-all --no-new-privs \
    env -i HOME=/home/player USER=player LOGNAME=player \
    PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 \
    DISPLAY=:0 WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/tmp/xdg-player \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/xdg-player/bus \
    PRESSURE_VESSEL_VARIABLE_DIR=/home/player/.local/share/open-console/pressure-vessel \
    OC_PROFILE="$name" OC_SLOT_TAG="${OC_SLOT_TAG:-}" \
    /usr/local/bin/oc-reaper /usr/local/bin/oc-profile-session
