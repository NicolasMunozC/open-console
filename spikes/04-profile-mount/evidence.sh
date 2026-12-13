#!/usr/bin/env bash
# Spike phase-1 T1: the full evidence run against a slot started with
# `./run.sh up p` (pad, optional Moonlight client, both mechanisms, switches,
# fail-closed cases, lower-layer check). Output: stdout and
# spikes/.state/profile-mount/evidence.txt. CLIENT=1 also streams with the
# T3 probe client (needs `SEED_PAIRING=1 ./run.sh init` before `up`).
set -uo pipefail
cd "$(dirname "$0")"
ST="$(cd .. && pwd)/.state/profile-mount"
exec > >(tee "$ST/evidence.txt") 2>&1

R() { podman exec -u 0 oc-probe-p "$@"; }
P() { podman exec -u 0 oc-probe-p nsenter --mount=/run/oc-ctl/session.mnt -- "$@"; }
hdr() { printf '\n===== %s\n' "$*"; }
run() { printf '$ %s\n' "$*"; "$@"; printf -- '-> rc=%s\n' "$?"; }
lo_bytes() { R cat /sys/class/net/lo/statistics/rx_bytes; }
pids() { R sh -c 'echo "sunshine=$(pgrep -x sunshine) labwc=$(pgrep -x labwc) Xwayland=$(pgrep -x Xwayland) pipewire=$(pgrep -x pipewire)"'; }
profile_pids() { R sh -c 'for p in /proc/[0-9]*; do awk "/^NSpid:/{exit !(NF>=3)}" $p/status 2>/dev/null && echo -n "${p#/proc/} "; done; echo'; }
view() { # $1 profile
    sed -n '1,/--- mountinfo/p' "$ST/profiles/$1/home/.oc-profile/view.txt" | grep -vE '^(Uid|Gid|CapInh|CapPrm|CapEff|CapAmb)|^--- mountinfo'
    echo "mountinfo (profile view), HOME/library/privileged lines:"
    sed -n '/--- mountinfo/,$p' "$ST/profiles/$1/home/.oc-profile/view.txt" \
        | awk '$5 ~ "^/home/player|^/library|^/run/oc-|^/var/lib/oc-slot|^/tmp|^/dev/shm|^/dev/input|^/dev/hidraw" {for(i=7;$i!="-";i++); print "  " $4, $5, $(i+1), $(i+2)}'
    echo "pads.txt: $(tr '\n' ' ' < "$ST/profiles/$1/home/.oc-profile/pads.txt")"
    echo "xkeylog: $(head -2 "$ST/profiles/$1/home/.oc-profile/xkeylog.log" | tr '\n' ' ')"
}

hdr "lower layer before"
./run.sh lower | tee "$ST/lower-before.txt"

hdr "1. slot up, no profile"
pids
run ./run.sh status p
echo "session ns (P):"
P sh -c 'echo "  /home/player: $(findmnt -n -o SOURCE,FSTYPE /home/player), $(ls -A /home/player | wc -l) entries"
    for d in /run/oc-profiles /run/oc-library /run/oc-host-dev; do echo "  $d: $(ls -A $d | wc -l) entries"; done
    echo "  privileged mounts in P mountinfo: $(grep -cE " /run/oc-(profiles|library|host-dev) " /proc/self/mountinfo)"'
R sh -c 'for p in $(pgrep -x sunshine) $(pgrep -x labwc); do echo "  $(grep -E "^(Name|Uid|CapBnd|NoNewPrivs)" /proc/$p/status | tr -s "\t\n" "  ")"; done'

hdr "pad tagged @oc-probe-p (held 900 s)"
./run.sh pad p 900 >/dev/null; sleep 2
podman logs oc-probe-p 2>&1 | grep '^\[broker\] +' | tail -2

if [ "${CLIENT:-0}" = 1 ]; then
    hdr "Moonlight probe client streaming from slot p"
    ./run.sh client p; sleep 4; ./run.sh client-stream p; sleep 12
    grep -E 'CLIENT CONNECTED|New streaming session started' "$ST/slot-p/.config/sunshine/sunshine.log" | tail -3
fi

hdr "2. pick x (mechanism a)"
before=$(pids); echo "$before"
run ./run.sh pick p x a
sleep 3
run ./run.sh status p
view x
echo "PipeWire nodes (session):"
podman exec -u 1000 -e XDG_RUNTIME_DIR=/tmp/xdg-player oc-probe-p pw-cli ls Node | grep -E 'node.name|media.class' | paste - - | sed 's/^/  /'
echo "x lib-upper: $(ls "$ST/profiles/x/lib-upper")  x HOME: $(ls "$ST/profiles/x/home")"

