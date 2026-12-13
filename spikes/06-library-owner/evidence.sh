#!/usr/bin/env bash
# Spike phase-1 T3: the full evidence run over the FAKE library (no Steam, no
# game). Two slots, three profiles (a = library owner, b and c = non-owner).
# Output: stdout and spikes/.state/library-owner/evidence.txt.
#
#   ./run.sh build && ./evidence.sh        (starts and stops both slots)
set -uo pipefail
export LC_ALL=C
cd "$(dirname "$0")"
ST="$(cd .. && pwd)/.state/library-owner"
exec > >(tee "$ST/evidence.txt") 2>&1

hdr() { printf '\n===== %s\n' "$*"; }
run() { printf '$ %s\n' "$*"; "$@"; printf -- '-> rc=%s\n' "$?"; }
sess() { ./run.sh status "$1"; }
report() { ./run.sh report "${1:?profile}"; }

hdr "0. environment; fresh state, both slots started"
df -h /home | tail -1
./run.sh down p >/dev/null 2>&1
./run.sh down q >/dev/null 2>&1
./run.sh init >/dev/null
run ./run.sh up p
run ./run.sh up q
sleep 8
podman ps --filter name=oc-lib-owner --format '  {{.Names}} {{.Status}}'

hdr "library lower before (as the slot sees it: read-only bind)"
./run.sh lower p | tee "$ST/lower-before.txt"
./run.sh holders

hdr "1. slot p, session up, no profile"
sess p

hdr "2. RED: profile b, T1 baseline mode 'open' (one overlay lower, writable) -- a game writes its install file"
run ./run.sh pick p b open launch
sleep 2
sess p
report b | sed -n '/--- write tests/,$p'
echo "(the fake appmanifest declares the app fully installed, StateFlags 4, buildid 1 -- the"
echo " closest filesystem-visible analogue of Steam's 'do not update' configuration. The copy-up"
echo " below happened anyway: a Steam-side setting is a promise of the client, not a filesystem"
echo " guarantee.)"
hdr "what landed in b's upper (copy-up: the whole game file, not a delta)"
./run.sh upper b
./run.sh lower p > "$ST/lower-open.txt"
diff "$ST/lower-before.txt" "$ST/lower-open.txt" && echo "lower layer unchanged (mtime, size, sha256)"
run ./run.sh stop p

hdr "3. GREEN: fresh upper for b, profile b in non-owner mode (owner layer : shared library + read-only common)"
run ./run.sh reset b
run ./run.sh pick p b nonowner launch
sleep 2
sess p
report b
hdr "what landed in b's upper (no game files: nothing under common/ was copied up)"
./run.sh upper b
echo "files under b's upper common/: $(find "$ST/profiles/b/lib-upper/common" -type f | wc -l)"
./run.sh lower p > "$ST/lower-guest.txt"
diff "$ST/lower-before.txt" "$ST/lower-guest.txt" && echo "lower layer unchanged (mtime, size, sha256)"
run ./run.sh stop p

hdr "4. owner update: profile a in owner mode -- Steam applying an update"
run ./run.sh pick p a owner update
sleep 2
report a | sed -n '/--- write tests/,$p'
hdr "what landed in a's upper (the owner's committed layer; the other profiles get it as a lower)"
./run.sh upper a
./run.sh lower p > "$ST/lower-owner.txt"
diff "$ST/lower-before.txt" "$ST/lower-owner.txt" && echo "lower layer unchanged (mtime, size, sha256)"
run ./run.sh stop p

hdr "5. non-owner profile after the owner's update: same game, new build, still no copy-up"
run ./run.sh reset b
run ./run.sh pick p b nonowner launch
sleep 2
report b | sed -n '/--- read the installed game/,$p'
./run.sh upper b
echo "files under b's upper common/: $(find "$ST/profiles/b/lib-upper/common" -type f | wc -l)"
run ./run.sh stop p

hdr "6. a non-owner profile cannot apply an update even when its Steam tries"
run ./run.sh reset b
run ./run.sh pick p b nonowner update
sleep 2
report b | sed -n '/--- write tests/,$p'
./run.sh upper b
run ./run.sh stop p

hdr "7. owner update refused while another slot has the library mounted (phase-0 L27)"
run ./run.sh pick p b nonowner launch     # slot p mounts the library as a non-owner
./run.sh pick q c nonowner launch >/dev/null
./run.sh holders
run ./run.sh pick p a owner update        # must refuse: another slot holds the library
sess p
sess q
run ./run.sh stop q
run ./run.sh pick p a owner update        # alone now: allowed
run ./run.sh stop p

hdr "8. fail closed"
run ./run.sh pick p b bogusmode launch
run ./run.sh pick p nosuch nonowner launch
run ./run.sh pick p b owner launch         # owner mode is reserved to the owner profile
mkdir -p "$ST/profiles/bad-overlay/home" "$ST/profiles/bad-overlay/lib-upper/work"
ln -sfn lib-upper/work "$ST/profiles/bad-overlay/lib-work"
echo "(profile 'bad-overlay': lib-work -> lib-upper/work, so the kernel rejects the library overlay)"
run ./run.sh pick p bad-overlay nonowner launch
for f in home library detach; do
    printf '$ OC_FAULT=%s ./run.sh pick p a owner launch\n' "$f"
    OC_FAULT=$f ./run.sh pick p a owner launch 2>&1 | grep -v 'no active profile'
    echo "-> rc=${PIPESTATUS[0]}  $(./run.sh status p | sed -n 's/^active: /active: /p')"
done
run ./run.sh status p

hdr "9. session untouched: same PIDs as section 1"
sess p

hdr "library lower after everything"
./run.sh lower p > "$ST/lower-after.txt"
diff "$ST/lower-before.txt" "$ST/lower-after.txt" && echo "lower layer unchanged (mtime, size, sha256)"
hdr "state kept as evidence"
for p in a b c; do
    printf '  upper %s: %s  files under common/: %s\n' "$p" \
        "$(du -sh "$ST/profiles/$p/lib-upper" 2>/dev/null | cut -f1)" \
        "$(find "$ST/profiles/$p/lib-upper/common" -type f 2>/dev/null | wc -l)"
done
echo "  archived upper dirs (one per phase/reset): $(ls -d "$ST"/profiles/*/lib-upper.2* 2>/dev/null | wc -l)"
du -sh --exclude=work "$ST"
run ./run.sh down q
run ./run.sh down p
podman ps --filter name=oc-lib-owner --format '  {{.Names}} {{.Status}}'
echo "slots stopped"
