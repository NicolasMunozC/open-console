# ADR 0003: `ocd` announces consoles from the host through Avahi D-Bus

Date: 2026-12-23 · Status: accepted · Evidence: L49, T8a (`crates/ocd/src/discovery.rs`, `crates/ocd/tests/discovery.rs`)

## Context

Moonlight should list each running console on the LAN without typing `<PC LAN IP>:<port>`. The phase-1 design first proposed mounting the host Avahi socket into each slot. That socket (`/run/avahi-daemon/socket`) only resolves names; publishing services goes through Avahi's D-Bus API (`org.freedesktop.Avahi`, `EntryGroupNew`/`AddService`/`Commit`). Giving a slot access to publishing would mean exposing the system bus or a publishing proxy to a sandbox with no need to publish anything.

## Decision

1. **Publish from `ocd` on the host**, not from the slot. `ocd serve` connects to the system bus with `zbus` (MIT, tokio feature) and creates one Avahi entry group per running console whose Sunshine session is ready: service `_nvstream._tcp`, instance name = the console's configured `name` (truncated to 63 UTF-8 bytes for the announced label; collisions use Avahi's `GetAlternativeServiceName` flow), port = the console's stored base port, empty TXT (Moonlight/Sunshine discovery uses the service type, instance name and SRV port; no secret belongs in TXT).
2. **Only LAN interfaces, IPv4.** The slot publishes IPv4 ports (`crates/ocd/src/runtime.rs`), so each service is added per selected interface with `AVAHI_PROTO_INET`. Interfaces are selected without privileges from up, non-loopback interfaces with usable IPv4 and an Ethernet/Wi-Fi (or physical-backed bridge/bond/VLAN) device; loopback, container bridges, and VPN/tunnel interfaces are excluded, and the default-route interface is ordered first. A cheap periodic scan follows interface changes.
3. **Lifecycle follows the console.** Announce when the console is running and its Sunshine session is ready; withdraw on stop, container crash, console removal, or daemon exit (the D-Bus connection drops, so a `SIGKILL`ed `ocd` leaves nothing published). A restarted daemon rebuilds from running containers and re-announces them. Avahi restarts are detected via `NameOwnerChanged` and re-published.
4. **Discovery is optional and never blocks consoles.** A missing Avahi or system bus leaves the console fully usable: one clear log line per outage, retry with exponential backoff, and an additive `discovery` object in `GET /status` (and `ocd status` lines) with `announced`/`unavailable` states and reasons. `[discovery] enabled = false` in `config.toml` opts out. The slot sees no Avahi socket, no D-Bus, and no new mounts, and `images/` does not change.

## Alternatives considered

| Alternative | Why not |
| --- | --- |
| Mount the Avahi socket into each slot | It only resolves names, not publishes; mounting a publishing path would expose the host system bus or add a proxy to every slot. A hostile slot could publish arbitrary mDNS records |
| Run Avahi inside each slot | Needs mDNS networking/multicast in every slot, duplicates daemons, conflicts on the host's mDNS port, and still leaks the LAN publication capability into the sandbox |
| Let each Sunshine publish its own mDNS | Sunshine inside the slot has no Avahi daemon (logs `Failed to create client: Daemon not running`); giving it one reopens the isolation issue above |

## Verification

`crates/ocd/tests/discovery.rs` drives `ocd serve` against a private `dbus-daemon` and a fake Avahi service: announce on LAN interfaces, withdraw on stop/crash/removal, re-announce on daemon restart and Avahi restart, missing Avahi and missing system bus, collision flow, long/odd names, disabled opt-out, and that slot API output does not include discovery. Tests never talk to the real system bus or publish on the real LAN; `crates/ocd/tests/common/mod.rs` points `DBUS_SYSTEM_BUS_ADDRESS` at a dead private socket for every test process.
