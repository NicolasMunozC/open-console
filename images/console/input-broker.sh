#!/bin/bash
# Per-console input device broker: runs as root INSIDE the rootless
# container's user namespace (CAP_SYS_ADMIN there only).
#
# Sunshine creates its virtual devices on the HOST kernel (/dev/uhid,
# /dev/uinput), so the nodes appear only in the host /dev, never in the
# container's private /dev. The host /dev is bind-mounted read-only at
# $HOST_DEV, a view that only this broker keeps: the player session runs in a
# child mount namespace where $HOST_DEV is unmounted (root-entrypoint.sh).
#
# The broker exposes to the console ONLY the devices of this console: event and
# hidraw nodes whose phys (input) or HID_PHYS (hid parent) ends in
# "@$OC_SLOT_TAG" (set by the oc-devtag.so preload in Sunshine). Each one is
# bind-mounted onto an empty file at the same path in the container's /dev;
# mounts propagate into the player's namespace (/dev is shared, child is slave).
#
# T6f pad ownership: while the launcher is in front (input-owner file from the
# session says not "game"), the broker covers every pad node with /dev/null
# inside the ACTIVE PROFILE's mount namespace and revokes already-open hidraw
# fds (HIDIOCREVOKE through pidfd_getfd), so profiles cannot open or read pads
# through any node. The session keeps its event fds for the launcher; the
# launcher grabs them with EVIOCGRAB. When the launcher is behind, the covers
# are removed so a source or game can open event and hidraw (HIDAPI/rumble)
# normally.
#
# Stale binds: on devtmpfs (enforced at start) the kernel revokes a removed
# node's inode (uid/gid/mode reset to 0000 root:root) before reusing its
# minor, so a stale bind cannot open the next device that gets that number.
# The tag re-check and unbind below are cleanup: every pass unbinds a bound
# path that is no longer this slot's device and removes the stale name; a
# file already opened before the unbind stays open (bind removal does not
# revoke open fds). A new bind is re-verified after mounting (major:minor and
# tag) and unbound at once if the node changed.
set -u
HOST_DEV="${HOST_DEV:-/run/oc-host-dev}"
SYS_ROOT="${OC_BROKER_TEST_SYSFS:-/sys}"
OWNER_FILE="${OC_INPUT_OWNER_FILE:-/run/oc-session/run/input-owner}"
PROFILE_MNT=/run/oc-ctl/profile.mnt
CTL=/run/oc-ctl
TAG="@${OC_SLOT_TAG:?OC_SLOT_TAG not set}"
fstype=$(findmnt -no FSTYPE --target "$HOST_DEV" 2>/dev/null) || fstype=""
if [ "$fstype" != devtmpfs ] && [ "${OC_BROKER_TEST_DEVFS:-}" != 1 ]; then
    printf '[broker] %s is on %s, not devtmpfs; refusing to run\n' \
        "$HOST_DEV" "${fstype:-an unknown filesystem}" >&2
    exit 1
fi
declare -A bound=()   # /dev path -> "major:minor"
declare -A hidden=()  # rel path hidden in active profile namespace
hidden_profile=""

log() { printf '[broker] %s\n' "$*"; }

# A previous broker run may have left binds in shared /dev (killed or crashed).
# The restart starts with an empty map, so detach every broker-shaped bind and
# remove the placeholder files before publishing this run's devices.
cleanup_stale_binds() {
    local dst
    while IFS= read -r dst; do
        [ -n "$dst" ] || continue
        if umount -l "$dst" 2>/dev/null; then
            log "- stale $dst"
        fi
    done < <(awk '$5 ~ "^/dev/(input/event|hidraw)" {print $5}' \
        /proc/self/mountinfo 2>/dev/null | sort -u)
    for dst in /dev/input/event* /dev/hidraw*; do
        [ -e "$dst" ] || [ -L "$dst" ] || continue
        if [ -f "$dst" ] && [ ! -L "$dst" ]; then
            rm -f -- "$dst" 2>/dev/null || true
        fi
    done
}
cleanup_stale_binds

