#!/bin/bash
# Compatibility wrapper; the capped log helper is the compiled oc-log-cap.
exec /usr/local/lib/oc-log-cap "$@"
