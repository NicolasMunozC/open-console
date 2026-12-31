# ADR 0008: Windows games installed inside a Steam prefix

Date: 2026-12-31 · Status: accepted · Specs: S13 · Task: T13

## Context

Some Windows non-Steam games were installed with Steam as non-Steam games
inside Steam's Proton prefix: their folder lives strictly inside
`steamapps/compatdata/<numeric id>/pfx/drive_c/`, for example
`C:\Program Files\LEGO Party`. The game folder is therefore inside the Steam
library that `ocd` mounts read-only, and the PC's prefix contains both the
game's runtime and the owner's personal data (saves under
`drive_c/users/<user>/Documents`, `Saved Games` and `AppData`).

The real PC has prefixes of 7.2 GB and 105 GB (games of 6.8 GB and 104 GB)
with only 91 GB free. Copying the PC prefix with its game folder into each
profile is impossible and would violate the read-only PC library. Sharing one
writable prefix would leak saves between profiles and the owner.

## Decision

1. **The game folder stays a read-only lower layer.** A local game folder is
   accepted only when it is a real directory strictly under
   `steamapps/compatdata/<numeric id>/pfx/drive_c/`, canonical, with no
   symlink in any component below the library. `drive_c` itself and Wine
   system folders (`windows`, `ProgramData`, `users`, `$Recycle.Bin`,
   `System Volume Information`, and `Program Files` / `Program Files (x86)` /
   `Program Files (Arm)` themselves) are refused case-insensitively. Normal
   install subfolders of `Program Files` and `Program Files (x86)` are
   accepted, except Windows' own system subfolders (`Common Files`,
   `Internet Explorer`, `Windows Defender`, `Windows NT`,
   `WindowsPowerShell`, etc.). Everything else in the Steam library stays
   refused. Validation also checks the lexical path below the library for
   symlink components, so a symlink that resolves outside or elsewhere can
   never be accepted. The folder is mounted read-only at `/run/oc-games/<id>`
   like any other local game; nothing under the PC library is ever opened for
   writing.
2. **Detection becomes pending automatically.** Steam shortcuts whose folder
   passes the new rule stop being `unavailable` and are listed as detected
   `pending` candidates in CLI, admin API and the app, ready to be confirmed
   and tested once. No Steam files are written.
3. **A profile gets its own prefix, seeded on the host on first launch or
   test.** When a profile active on a console has no prefix for the game yet,
   `ocd` builds `<data dir>/profiles/<profile>/lib-upper/local/<id>/compatdata`
   from the PC's prefix on the host side, in a temporary sibling that is
   synced and renamed into place atomically (a crash or full disk leaves no
   half prefix). It copies the registry and installed runtimes, excludes the
   game folder and excludes the contents of `drive_c/users` (leaving an empty
   `users` directory) so profiles never receive the owner's or another
   profile's saves without asking. In place of the game folder it creates a
   symlink whose target is the absolute slot path `/games/<id>`, so
   `C:\<Game>` resolves to the profile's game overlay. Proton's relative
   `dosdevices/c: -> ../drive_c` link is copied as a relative symlink.
   The copy checks the real size to copy and free space before accepting the
   launch, refuses when a same-user PC process really uses the PC prefix, and
   never overwrites an existing non-empty profile prefix. Validation uses the
   existing `/proc` prefix-in-use logic (environment, cwd, executable or open
   fds, never command-line text).
4. **Off the launch request path with visible state.** The launch request
   validates, sets the session game to `opening` with additive stage
   `preparing_prefix` and returns promptly, so the slot launcher's 10 s
   timeout is never consumed by the copy. The daemon-owned blocking task
   copies the prefix, then completes the original launch (or clears it with a
   failure if the copy fails). Admin test launches wait inside their own
   daemon-owned task as imports do, and only record `test_launched` after the
   real launch succeeds. The app shows the stage in Spanish and maps the
   prefix-in-use and free-space refusals to clear messages. Stopping,
   releasing or closing while the prefix is being prepared cancels the
   deferred launch; the atomic prefix copy may still finish and is reused
   next time.
   To make atomic replacement visible in a profile that is already mounted,
   the image binds the per-game parent `lib-upper/local/<id>` at
   `/local-games/<id>` instead of binding `compatdata` itself (which would
   pin the old empty inode); this is the only image change.
5. **Explicit import-saves keeps its explicit meaning.** `ocd profile
   import-saves` for a configured prefix-installed game copies the whole PC
   prefix into the profile, including the user's saves, but still skips the
   game folder and creates the same `/games/<id>` link. It keeps all existing
   reservations, replace/backup, atomicity and read-only PC guarantees.
6. **Known limit: other launchers.** Games that depend on another launcher
   such as Ubisoft Connect or EA App may need their own login in every profile
   (since each profile has its own prefix and therefore its own launcher
   install/registration) or may not run at all. This is documented in
   `docs/CONFIG.md`; a real run on the PC is still needed to confirm Proton
   does not trip over any excluded user files or the linked game folder.

## Alternatives considered

- **Moving the PC prefix into a profile:** breaks the PC's Steam install and
  saves, modifies the Steam library, and only works for one profile. Rejected.
- **Copying the whole prefix, game folder included, per profile:** duplicates
  7.2 GB / 105 GB per profile on a disk with 91 GB free and copies the Steam
  library; rejected.
- **Sharing one writable prefix between profiles (or with the PC):** mixes
  saves and logins between profiles and the owner, lets a profile write into
  the PC library, and violates the read-only PC library rule. Rejected.
- **Mounting the PC prefix read-only and redirecting only some files:** Proton
  and the game write registry, runtime and user files while starting; a
  read-only prefix would break launches, and an overlay over the PC prefix
  would duplicate the 105 GB game folder in the upper layer on first write.
  Rejected.
- **Seed the prefix during profile pick instead of first launch:** copies a
  large prefix (minus the game folder) for every game before knowing which
  game will open. Rejected.

## Consequences

- Positive: prefix-installed Windows games become normal pending local games,
  keep the game folder shared and read-only on the PC, and each profile gets
  an isolated writable prefix without duplicating game data.
- Negative / limits: the first launch in a profile copies the registry and
  installed runtimes (can take seconds and needs free space) while showing
  `preparing_prefix`; a prefix in use on the PC is refused instead of copied;
  seeding intentionally omits all `drive_c/users` contents, so a game that
  expects existing non-save per-user files there starts from a fresh Wine user
  profile; explicit import-saves is required to bring the owner's saves. The
  image change requires rebuilding the console image (contract unchanged,
  mount layout internal). Games depending on another launcher may need a
  separate login per profile or may not run.
