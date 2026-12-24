#!/usr/bin/env bash
# Spike 07: build a throwaway image over localhost/open-console:dev, start one
# product-shaped slot (headless labwc + launcher in the session, game in the
# profile namespace) and run every check. Prints PASS/FAIL per point.
#
# Usage: ./run.sh [all|build|run]   (default all)
# Env: KEEP_IMAGE=1 keeps the spike image for a rerun; KEEP_CONTAINER=1 keeps
# the container/logs on failure (use with care; default removes everything).
set -euo pipefail
cd "$(dirname "$0")"

MODE="${1:-all}"
BASE_IMAGE=localhost/open-console:dev
IMAGE=localhost/open-console-launcher-window:spike7
NAME="oc-launcher-window-$$-${RANDOM}"
TMP=$(mktemp -d)
DANGLING_BEFORE="$TMP/dangling-before"
DANGLING_AFTER="$TMP/dangling-after"
CONTAINER_STARTED=0
BUILD_DONE=0

cleanup() {
    local rc=$?
    set +e
    if [ "$CONTAINER_STARTED" = 1 ] && [ "${KEEP_CONTAINER:-0}" != 1 ]; then
        podman rm -f "$NAME" >/dev/null 2>&1 || true
        for _ in $(seq 1 40); do
            podman container exists "$NAME" >/dev/null 2>&1 || break
            sleep 0.1
        done
    fi
    if [ "${KEEP_CONTAINER:-0}" = 1 ] && [ "$CONTAINER_STARTED" = 1 ]; then
        printf '[spike] kept container %s; logs: podman logs %s\n' "$NAME" "$NAME" >&2
    fi
    if [ "${KEEP_IMAGE:-0}" != 1 ] && [ "$BUILD_DONE" = 1 ]; then
        podman rmi -f "$IMAGE" >/dev/null 2>&1 || true
    fi
    if [ -f "$DANGLING_BEFORE" ]; then
        podman images -q --filter dangling=true 2>/dev/null | sort -u >"$DANGLING_AFTER" || true
        while IFS= read -r img; do
            [ -n "$img" ] || continue
            if ! grep -qxF "$img" "$DANGLING_BEFORE"; then
                podman rmi -f "$img" >/dev/null 2>&1 || true
            fi
        done <"$DANGLING_AFTER"
    fi
    if [ "${KEEP_CONTAINER:-0}" != 1 ]; then
        podman unshare rm -rf "$TMP" >/dev/null 2>&1 || rm -rf "$TMP" >/dev/null 2>&1 || true
    fi
    exit "$rc"
}
trap cleanup EXIT

podman images -q --filter dangling=true 2>/dev/null | sort -u >"$DANGLING_BEFORE" || true

if [ "$MODE" = all ] || [ "$MODE" = build ]; then
    printf '[spike] building %s from %s\n' "$IMAGE" "$BASE_IMAGE"
    podman build -t "$IMAGE" . >"$TMP/build.log" 2>&1 || { cat "$TMP/build.log" >&2; exit 1; }
    BUILD_DONE=1
fi
if [ "$MODE" = build ]; then
    echo '[spike] build ok'
    exit 0
fi
if ! podman image exists "$IMAGE"; then
    printf '[spike] missing image %s (run ./run.sh build)\n' "$IMAGE" >&2
    exit 1
fi
BUILD_DONE=1

STATE="$TMP/state"
PROFILES="$TMP/profiles"
LIB="$TMP/library"
HOSTDEV="$TMP/hostdev"
mkdir -p "$STATE" "$PROFILES/a/home" "$PROFILES/a/lib-upper" "$PROFILES/a/lib-work" \
    "$LIB/common/FakeGame" "$LIB/compatdata" "$LIB/shadercache" "$HOSTDEV/input"
printf 'profile a\n' >"$PROFILES/a/home/IDENTITY"
printf 'fake game\n' >"$LIB/common/FakeGame/game.bin"
cat >"$LIB/appmanifest_332310.acf" <<'EOF'
"AppState"
{
	"appid"		"332310"
	"name"		"LEGO Worlds"
	"StateFlags"	"4"
	"buildid"	"1"
	"installdir"	"FakeGame"
}
EOF
cat >"$LIB/libraryfolders.vdf" <<'EOF'
"libraryfolders"
{
	"0"
	{
		"path"		"/library"
	}
}
EOF
printf 'HOST-DEV-SENTINEL\n' >"$HOSTDEV/SENTINEL"

printf '[spike] starting slot container %s\n' "$NAME"
podman run -d --name "$NAME" \
    --userns=keep-id --user 0 --security-opt no-new-privileges \
    --cap-add SYS_ADMIN --init --network=none \
    --shm-size=1g --ulimit host \
    -e OC_CONSOLE=7 -e OC_PORT=29589 -e OC_NAME="Open Console Spike 7" \
    -e OC_SLOT_TAG=oc-console-7 -e OC_SLOT_GID=2017 \
    -e WLR_RENDERER=pixman \
    -v "$STATE:/var/lib/oc-slot" \
    -v "$PROFILES:/run/oc-profiles" \
    -v "$LIB:/run/oc-library:ro" \
    -v "$HOSTDEV:/run/oc-host-dev:ro" \
    "$IMAGE" >/dev/null
CONTAINER_STARTED=1

ready=0
for _ in $(seq 1 300); do
    if podman exec -u 0 "$NAME" sh -euc \
        '[ -s /run/oc-ctl/session.ready ] && [ -e /run/oc-ctl/session.pinned ] && [ -e /run/oc-ctl/session.pidns ]' >/dev/null 2>&1; then
        ready=1
        break
    fi
    if [ "$(podman inspect -f '{{.State.Running}}' "$NAME" 2>/dev/null || echo false)" != true ]; then
        echo '[spike] container exited before session ready' >&2
        podman logs "$NAME" >&2 || true
        exit 1
    fi
    sleep 0.1
done
if [ "$ready" != 1 ]; then
    echo '[spike] session did not become ready' >&2
    podman logs "$NAME" >&2 || true
    podman exec -u 0 "$NAME" sh -c 'cat /var/lib/oc-slot/session/logs/labwc.log /var/lib/oc-slot/session/launcher.log 2>/dev/null' >&2 || true
    exit 1
fi

printf '[spike] session ready; running checks\n'
set +e
podman exec -u 0 "$NAME" /usr/local/bin/oc-spike-check
rc=$?
set -e
if [ "$rc" != 0 ]; then
    printf '[spike] checks failed (rc=%s)\n' "$rc" >&2
    if [ "${KEEP_CONTAINER:-0}" != 1 ]; then
        podman exec -u 0 "$NAME" sh -c 'tail -n 80 /var/lib/oc-slot/session/launcher.log 2>/dev/null' >&2 || true
    fi
fi
exit "$rc"