hdr "3. switch x -> y (mechanism a)"
b0=$(lo_bytes); t0=$(date +%s%N)
run ./run.sh pick p y a
b1=$(lo_bytes); t1=$(date +%s%N)
echo "slot loopback (Sunshine -> client) bytes during the switch: $((b1 - b0)) in $(( (t1 - t0) / 1000000 )) ms"
sleep 3
after=$(pids); echo "$after"
[ "$before" = "$after" ] && echo "session PIDs unchanged" || echo "SESSION PIDS CHANGED"
run ./run.sh status p
view y
echo "x leftovers visible to y? /tmp or /dev/shm left-by-x: $(grep -c 'left-by-x' "$ST/profiles/y/home/.oc-profile/view.txt")"
echo "'/profiles/x' in y's mountinfo: $(grep -c '/profiles/x' "$ST/profiles/y/home/.oc-profile/view.txt")"
echo "oc-lib-x overlay mounted anywhere in the slot (R or P): R=$(R grep -c oc-lib-x /proc/self/mountinfo) P=$(P grep -c oc-lib-x /proc/self/mountinfo)"

hdr "4. fail closed (mechanism a): injected failure at each step, then real mount errors"
for f in proc tmp home library detach drop; do
    printf '$ OC_FAULT=%s ./run.sh pick p x a\n' "$f"
    OC_FAULT=$f ./run.sh pick p x a 2>&1 | grep -v '^\[oc-profile\] stopping\|stopped$'; echo "-> rc=${PIPESTATUS[0]} profile pids: [$(profile_pids)]"
done
mkdir -p "$ST/profiles/bad/home" "$ST/profiles/bad/lib-upper/work"
ln -sfn lib-upper/work "$ST/profiles/bad/lib-work"
echo "(profile 'bad': lib-work -> lib-upper/work, so the kernel rejects the overlay)"
run ./run.sh pick p bad a; echo "profile pids: [$(profile_pids)]"
run ./run.sh pick p nosuch a; echo "profile pids: [$(profile_pids)]"
run ./run.sh status p

hdr "5. mechanism b: pick x, switch to y"
run ./run.sh pick p x b
sleep 3
view x
echo "session PIDs: $(pids)"
run ./run.sh pick p y b
sleep 3
view y
echo "session PIDs: $(pids)"
echo "x leftovers visible to y (b)? $(grep -E '^/tmp:' "$ST/profiles/y/home/.oc-profile/view.txt")"
echo "P mountinfo /home/player + /library lines while y is active:"
P awk '$5 ~ "^/home/player|^/library" {print "  " $4, $5}' /proc/self/mountinfo

hdr "fail closed (mechanism b)"
for f in home library; do
    printf '$ OC_FAULT=%s ./run.sh pick p x b\n' "$f"
    OC_FAULT=$f ./run.sh pick p x b 2>&1 | grep -v 'stopping\|stopped$'; echo "-> rc=${PIPESTATUS[0]} profile pids: [$(profile_pids)]"
    echo "   P /home/player mounts: $(P awk '$5=="/home/player"{print $4}' /proc/self/mountinfo | tr '\n' ' ')"
done
run ./run.sh pick p bad b; echo "profile pids: [$(profile_pids)]"
echo "   P /home/player mounts: $(P awk '$5=="/home/player"{print $4}' /proc/self/mountinfo | tr '\n' ' ')"
echo "stray state: an untracked process in a nested pid ns, then a stray mount on /home/player in P"
podman exec -d -u 0 oc-probe-p setsid unshare --pid --fork sleep 300; sleep 1
run ./run.sh pick p x a; echo "profile pids: [$(profile_pids)]"
R pkill -KILL -f '^sleep 300$'; sleep 1
P mount -t tmpfs stray /home/player
run ./run.sh pick p x a; echo "profile pids: [$(profile_pids)]"
P umount /home/player

hdr "back to mechanism a, then stop"
run ./run.sh pick p x a
run ./run.sh stop p
echo "profile pids: [$(profile_pids)]  session PIDs: $(pids)"
echo "before: $before"

if [ "${CLIENT:-0}" = 1 ]; then
    hdr "stream across all switches"
    grep -E 'CLIENT CONNECTED|CLIENT DISCONNECTED|New streaming session started|Executing \[Desktop\]|Process terminated' "$ST/slot-p/.config/sunshine/sunshine.log" | tail -6
    grep -iE 'disconnect|connection terminated|error' "$ST/moonlight/client.log" | tail -5
    echo "client log lines: $(wc -l < "$ST/moonlight/client.log")"
fi

hdr "lower layer after"
./run.sh lower > "$ST/lower-after.txt"
diff "$ST/lower-before.txt" "$ST/lower-after.txt" && echo "lower layer unchanged (mtime, size, sha256)"
echo "uppers: x=$(ls "$ST/profiles/x/lib-upper" | tr '\n' ' ') y=$(ls "$ST/profiles/y/lib-upper" | tr '\n' ' ')"