hid_phys() { # $1 = sysfs device dir; prints HID_PHYS of the nearest hid ancestor
    local d; d=$(readlink -f "$1")
    while [ "$d" != / ] && [ -n "$d" ]; do
        if [ -f "$d/uevent" ] && grep -q '^HID_PHYS=' "$d/uevent" 2>/dev/null; then
            sed -n 's/^HID_PHYS=//p' "$d/uevent"; return
        fi
        d=${d%/*}
    done
}

ours() { # $1 = sysfs class entry (…/eventN or …/hidrawN)
    local phys=""
    [ -f "$1/device/phys" ] && phys=$(cat "$1/device/phys" 2>/dev/null)
    case "$phys" in *"$TAG") return 0 ;; esac
    phys=$(hid_phys "$1/device")
    case "$phys" in *"$TAG") return 0 ;; esac
    return 1
}

bind_node() { # $1 = node name relative to /dev (input/event21, hidraw7), $2 = major:minor
    local dst=/dev/$1 src=$HOST_DEV/$1 cls
    case "$1" in input/*) cls=$SYS_ROOT/class/input/${1#input/} ;; *) cls=$SYS_ROOT/class/hidraw/$1 ;; esac
    if [ -c "$src" ]; then
        :
    elif [ "${OC_BROKER_TEST_REGULAR:-}" = 1 ] && [ -f "$src" ] && [ ! -L "$src" ]; then
        :
    else
        return
    fi
    mkdir -p "$(dirname "$dst")"
    : > "$dst" 2>/dev/null || return
    if mount --bind "$src" "$dst"; then
        bound[$dst]=$2
        if [ "$(stat -c '%t:%T' "$dst" 2>/dev/null)" = "$(printf '%x:%x' "${2%:*}" "${2#*:}")" ] && ours "$cls"; then
            log "+ $dst ($2) $(cat "$cls/device/name" 2>/dev/null || true)"
        else
            unbind_node "$dst"
        fi
    else
        rm -f "$dst"
    fi
}

unbind_node() {
    umount -l "$1" 2>/dev/null; rm -f "$1"; log "- $1 (${bound[$1]})"; unset 'bound[$1]'
}

read_owner() {
    BROKER_OWNER=launcher
    [ -f "$OWNER_FILE" ] && [ ! -L "$OWNER_FILE" ] || return 0
    local v
    v=$(timeout 1 cat -- "$OWNER_FILE" 2>/dev/null) || return 0
    case "$v" in game*) BROKER_OWNER=game ;; esac
}

profile_key() {
    local f="$CTL/active" name init istart
    [ -f "$f" ] && [ ! -L "$f" ] || { echo ""; return; }
    read -r name init istart _ < <(timeout 1 cat -- "$f" 2>/dev/null) || { echo ""; return; }
    if [[ "${init:-}" =~ ^[0-9]+$ && "${istart:-}" =~ ^[0-9]+$ ]] && [ -e "$PROFILE_MNT" ]; then
        printf '%s:%s\n' "$init" "$istart"
    else
        echo ""
    fi
}

profile_ns_run() { # rel list via argv; run a snippet inside active profile namespaces
    [ -e "$PROFILE_MNT" ] && [ -e "$CTL/profile.pidns" ] || return 1
    nsenter --mount="$PROFILE_MNT" --pid="$CTL/profile.pidns" -- sh -c '
        action=$1; shift
        for rel in "$@"; do
            p="/dev/$rel"
            [ -e "$p" ] || continue
            t=$(stat -c "%t:%T" "$p" 2>/dev/null) || continue
            if [ "$action" = hide ]; then
                if [ "$t" != "1:3" ]; then
                    mount --bind /dev/null "$p" 2>/dev/null || true
                fi
            else
                for _ in 1 2 3; do
                    [ "$(stat -c "%t:%T" "$p" 2>/dev/null)" = "1:3" ] || break
                    umount "$p" 2>/dev/null || break
                done
            fi
        done' sh "$1" "${@:2}" 2>/dev/null || true
}

is_nested_pid() {
    awk '/^NSpid:/{n=NF} END{exit !(n>=3)}' "/proc/$1/status" 2>/dev/null
}
proc_alive() {
    local st
    st=$(awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null) || return 1
    [ -n "$st" ] && [ "$st" != Z ]
}
proc_ppid() {
    sed 's/^.*) //' "/proc/$1/stat" 2>/dev/null | awk '{print $2}'
}
ancestor_has() { # pid, ancestor pid
    local pid=$1 root=$2 depth=0 ppid
    while [ -n "$pid" ] && [ "$pid" -gt 1 ] 2>/dev/null; do
        [ "$pid" = "$root" ] && return 0
        [ "$depth" -gt 64 ] && return 1
        ppid=$(proc_ppid "$pid")
        [ -z "$ppid" ] && return 1
        [ "$ppid" = "$pid" ] && return 1
        pid=$ppid
        depth=$((depth + 1))
    done
    [ "$pid" = "$root" ]
}
revoke_profile_hidraw() {
    local sp p pid fd target
    [ -x /usr/local/lib/oc-profile/oc-hidraw-revoke ] || return 0
    sp=$(timeout 1 cat -- "$CTL/session.pid" 2>/dev/null || true)
    case "${sp:-}" in ''|*[!0-9]*) sp="" ;; esac
    for p in /proc/[0-9]*; do
        pid=${p#/proc/}
        proc_alive "$pid" || continue
        is_nested_pid "$pid" || continue
        if [ -n "$sp" ] && ancestor_has "$pid" "$sp"; then continue; fi
        for fd in "$p"/fd/*; do
            [ -e "$fd" ] || continue
            target=$(readlink "$fd" 2>/dev/null) || continue
            case "$target" in
                /dev/hidraw*)
                    /usr/local/lib/oc-profile/oc-hidraw-revoke "$pid" "${fd##*/}" >/dev/null 2>&1 || true
                    ;;
            esac
        done
    done
}

