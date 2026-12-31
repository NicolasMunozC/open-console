#!/bin/sh
# Checked-in fake podman used by tests. Tests never write this file; each test
# creates a symlink named `podman` in its own temp dir pointing here, and the
# per-test state lives in siblings of the symlink (argv.log and control/).
set -u
original_parent=${PPID:-0}
self_dir=$(cd "$(dirname "$0")" && pwd)
log="$self_dir/argv.log"
control="$self_dir/control"
lock_tries=0
got_lock=0
while ! mkdir "$log.lock" 2>/dev/null; do
  lock_tries=$((lock_tries+1))
  kill -0 "$original_parent" 2>/dev/null || exit 1
  [ -d "$control" ] || exit 1
  [ "$lock_tries" -ge 300 ] && break
  sleep 0.01
done
if [ -d "$log.lock" ] && [ "$lock_tries" -lt 300 ]; then got_lock=1; fi
{
  printf 'BEGIN\n'
  for a in "$@"; do printf '%s\n' "$a"; done
  printf 'END\n'
} >> "$log"
[ "$got_lock" = 1 ] && rmdir "$log.lock" 2>/dev/null || true

resolve_container_dir() {
  arg=$1
  if [ -d "$control/containers/$arg" ]; then
    printf '%s\n' "$control/containers/$arg"
    return 0
  fi
  for d in "$control/containers"/*; do
    [ -d "$d" ] || continue
    if [ -f "$d/id" ] && [ "$(cat "$d/id" 2>/dev/null)" = "$arg" ]; then
      printf '%s\n' "$d"
      return 0
    fi
  done
  return 1
}

remove_container_dir() {
  d=$1
  [ -d "$d" ] || return 0
  if [ -d "$d/labels" ]; then
    for f in "$d/labels"/*; do
      [ -f "$f" ] && rm -f "$f" 2>/dev/null
    done
    rmdir "$d/labels" 2>/dev/null || true
  fi
  rm -f "$d/running" "$d/status" "$d/id" 2>/dev/null || true
  rmdir "$d" 2>/dev/null || true
}

maybe_gate() {
  if [ -f "$control/$1.gate" ]; then
    : > "$control/$1.started"
    gate_tries=0
    while [ -f "$control/$1.gate" ]; do
      [ -d "$control" ] || exit 1
      gate_tries=$((gate_tries+1))
      if [ "$gate_tries" -ge 600 ]; then
        printf 'fake podman: gate %s timed out\n' "$1" >&2
        exit 1
      fi
      sleep 0.05
    done
  fi
}

maybe_sleep() {
  if [ -f "$control/$1.sleep" ]; then
    sleep "$(cat "$control/$1.sleep")"
    : > "$control/$1.completed-sleep"
  fi
}

mutate_library() {
  if [ -f "$control/mutate-src" ] && [ -f "$control/mutate-dest" ]; then
    cat "$control/mutate-src" > "$(cat "$control/mutate-dest")"
  fi
}

cmd=$1
shift
case "$cmd" in
  image)
    maybe_gate "image"
    maybe_sleep "image"
    rc=$(cat "$control/image.rc" 2>/dev/null || printf '0')
    [ -f "$control/image.stderr" ] && cat "$control/image.stderr" >&2
    if [ -f "$control/image.orphan" ]; then
      setsid sleep 1 &
    fi
    if [ "${1:-}" = "inspect" ] && [ "$rc" = "0" ]; then
      if [ -f "$control/image.contract" ]; then
        cat "$control/image.contract"
      else
        printf '5'
      fi
    fi
    exit "$rc"
    ;;
  run)
    name=""; labels_tmp=""; prev=""
    for a in "$@"; do
      if [ "$prev" = "--name" ]; then name=$a; fi
      if [ "$prev" = "--label" ]; then labels_tmp="$labels_tmp$a
"; fi
      prev=$a
    done
    make_container() {
      d="$control/containers/$name"
      mkdir -p "$d/labels"
      id=$(cat "$control/run.id" 2>/dev/null || printf 'id-%s' "$name")
      printf '%s' "$id" > "$d/id"
      printf '1\n' > "$d/running"
      printf '%s' "$labels_tmp" | while IFS= read -r kv; do
        [ -n "$kv" ] || continue
        key=${kv%%=*}
        val=${kv#*=}
        printf '%s' "$val" > "$d/labels/$key"
      done
      if [ -f "$control/run.status" ]; then
        cp "$control/run.status" "$d/status"
        rm -f "$d/running"
      fi
    }
    if [ -f "$control/run.rc" ]; then
      rc=$(cat "$control/run.rc")
    elif [ -n "$name" ] && [ -d "$control/containers/$name" ]; then
      printf 'Error: name "%s" is already in use\n' "$name" >&2
      exit 125
    else
      rc=0
    fi
    [ -f "$control/run.stderr" ] && cat "$control/run.stderr" >&2
    if [ -f "$control/run.prebuild" ] && [ -n "$name" ] && [ ! -d "$control/containers/$name" ]; then
      make_container
    fi
    maybe_gate "run"
    maybe_sleep "run"
    mutate_library
    if [ "$rc" = "0" ] && [ -n "$name" ] && [ ! -d "$control/containers/$name" ]; then
      make_container
    fi
    if [ -f "$control/run.orphan" ]; then
      setsid sleep 1 &
    fi
    if [ "$rc" = "0" ]; then cat "$control/containers/$name/id" 2>/dev/null || printf 'fakecontainerid\n'; fi
    exit "$rc"
    ;;
  exec)
    maybe_gate "exec"
    maybe_sleep "exec"
    cname=""; sub=""; prev=""; found=0
    for a in "$@"; do
      if [ "$a" = "oc-profile" ]; then
        cname=$prev
        found=1
        continue
      fi
      if [ "$found" = 1 ] && [ -z "$sub" ]; then sub=$a; fi
      prev=$a
    done
    if [ "$found" != 1 ]; then
      printf 'Error: no such container\n' >&2
      exit 125
    fi
    dir=$(resolve_container_dir "$cname") || {
      printf 'Error: no such container: %s\n' "$cname" >&2
      exit 125
    }
    cname=$(basename "$dir")
    if [ ! -f "$dir/running" ]; then
      printf 'Error: container %s is not running\n' "$cname" >&2
      exit 125
    fi
    maybe_gate "oc-profile.$sub"
    maybe_sleep "oc-profile.$sub"
    mutate_library
    rc=$(cat "$control/oc-profile.$sub.rc" 2>/dev/null || printf '0')
    if [ "$rc" != "0" ]; then
      if [ -f "$control/oc-profile.$sub.stderr" ]; then
        cat "$control/oc-profile.$sub.stderr" >&2
      else
        printf '[oc-profile] fake %s failure\n' "$sub" >&2
      fi
      exit "$rc"
    fi
    if [ "$sub" = "status" ]; then
      if [ -f "$control/status-$cname.json" ]; then
        cat "$control/status-$cname.json"
      elif [ -f "$control/status.json" ]; then
        cat "$control/status.json"
      else
        printf '{"profile":null,"running":false,"session_ready":true,"busy":false}\n'
      fi
    elif [ -f "$control/oc-profile.$sub.stdout" ]; then
      cat "$control/oc-profile.$sub.stdout"
    fi
    exit 0
    ;;
  stop)
    printf '%s\n' "$$" > "$control/stop.pid"
    arg=""
    for a in "$@"; do arg=$a; done
    dir=""
    if dir=$(resolve_container_dir "$arg" 2>/dev/null); then
      # Real Podman reports Running=false with Status=stopping as soon as
      # graceful stop begins (captured with podman 6.2.1).
      printf 'stopping\n' > "$dir/status"
      rm -f "$dir/running"
    fi
    maybe_gate "stop"
    maybe_sleep "stop"
    if [ -f "$control/stop.rc" ]; then
      rc=$(cat "$control/stop.rc")
    elif [ -n "${dir:-}" ]; then
      rc=0
    else
      rc=125
    fi
    if [ -f "$control/stop.stderr" ]; then
      cat "$control/stop.stderr" >&2
    elif [ "$rc" = "125" ]; then
      printf 'Error: no such container: %s\n' "$arg" >&2
    fi
    if [ "$rc" = "0" ]; then
      if [ -f "$control/stop.keep" ]; then
        if [ -n "${dir:-}" ] && [ -d "$dir" ]; then
          printf 'exited\n' > "$dir/status"
          rm -f "$dir/running"
        fi
      else
        [ -n "${dir:-}" ] && remove_container_dir "$dir"
      fi
    elif [ -n "${dir:-}" ] && [ -d "$dir" ]; then
      # Failed stop leaves the container running again.
      printf 'running\n' > "$dir/status"
      : > "$dir/running"
    fi
    exit "$rc"
    ;;
  container)
    sub=$1
    shift
    case "$sub" in
      exists)
        maybe_gate "container-exists"
        maybe_sleep "container-exists"
        if [ -f "$control/container-exists.rc" ]; then
          [ -f "$control/container-exists.stderr" ] && cat "$control/container-exists.stderr" >&2
          exit "$(cat "$control/container-exists.rc")"
        fi
        name=$1
        if [ -d "$control/containers/$name" ]; then exit 0; fi
        exit 1
        ;;
      inspect)
        maybe_gate "container-inspect"
        maybe_sleep "container-inspect"
        if [ -f "$control/container-inspect.rc" ]; then
          [ -f "$control/container-inspect.stderr" ] && cat "$control/container-inspect.stderr" >&2
          exit "$(cat "$control/container-inspect.rc")"
        fi
        arg=$1
        dir=$(resolve_container_dir "$arg") || {
          printf 'Error: no such container: %s\n' "$arg" >&2
          exit 125
        }
        cname=$(basename "$dir")
        id=$(cat "$dir/id" 2>/dev/null || printf 'id-%s' "$cname")
        if [ -f "$dir/status" ]; then
          status=$(cat "$dir/status")
        elif [ -f "$dir/running" ]; then
          status=running
        else
          status=exited
        fi
        running=false
        [ "$status" = "running" ] && running=true
        labels=""
        if [ -d "$dir/labels" ]; then
          for f in "$dir/labels"/*; do
            [ -f "$f" ] || continue
            key=${f##*/}
            val=$(cat "$f")
            [ -n "$labels" ] && labels="$labels,"
            labels="$labels\"$key\":\"$val\""
          done
        fi
        printf '[{"Id":"%s","Name":"%s","State":{"Running":%s,"Status":"%s"},"Config":{"Labels":{%s}}}]\n' \
          "$id" "$cname" "$running" "$status" "$labels"
        exit 0
        ;;
    esac
    exit 2
    ;;
  rm)
    maybe_gate "rm"
    maybe_sleep "rm"
    arg=""
    for a in "$@"; do arg=$a; done
    rc=$(cat "$control/rm.rc" 2>/dev/null || printf '0')
    if [ "$rc" = "0" ] && [ ! -f "$control/rm.keep" ]; then
      dir=$(resolve_container_dir "$arg" 2>/dev/null || true)
      [ -n "${dir:-}" ] && remove_container_dir "$dir"
    fi
    [ -f "$control/rm.stderr" ] && cat "$control/rm.stderr" >&2
    exit "$rc"
    ;;
  logs)
    maybe_gate "logs"
    maybe_sleep "logs"
    rc=$(cat "$control/logs.rc" 2>/dev/null || printf '0')
    if [ -f "$control/logs.txt" ]; then cat "$control/logs.txt"; else printf 'fake log\n'; fi
    [ -f "$control/logs.stderr" ] && cat "$control/logs.stderr" >&2
    exit "$rc"
    ;;
  ps)
    maybe_gate "ps"
    maybe_sleep "ps"
    rc=$(cat "$control/ps.rc" 2>/dev/null || printf '0')
    [ -f "$control/ps.out" ] && cat "$control/ps.out"
    [ -f "$control/ps.stderr" ] && cat "$control/ps.stderr" >&2
    exit "$rc"
    ;;
  events)
    echo $$ > "$control/events.pid"
    printf 'start\n' >> "$control/events.starts"
    event_tries=0
    while :; do
      [ -d "$control" ] || exit 0
      kill -0 "$original_parent" 2>/dev/null || exit 0
      event_tries=$((event_tries+1))
      if [ "$event_tries" -ge 600 ]; then
        exit 0
      fi
      if [ -f "$control/events.exit" ]; then
        rm -f "$control/events.exit"
        exit 0
      fi
      if [ -f "$control/events.emit" ]; then
        cat "$control/events.emit"
        rm -f "$control/events.emit"
      fi
      sleep 0.05
    done
    ;;
esac
printf 'fake podman: unsupported command %s\n' "$cmd" >&2
exit 2
