# ADR 0008: Windows games installed inside a Steam prefix

Date: 2026-12-31 · Status: accepted · Specs: S13 · Task: T13

## Context

Some Windows non-Steam games were installed with Steam as non-Steam games
inside Steam's Proton prefix: their folder lives strictly inside
`steamapps/compatdata/<numeric id>/pfx/drive_c/`, for example
`C:\Program Files\LEGO Party`. The game folder is therefore inside the Steam
library that `ocd` mounts read-only, and the PC's prefix contains both the
game's runtime and the owner's personal data (saves under
`drive_c/users/<user>/Documents`, `Saved Games` and `AppData`, registry files
and data under `ProgramData`).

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
   accepted, except Windows' and Proton's system subfolders (`Common Files`,
   `Internet Explorer`, `Steam`, `openxr`, `Windows Defender`, `Windows NT`,
   `WindowsPowerShell`, etc., case-insensitively). Everything else in the
   Steam library stays refused. Validation also checks the lexical path below
   the library for symlink components, so a symlink that resolves outside or
   elsewhere can never be accepted. The folder is mounted read-only at
   `/run/oc-games/<id>` like any other local game; nothing under the PC
   library is ever opened for writing.
2. **Detection becomes pending automatically.** Steam shortcuts whose folder
   passes the new rule stop being `unavailable` and are listed as detected
   `pending` candidates in CLI, admin API and the app, ready to be confirmed
   and tested once. No Steam files are written.
3. **A profile gets its own prefix, seeded on the host on first launch or
   test.** When a profile active on a console has no prefix for the game yet,
   `ocd` builds `<data dir>/profiles/<profile>/lib-upper/local/<id>/compatdata`
   from the PC's prefix on the host side. The copy is built in a private
   temporary directory under
   `<data dir>/profiles/<profile>/.oc-prefix-tmp/`, on the same filesystem but
   outside `lib-upper` so the untrusted slot (which only sees
   `/local-games/<id>`) can never reach or swap it. Only a complete, synced
   tree is staged and renamed into place; installation, removal and the
   replace/backup rename walk from the profile directory's descriptor with
   `openat(..., O_NOFOLLOW | O_DIRECTORY)` on every component below the
   profile's trusted root and operate with directory descriptors
   (`renameat`/`renameat2`, `unlinkat`), so a symlink swapped into
   `lib-upper/local/<id>` or `compatdata` is refused and touches nothing
   outside. Stale hidden temps are cleaned before the free-space check and on
   the next launch after a crash, and cleanup never touches a temp owned by a
   live job. A crash or full disk leaves no half prefix.
   It copies the registry and installed runtimes and excludes the game folder
   and the contents of `drive_c/users` (leaving an empty `users` directory),
   so profiles never receive the owner's or another profile's saves without
   asking. It also excludes the prefix's Steam client folders
   (`drive_c/Program Files (x86)/Steam` and `drive_c/Program Files/Steam`):
   the console runs local games with Proton and no Steam client, so copying
   the PC's per-prefix Steam client/account data is unnecessary, and Proton or
   Steam initialise per-profile client files on demand; a game that needed
   the PC's Steam client login inside the prefix is a known limit. In place of
   the game folder it creates a symlink whose target is the absolute slot path
   `/games/<id>`, so `C:\<Game>` resolves to the profile's game overlay.
   Proton's relative `dosdevices/c: -> ../drive_c` link is copied as a
   relative symlink.
   Other personal data can still arrive in a seeded prefix: `drive_c/ProgramData`
   (application data), the registry files (`pfx/system.reg`, `pfx/user.reg`
   and related registry hives, which can contain user paths and application
   state), and saves stored inside the game folder itself, which is shared
   read-only through the game overlay lower layer. Validation uses the
   existing `/proc` prefix-in-use logic (environment, cwd, executable or open
   fds, never command-line text), checks the real size to copy and free space
   before accepting the launch, and never overwrites an existing non-empty
   profile prefix.
4. **Off the launch request path with visible state, one seed per game and
   profile.** The launch request validates, sets the session game to `opening`
   with additive stage `preparing_prefix` and returns promptly, so the slot
   launcher's 10 s timeout is never consumed by the copy. The daemon-owned
   blocking task copies the prefix, then completes the original launch (or
   clears it with a failure if the copy fails). There is exactly one in-flight
   seed per `(profile, game)`: a relaunch joins or waits for it and launches,
   and close/release/switch/stop cancel it cooperatively and wait for its copy
   to stop or finish before the profile can be released or reused. The seed
   holds that reservation so releasing and picking the profile on another
   console, switching profile, importing saves, stopping the console and
   daemon shutdown cannot overlap with the copy; a failed release/switch/stop
   during preparation restores the opening game with its job still behind it,
   and a daemon restart mid-seed leaves no half-installed prefix (only a
   private stale temp cleaned on the next launch). Admin test launches wait
   inside their own daemon-owned task as imports do, and only record
   `test_launched` after the real launch succeeds. The app shows the stage in
   Spanish and English and maps the prefix-in-use and free-space refusals to
   clear messages.
   To make atomic replacement visible in a profile that is already mounted,
   the image binds the per-game parent `lib-upper/local/<id>` at
   `/local-games/<id>` instead of binding `compatdata` itself (which would
   pin the old empty inode). The container contract is bumped to 5 so an old
   image (contract 4, with the old bind and slot-visible temp) is refused with
   the existing rebuild instruction instead of silently keeping a deleted
   directory.
5. **Explicit import-saves keeps its explicit meaning.** `ocd profile
   import-saves` for a configured prefix-installed game copies the PC prefix
   into the profile, including the user's saves, but still skips the game
   folder and the prefix's Steam client folders and creates the same
   `/games/<id>` link. It shares the hidden temporary copy under the profile
   root and the descriptor-based, `O_NOFOLLOW` installation, cleanup and
   replace/backup rename, keeping all existing reservations, replace/backup,
   atomicity and read-only PC guarantees.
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
- **Build the temp copy inside `lib-upper/local/<id>`:** the profile can swap
  components while the host copies, so the host could write or delete outside
  the profile. Rejected in favour of the hidden profile-level temp and
  descriptor-based renames/removals.

## Consequences

- Positive: prefix-installed Windows games become normal pending local games,
  keep the game folder shared and read-only on the PC, and each profile gets
  an isolated writable prefix without duplicating game data.
- Negative / limits: the first launch in a profile copies the registry and
  installed runtimes (can take seconds and needs free space) while showing
  `preparing_prefix`; a prefix in use on the PC is refused instead of copied;
  seeding intentionally omits all `drive_c/users` contents and the Steam
  client folders, so a game that expects existing non-save per-user files
  there starts from a fresh Wine user profile, and explicit import-saves is
  required to bring the owner's saves. ProgramData, registry state and saves
  inside the shared read-only game folder can still arrive. The image bind
  change requires rebuilding the console image: contract 5 makes an old image
  fail clearly with the rebuild instruction.
