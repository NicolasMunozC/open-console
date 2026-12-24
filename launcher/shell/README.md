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
- Sets the Wayland app_id `open-console-launcher`, hides the mouse pointer
  (blank GDK cursor + page CSS), disables devtools, navigation, new windows,
  downloads, drag-and-drop and the WebKit context menu, and denies every
  permission request.
- Commands and events exactly as `launcher/page/README.md` documents:
  `launcher_ready`, `launcher_send {action, arg}`, events `launcher:state` and
  `launcher:input`. The capability allows only `core:event:allow-listen` and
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
