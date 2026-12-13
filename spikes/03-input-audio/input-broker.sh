#!/bin/bash
# Spike T3 (throwaway): per-slot input device broker, runs as root INSIDE the
# rootless container's user namespace (CAP_SYS_ADMIN there only).
#
# Sunshine creates its virtual devices on the HOST kernel (/dev/uhid,
# /dev/uinput), so the nodes appear only in the host /dev, never in the
# container's private /dev. The host /dev is bind-mounted read-only at
# $HOST_DEV, a view that only this broker keeps: the player session runs in a
# child mount namespace where $HOST_DEV is unmounted (root-entrypoint.sh).
#
# The broker exposes to the slot ONLY the devices of this slot: event and
# hidraw nodes whose phys (input) or HID_PHYS (hid parent) ends in
# "@$OC_SLOT_TAG" (set by the oc-devtag.so preload in Sunshine). Each one is
# bind-mounted onto an empty file at the same path in the container's /dev;
# mounts propagate into the player's namespace (/dev is shared, child is slave).
#
# Stale binds: the kernel reuses event and hidraw numbers, and a reused number
# has the SAME major:minor (event21 is always 13:85). A bind of a removed
# device's node therefore opens whatever device gets that number next, which
# may belong to another slot, and the inode keeps the old owner/group, so the
# host udev rule does not stop it. The real guard is the tag check: every pass
# re-reads the phys/HID_PHYS behind each bound path and unbinds it as soon as
# it is not this slot's. Window: up to one poll interval (0.25 s) plus the
# pass itself; a file opened through the stale node in that window stays open
# after the unbind (bind removal does not revoke open fds).
set -u
HOST_DEV="${HOST_DEV:-/run/oc-host-dev}"
TAG="@${OC_SLOT_TAG:?OC_SLOT_TAG not set}"
declare -A bound=()   # /dev path -> "major:minor"

log() { printf '[broker] %s\n' "$*"; }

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
    local dst=/dev/$1 src=$HOST_DEV/$1
    [ -c "$src" ] || return
    mkdir -p "$(dirname "$dst")"
    : > "$dst" 2>/dev/null || return
    if mount --bind "$src" "$dst"; then
        bound[$dst]=$2
        log "+ $dst ($2) $(cat "/sys/class/${1%%[0-9]*}/${1##*/}/device/name" 2>/dev/null || true)"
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
    for c in /sys/class/input/event* /sys/class/hidraw/hidraw*; do
        [ -e "$c" ] || continue
        ours "$c" || continue
        name=${c##*/}; case "$name" in event*) rel=input/$name ;; *) rel=$name ;; esac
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
