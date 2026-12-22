# `ocd` configuration

`ocd` stores its configuration in TOML:

- `$XDG_CONFIG_HOME/open-console/config.toml` when `XDG_CONFIG_HOME` is set and absolute. A relative `XDG_CONFIG_HOME` is ignored per the XDG spec and falls back to `HOME`.
- Otherwise `$HOME/.config/open-console/config.toml`.

A missing file means an empty configuration. Read-only commands (`profile list`, `console list`, `help`, `--version`) never create the directory or the file.

## Format

```toml
[[profiles]]
id = "a"
name = "Profile A"
home = "/home/example/profiles/a"

[[profiles]]
id = "b"
name = "Profile B"
home = "/home/example/profiles/b"

[[consoles]]
index = 1
name = "Open Console 1"
port = 49289

[[consoles]]
index = 2
name = "Living room"
port = 49389
```

- `profiles`: registered in place. A profile is an existing directory used as the sandbox `HOME`; `ocd` never copies, moves or writes to it.
  - `id`: 1–32 characters of `a-z`, `0-9`, `-` or `_`, starting with a letter or digit. Ids are used later as container and path components.
  - `name`: non-empty, no control characters.
  - `home`: absolute path. `profile add` requires it to exist as a directory. The same canonical directory cannot be used by two profiles, and profile homes must not be nested inside one another; both rules apply on load and in `profile add`.
- `consoles`: one entry per console.
  - `index`: console number, 1–163.
  - `name`: non-empty, no control characters. Defaults to `Open Console <index>`.
  - `port`: stored Sunshine base port. Assigned once at creation and used as stored; `ocd` never recalculates it. Removing or adding other consoles never changes it.

Unknown fields, duplicate profile ids, duplicate console indexes, duplicate or overlapping console port blocks, equal or nested profile homes and invalid values are all rejected on load with an `ocd: invalid config <path>: ...` message. An invalid file is never overwritten.

## Port allocation

Console `n` uses base port `49289 + 100 * (n - 1)` (49289, 49389, …). One Sunshine uses a block around its base, so creating a console checks the whole block `base-5..=base+21` (TCP and UDP, IPv4 and IPv6 where available). Stored blocks that overlap each other are rejected on load.

- Creation picks the lowest index not already in the config whose block is free on the host. A busy block is skipped and its index and busy port are reported on stderr.
- A port counts as busy when a TCP listener or a bound UDP socket uses it. On Linux this is read from `/proc/net/tcp`, `/proc/net/tcp6`, `/proc/net/udp` and `/proc/net/udp6`; an unrelated outbound TCP connection that happens to use an ephemeral port inside the block does not mark the block busy.
- The config lock is held during the host port probe, so the probe and the config update are one serialized step.
- `base+21` must stay within 65535, so the highest index is 163 (base 65489, block 65484–65510). When no index is left the command fails with a clear error.
- Stored ports are trusted on load; the formula is only used when creating a new console. Reusing a deleted console's index is harmless because each console later keeps its own Sunshine identity.

## Writes, locking and permissions

Every change (adding/removing a profile or console) holds an exclusive lock (`open-console/.config.lock`) over the full read-modify-write, including the host port probe during `console add`. Concurrent writers are serialized, so no update is lost. The new config is written to a temporary file in the same directory, fsynced, and renamed atomically over `config.toml`.

- Config directory: mode `0700` when `ocd` creates it.
- `config.toml`: mode `0600`.
- Lock file: mode `0600`.

Rejected input leaves `config.toml` byte-identical.

## Commands

```bash
ocd profile add <id> --name <name> --home <abs dir>
ocd profile list
ocd console add [--name <name>]
ocd console list
ocd console remove <n>
```

- `profile list` prints tab-separated `id`, `name` and `home`.
- `console list` prints tab-separated `index`, `name` and base `port`, ordered by `index`.

Exit codes: `0` success, `2` usage error, `1` any other failure. Results go to stdout; errors go to stderr prefixed with `ocd: `.
