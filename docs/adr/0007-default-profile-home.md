# ADR 0007: Default profile home created by ocd

Date: 2026-12-29 · Status: accepted · Specs: S2, S8 · Task: T5

## Context

Profiles are sandbox HOMEs used in place: `ocd` never copies, moves or writes
to a registered profile home. Creating a profile from the desktop app (T5,
L11) still needed an existing directory chosen by hand, so the app could not
create a profile on its own. Making `home` optional is additive: an explicit
`home`/`--home` must keep working exactly as before, and the default folder
must satisfy every existing path rule on config load, `profile add`, before
starting a console and the path-overlap checks.

The rules forbid a profile home from equal to or containing the user's
`HOME`, overlap (equal, inside or containing) the `ocd` data directory
(`$XDG_DATA_HOME/open-console`), the `ocd` config directory, or the Steam
library, and from being equal to or nested with another profile home.

## Decision

1. **Location: a sibling of the data directory.** The default home is
   `$XDG_DATA_HOME/open-console-profiles/<id>` (or
   `$HOME/.local/share/open-console-profiles/<id>` when `XDG_DATA_HOME` is
   unset). `open-console-profiles` is the sibling of the `open-console` data
   directory, not a child: being inside the data directory would overlap it,
   and being inside the config directory would overlap the config. It is
   inside `HOME` but neither equal to nor containing it, which the rules
   allow, and it does not overlap the default Steam library
   (`$HOME/.local/share/Steam/steamapps`). A custom `[library] steamapps` or
   environment path that happens to overlap it is still rejected by the
   existing validation before anything is created.
2. **Private, race-free creation without symlinks.** The profiles root and the
   profile folder are created with mode `0700` (and `fchmod 0700` after
   creation so the mode does not depend on the umask). The path is walked from
   `/` with `openat`/`O_NOFOLLOW`/`O_DIRECTORY` component by component; no
   symlink component is created or followed. Each directory is created with
   `mkdirat`; `EEXIST` opens the existing entry with `O_NOFOLLOW` and checks
   it, so there is no check-then-create race.
3. **Existing folders are reused only when safe.** An existing default folder
   is reused only when it is a real directory owned by the current user and
   empty (checked through the opened directory descriptor). It is never
   adopted blindly: a non-empty folder is refused with a message saying to
   pass it explicitly as `home`/`--home` if it is meant, a symlink or
   non-directory is refused, and a folder owned by another user is refused.
   The existing folder is never modified, chmodded, emptied or deleted.
4. **Failures leave no half state.** Identity, name, duplicate id and path
   validation run before creation. If a later step fails (config write error,
   busy or failed persist), only empty directories created by this call are
   removed, in reverse order, with `unlinkat(AT_REMOVEDIR)` only after
   verifying the entry is still the exact directory (device and inode) that
   was created. An existing folder or anything non-empty is never removed.
   Removing a profile never deletes its home (unchanged rule).
5. **Additive API and CLI.**
   - `POST /config/profiles` accepts `home` as an optional field; missing or
     null means the default folder. Its response additively returns the home
     used as `{"profile":{"id","name","home"}}`. This is an admin-only route;
     `GET /profiles` (admin and slot) still omits `home`, so no existing
     answer is widened.
   - `ocd profile add <id> --name <name>` works without `--home` and prints
     `added profile '<id>'` as before; with `--home` it behaves exactly as
     today, including all validation messages.
   - `docs/CONFIG.md`, `docs/API.md` and the CLI help describe the optional
     field/folder.

## Alternatives considered

| Alternative | Why not |
| --- | --- |
| `$XDG_DATA_HOME/open-console/profiles/<id>` | Overlaps the `ocd` data directory, which is forbidden |
| `$XDG_CONFIG_HOME/open-console/profiles/<id>` | Overlaps the `ocd` config directory and mixes profile data with config |
| `$HOME/open-console-profiles/<id>` | Allowed by the rules but pollutes `HOME` directly; the data XDG base is the conventional place for per-user application data |
| Require `--home` forever | Leaves the desktop app unable to create a profile unless the person creates folders by hand first (L11) |
| `mkdir -p`/`create_dir_all` after a metadata check | Follows symlinks and races between check and create; rejected in favour of `openat(O_NOFOLLOW)` + atomic `mkdirat` |

## Consequences

- A new profile can be created from the desktop app with one choice and no
  previous folder; the person can still pick an existing folder explicitly.
- Default homes satisfy config loading, `profile add`, console-start path
  checks and the overlap rules; a custom library/XDG layout that conflicts
  fails cleanly before creating any folder.
- The default folder stays private (`0700`); an existing empty user-owned
  folder may keep its existing mode because it is not modified.
- Profile removal still leaves home data untouched, so deleting profiles never
  destroys saves or accounts.
