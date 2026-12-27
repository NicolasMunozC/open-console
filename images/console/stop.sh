#!/bin/bash
# Shared source-client shutdown wrapper (T11). The single implementation lives
# in oc-game-watch --client-stop and is shared by the long-lived watcher (after
# the game ends or is closed) and by oc-profile stop / container stop.
set -u
exec /usr/local/bin/oc-game-watch --client-stop "$@"
