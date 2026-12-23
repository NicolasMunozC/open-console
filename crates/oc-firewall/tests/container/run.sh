#!/bin/sh
# Ignored real-firewall container test (T8b). Runs real ufw and real firewalld
# inside rootless Podman containers with their own network namespace and
# NET_ADMIN inside that namespace only. Never touches the host firewall.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../.." && pwd)
bin=${OCF_TEST_BIN:-"$repo/target/debug/oc-firewall"}
if [ ! -x "$bin" ]; then
  echo "missing $bin; run cargo build -p oc-firewall first" >&2
  exit 1
fi
command -v podman >/dev/null 2>&1 || {
  echo "podman is required for the container firewall test" >&2
  exit 1
}
podman image exists localhost/open-console:dev || {
  echo "missing base image localhost/open-console:dev (build it per docs/FIRST-RUN.md)" >&2
  exit 1
}

before_dangling=$(podman images --filter dangling=true --format '{{.ID}}' 2>/dev/null | sort || true)
container_names=""
cleanup() {
  for name in $container_names; do
    podman rm -f "$name" >/dev/null 2>&1 || true
  done
  podman rmi -f oc-firewall-test:tools >/dev/null 2>&1 || true
  podman rmi -f localhost/oc-firewall-test:tools >/dev/null 2>&1 || true
  after_dangling=$(podman images --filter dangling=true --format '{{.ID}}' 2>/dev/null | sort || true)
  for id in $after_dangling; do
    case " $before_dangling " in
      *" $id "*) ;;
      *) podman rmi -f "$id" >/dev/null 2>&1 || true ;;
    esac
  done
}
trap cleanup EXIT INT TERM

podman build --network=host -t oc-firewall-test:tools "$here" >/dev/null

run_case() {
  backend=$1
  name="oc-firewall-test-${backend}-$$"
  container_names="$container_names $name"
  podman run --rm --name "$name" --cap-add NET_ADMIN --cap-add SYS_RESOURCE \
    --entrypoint /usr/sbin/python3 \
    -v "$bin:/usr/lib/open-console/oc-firewall:ro" \
    -v "$here/check.py:/test/check.py:ro" \
    oc-firewall-test:tools /test/check.py "$backend"
  container_names=""
}

run_case ufw
run_case firewalld
run_case raw
echo "container firewall test: all checks passed"
