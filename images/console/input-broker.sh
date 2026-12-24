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
# The broker exposes to the console ONLY this console's event nodes: evdev
# "event" nodes whose phys (input) or HID_PHYS (hid parent) ends in
# "@$OC_SLOT_TAG" (set by the oc-devtag.so preload in Sunshine). Each one is
# bind-mounted onto an empty file at the same path in the container's /dev;
# mounts propagate into the player's namespace (/dev is shared, child may be
# slave). Hidraw nodes are never bound: the Xbox One virtual pad needs only
# evdev (rumble goes through the event node) and the launcher's EVIOCGRAB on
# the event node is enough and reversible (L86).
#
# Stale binds: on devtmpfs (enforced at start) the kernel revokes a removed
# node's inode (uid/gid/mode reset to 0000 root:root) before reusing its
# minor, so a stale bind cannot open the next device that gets that number.
# The tag re-check and unbind below are cleanup: every pass unbinds a bound
# path that is no longer this slot's device and removes the stale name; a
# file already opened before the unbind stays open (bind removal does not
# revoke open fds). A new bind is re-verified after mounting (major:minor and
# tag) and unbound at once if the node changed. Old hidraw binds left in
# shared /dev by earlier image versions are cleaned the same way.
set -u
HOST_DEV="${HOST_DEV:-/run/oc-host-dev}"
TAG="@${OC_SLOT_TAG:?OC_SLOT_TAG not set}"
fstype=$(findmnt -no FSTYPE --target "$HOST_DEV" 2>/dev/null) || fstype=""
if [ "$fstype" != devtmpfs ]; then
    printf '[broker] %s is on %s, not devtmpfs; refusing to run\n' \
        "$HOST_DEV" "${fstype:-an unknown filesystem}" >&2
    exit 1
fi
declare -A bound=()   # /dev path -> "major:minor"

log() { printf '[broker] %s\n' "$*"; }

# A previous broker run may have left binds in shared /dev (killed or crashed),
# including hidraw binds from earlier image versions. The restart starts with
# an empty map, so detach every broker-shaped bind and remove the placeholder
# files before publishing this run's devices.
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

ours() { # $1 = sysfs input class entry (…/eventN)
    local phys=""
    [ -f "$1/device/phys" ] && phys=$(cat "$1/device/phys" 2>/dev/null)
    case "$phys" in *"$TAG") return 0 ;; esac
    phys=$(hid_phys "$1/device")
    case "$phys" in *"$TAG") return 0 ;; esac
    return 1
}

bind_node() { # $1 = node name relative to /dev (input/event21), $2 = major:minor
    local dst=/dev/$1 src=$HOST_DEV/$1
    local cls=/sys/class/input/${1#input/}
    [ -c "$src" ] || return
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

mkdir -p /dev/input
log "watching $HOST_DEV for devices tagged '$TAG'"
while true; do
    declare -A want=()
    for c in /sys/class/input/event*; do
        [ -e "$c" ] || continue
        ours "$c" || continue
        name=${c##*/}
        rel=input/$name
        dev=$(cat "$c/dev" 2>/dev/null) || dev=""
        # Device vanished between the tag check and this read: skip it.
        [ -n "$dev" ] || continue
        want[/dev/$rel]=$dev
    done
    # Unbind every path that is no longer a device of this slot (gone, or its
    # number reused by another slot's device: the tag check above no longer
    # selects it). Comparing major:minor alone would not catch a reuse.
    for dst in "${!bound[@]}"; do
        [ "${want[$dst]:-}" = "${bound[$dst]}" ] || unbind_node "$dst"
    done
    for dst in "${!want[@]}"; do
        [ -n "${bound[$dst]:-}" ] || bind_node "${dst#/dev/}" "${want[$dst]}"
    done
    unset want
    sleep 0.25
done
