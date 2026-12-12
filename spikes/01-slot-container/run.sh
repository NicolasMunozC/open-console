#!/usr/bin/env bash
# Spike T1: build and run one slot container rootless with the NVIDIA GPU via CDI.
# Usage: ./run.sh build | up [port] | logs | down
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=localhost/open-console-slot:spike
NAME=oc-slot-spike

case "${1:-}" in
    build) podman build -t "$IMAGE" . ;;
    up)
        podman run -d --rm --name "$NAME" \
            --userns=keep-id \
            --device nvidia.com/gpu=all \
            --network=host \
            -e SLOT_PORT="${2:-48989}" \
            "$IMAGE"
        ;;
    logs) podman logs -f "$NAME" ;;
    down) podman stop -t 5 "$NAME" ;;
    *) echo "usage: $0 build | up [port] | logs | down" >&2; exit 2 ;;
esac
