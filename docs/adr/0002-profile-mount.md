# ADR 0002: Profiles mount into a running slot through a per-profile mount and pid namespace

Date: 2026-12-13 · Status: Proposed · Evidence: `docs/spikes/04-profile-mount.md`, `spikes/04-profile-mount/`, `odd/tasks/phase-1-remote-session.md` T1 (S3, S8)

## Context

S3: a client's isolated session (video, audio, gamepads) exists first. The player then picks a profile, and the daemon builds that profile's sandbox (accounts, saves, Steam) **inside the same session**, so picking a profile never means reconnecting to another port. S8: the desktop is untouched, and the real Steam library is only ever a read-only overlay lower layer.

The phase-0 slots mount the profile's HOME at container start (ADR 0001). A slot (rootless Podman, `--userns=keep-id`, `no-new-privileges`) already has:

- a root of its user namespace with `CAP_SYS_ADMIN` (namespaced) for the T3 input broker;
- a session namespace with the host `/dev` view detached;
- a session that runs as uid 1000 with an empty bounding set and no_new_privs.

## Decision

1. **The container's first mount namespace R belongs to the slot's root.** It holds every privileged view:
   - the host `/dev` (broker only);
   - the profile store (every profile's HOME and library upper);
   - the shared library (overlay lower);
   - `/run/oc-ctl` (0700).

   The slot runs with `podman run --init`, so `podman exec` lands in R.
2. **The session (labwc, Xwayland, PipeWire, Sunshine) runs in a slave namespace P** with all privileged views detached (fail closed if any stays). `HOME` is the slot state dir, never a profile. `/home/player` is an empty tmpfs.
3. **A profile is a new mount namespace (slave of R) plus a new pid namespace**, created by the slot's root. Inside it, before dropping privileges, the root does the following, and any failure exits before a profile process exists:
   - it mounts a fresh `/proc` and moves podman's masks onto it;
   - it gives the profile a private `/tmp` (with the session's X11 and runtime-dir sockets bound in) and a private `/dev/shm`;
   - it binds the profile's HOME on `/home/player`;
   - it mounts the profile's library overlay (`userxattr`, read-only lower, per-profile upper);
   - it detaches the profile store, the library lower, the host `/dev` and the slot state, and checks that.

   It then signals "ready" and drops to uid 1000 with the slot group, `--inh-caps=-all --bounding-set=-all --no-new-privs`.
4. **Gamepads reach the profile through mount propagation.** The broker stages each tagged event node in a root-only directory, verifies it (major:minor and tag), moves the verified bind mount to `/dev/.oc-input/eventN` under R's shared `/dev`, and publishes it atomically as a symlink at `/dev/input/eventN` (removal unlinks the symlink first, then unmounts). Both P, every profile namespace and nested pressure-vessel/bwrap `/dev` binds receive the mount and the directory event, so hot-plug arrives without any per-profile step and an inotify watcher on `/dev/input` sees one `IN_CREATE` with the working character device behind it (L24).
5. **Switching profiles** works like this:
   - `SIGKILL` the pid-namespace init, after a graceful app shutdown in the product; the kernel kills the whole profile.
   - Wait until no process is in a nested pid namespace. The mount namespace and its mounts disappear with it.
   - Then create the next profile.

   Sunshine, labwc and PipeWire keep running, so the stream continues (observed: same PIDs, client connected throughout).
6. **Fail closed.** `pick` returns non-zero and starts nothing if:
   - the profile store entry is missing;
   - any mount, detach or check fails;
   - the session did not reach uid 1000 with no_new_privs and an empty bounding set;
   - untracked profile processes or extra mounts in P exist from an earlier failure.

   A failed `pick` leaves the slot with the session up and no profile.

## What `ocd` must call

`ocd` stays outside the container and only calls the slot's root:

| Operation | Call | Result |
| --- | --- | --- |
| Start a slot | `podman run --init … --cap-add SYS_ADMIN -v <host /dev>:/run/oc-host-dev:ro -v <profile store>:/run/oc-profiles -v <library>:/run/oc-library:ro -v <slot state>:/var/lib/oc-slot …` | Session up, no profile |
| Pick a profile | `podman exec -u 0 <slot> oc-profile pick <id>` | 0 = profile session running as uid 1000. Non-zero = nothing started (rc 3: not in the store, rc 4: mount or start failed, rc 5: stray state) |
| Leave a profile | `podman exec -u 0 <slot> oc-profile stop` | Profile processes gone, its mounts gone |
| Inspect | `podman exec -u 0 <slot> oc-profile status` | Active profile and its processes |

In the product, `oc-profile` becomes a small in-container helper (Rust or shell) with a fixed argument set, invoked over `podman exec` (or a root-only socket in R). It owns the reservation check from S7 together with `ocd`: `ocd` reserves the profile before `pick` and releases it after `stop` or a failed `pick`. The mount layout should be passed as fixed paths, never as free-form arguments.

## Privileges that stay in the container root

- `CAP_SYS_ADMIN` in the slot's user namespace only. It is needed for `unshare --mount --pid`, bind and overlay mounts, `mount --move`, and the broker. `no-new-privileges` stays on the whole container.
- No `CAP_SYS_PTRACE`. Because of that, root cannot open `/proc/<player pid>/ns/*`. The session's mount namespace is pinned at `/run/oc-ctl/session.mnt` while it is still root, and profile processes are found by the `NSpid` field of `/proc/<pid>/status`.
- The player session and all profile processes have uid 1000, `CapBnd 0` and `NoNewPrivs 1`.

## Alternatives considered

| Alternative | Why not |
| --- | --- |
| **`open_tree`/`fsmount` + `move_mount` into the session namespace P** (built and tested) | Works (HOME, overlay, pads, X11). But profile processes then share P: they see the slot state (Sunshine's private key was readable as uid 1000), the session's `/proc` entries, and `/tmp` and `/dev/shm` left by the previous profile (observed). Unmount is explicit and can fail with `EBUSY`. Needs the new-mount-API helper and a pinned namespace. Keep it for mounting into the session itself, if that is ever needed |
| One container per profile (phase-0 style), restarted on pick | Restarts Sunshine and the stream on every pick, or needs a second port. Contradicts S3 |
| Profile HOME as a podman volume added to a running container | Podman cannot add mounts to a running container |
| `unshare --mount-proc` | Silently drops podman's `/proc` masks (observed). Replaced by moving the masks onto the new proc |
| Bind the whole profile store and rely on file permissions | All profiles share uid 1000, so permissions cannot separate them |

## Consequences

- **Positive:**
  - Profile picking and switching are cheap, need no reconnect, and leave the session untouched.
  - Profiles never see each other, the slot state, the host `/dev` or the library lower.
  - The library overlay composes with the T3 owner-update work (S5): the overlay is just another mount in the profile namespace.
- **Negative / work for phase 1:**
  - Stopping must become graceful for Steam (shutdown request, timeout, then kill).
  - Steam's pressure-vessel (nested namespaces) inside the profile namespace is unverified.
  - The profile shares these with the session:
    - the network namespace (Sunshine web UI on loopback, S10);
    - SysV IPC;
    - the X11 and Wayland servers;
    - `/dev/uhid` (S10, hostile-slot gap unchanged).
  - Login mode (one-time Steam sign-in on the desktop) must use the same profile mechanism instead of mounting the HOME at container start.
  - Files that the slot's root creates through the store (overlay `work/`) belong to a host subuid. `ocd` must delete profile state with `podman unshare`.