mkdir -p /dev/input
log "watching $HOST_DEV for devices tagged '$TAG' (sysfs $SYS_ROOT)"
while true; do
    read_owner
    declare -A want=()
    for c in "$SYS_ROOT"/class/input/event* "$SYS_ROOT"/class/hidraw/hidraw*; do
        [ -e "$c" ] || continue
        ours "$c" || continue
        name=${c##*/}; case "$name" in event*) rel=input/$name ;; *) rel=$name ;; esac
        dev=$(cat "$c/dev" 2>/dev/null) || dev=""
        [ -n "$dev" ] || continue
        want[/dev/$rel]=$dev
    done
    for dst in "${!bound[@]}"; do
        [ "${want[$dst]:-}" = "${bound[$dst]}" ] || unbind_node "$dst"
    done
    for dst in "${!want[@]}"; do
        [ -n "${bound[$dst]:-}" ] || bind_node "${dst#/dev/}" "${want[$dst]}"
    done

    pkey=$(profile_key)
    if [ "$pkey" != "$hidden_profile" ]; then
        hidden=()
        hidden_profile=$pkey
    fi
    pad_rels=()
    for dst in "${!bound[@]}"; do
        rel=${dst#/dev/}
        case "$rel" in input/event*|hidraw*) pad_rels+=("$rel") ;; esac
    done
    if [ "$BROKER_OWNER" = "game" ]; then
        if [ -n "$pkey" ]; then
            unhide_rels=("${!hidden[@]}" "${pad_rels[@]}")
            if [ "${#unhide_rels[@]}" -gt 0 ]; then
                profile_ns_run unhide "${unhide_rels[@]}"
            fi
        fi
        hidden=()
    elif [ -n "$pkey" ]; then
        for rel in "${pad_rels[@]}"; do
            if [ -z "${hidden[$rel]:-}" ]; then
                profile_ns_run hide "$rel"
                hidden[$rel]=1
            fi
        done
        revoke_profile_hidraw
    fi
    unset want
    sleep 0.1
done
