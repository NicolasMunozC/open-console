#!/bin/sh
# Spike 07: source-adapter-style wrapper that starts the game detached and
# exits immediately (so the game is reparented and has no surviving wrapper).
setsid "$@" >/dev/null 2>&1 &
exit 0
