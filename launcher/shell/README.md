# `launcher/shell` (T6d)

The Tauri 2 host that joins the launcher logic crate (`crates/oc-launcher`) and
the page (`launcher/page`) inside the console session. It is its own Cargo
workspace (not a member of the repo workspace) so the workspace checks need no
WebKitGTK. `Cargo.lock` is committed and the image builds it with
`cargo build --release --locked`.

## Behaviour

- Creates the window hidden (`visible: false`), then shows it fullscreen only
  when the logic's window policy emits `ShowLauncher` (replay-safe via
  `Launcher::window_shown()`), so a restart with a game/source window stays
  hidden until the chord/menu asks for it.
- The toplevel is transparent to the compositor (`transparent: true`, no
  opaque region), so windows behind it keep receiving frame callbacks and are
  not throttled while the launcher is fullscreen. What is visible stays fully
  opaque: the window background and WebKit's own background are set to the
  page's dark `#0d1412`, and the page paints an opaque background, so nothing
  behind ever shows through (spike `docs/spikes/07-covered-windows.md`).
- Sets the Wayland app_id `open-console-launcher`, leaves pointer visibility to
  the session compositor (the console hides the cursor when idle and shows it
  on mouse motion), disables devtools, navigation, new windows, downloads,
  drag-and-drop and the WebKit context menu, and denies every permission
  request.
- Commands and events exactly as `launcher/page/README.md` documents:
  `launcher_ready`, `launcher_send {action, arg}`, events `launcher:state` and
  `launcher:input`. The full state is relayed unchanged, including the
  additive T11 `game.stage`, `game.progress` and `game.client` fields. The
  capability allows only `core:event:allow-listen` and
  `core:event:allow-unlisten`.
- Answers the `oc-image:` scheme (and `http://oc-image.localhost/`) through
  `oc_launcher::image::ImageLoader`; anything else returns 404 `text/plain`
  and never becomes a path.
- SIGTERM/SIGINT shut the logic down (`Launcher::shutdown`, pad grab/fds
  released) and exit 0.

## Local checks

```sh
cd launcher/page && npm ci && npm run build && cd ../..
cargo fmt --manifest-path launcher/shell/Cargo.toml --check
cargo check --manifest-path launcher/shell/Cargo.toml --locked
```

`cargo check` needs `webkit2gtk-4.1`, `gtk3` and `wayland` development
packages and the built page in `launcher/page/dist`. The real window, focus,
pad, image protocol and session supervision are proven by
`images/console/test.sh` in a container without a GPU.
