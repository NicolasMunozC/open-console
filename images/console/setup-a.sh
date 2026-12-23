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
name=$1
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

# Library Play overlay.
safe_mkdir "$P/lib-work/main"
mount -t overlay "oc-lib-$name" \
    -o "lowerdir=$OL,upperdir=$P/lib-upper,workdir=$P/lib-work/main,userxattr" \
    /library/steamapps || fail "library overlay failed"

# Game files are read-only by mount; only Steam tool dirs get writable
# overlays below. A stale whiteout/opaque marker hiding common/ was cleaned
# by oc-profile; if it is still not visible, fail closed.
[ -d /library/steamapps/common ] || fail "PC library common/ is not visible through the profile overlay"
mount --bind "$OL/common" /library/steamapps/common \
    || fail "bind of steamapps/common failed"
mount -o remount,ro,bind /library/steamapps/common \
    || fail "cannot make steamapps/common read-only"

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
done < <(/usr/local/lib/oc-profile/tool-dirs.sh "$OL" 2>/dev/null || true)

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
for m in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot; do
    umount -l "$m" || fail "cannot detach $m"
done
if awk '$5 == "/run/oc-api"' /proc/self/mountinfo 2>/dev/null | grep -q .; then
    umount -l /run/oc-api || fail "cannot detach /run/oc-api"
fi
mount -t tmpfs -o mode=0755,size=4k oc-profile-empty /run/oc-session \
    || fail "cannot hide /run/oc-session"
if awk '
    $5 == "/run/oc-profiles" || $5 == "/run/oc-library" ||
    $5 == "/run/oc-host-dev" || $5 == "/run/oc-api" ||
    $5 == "/var/lib/oc-slot" { found=1 }
    END { exit !found }' /proc/self/mountinfo; then
    fail "a privileged view is still mounted"
fi
for d in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot /run/oc-session /run/oc-api; do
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
[ -s /etc/machine-id ] || fail "per-console /etc/machine-id is missing"
[ -S /tmp/.X11-unix/X0 ] || fail "X11 socket not bound in profile runtime"
[ -S /tmp/xdg-player/wayland-0 ] || fail "Wayland socket not bound in profile runtime"
[ -S /tmp/xdg-player/pipewire-0 ] || fail "PipeWire socket not bound in profile runtime"
[ -S /tmp/xdg-player/pulse/native ] || fail "pulse socket not bound in profile runtime"
[ "$(ls -A /tmp/xdg-player | LC_ALL=C sort | tr '\n' ' ')" = "pipewire-0 pulse wayland-0 " ] \
    || fail "profile runtime dir has unexpected entries"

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
