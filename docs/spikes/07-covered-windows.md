# Spike 07b: covered windows in labwc/Xwayland, and the launcher's opaque content

Date: 2026-12-26 (UTC) · Task: `odd/tasks/phase-1-remote-session.md` T6e/T6f (S4, S12, S13; L80, L83, L86, L90) · Files: `launcher/shell/` (`tauri.conf.json`, `src/main.rs`, `README.md`)

## Question

On the real console (X11 Steam Big Picture under Xwayland/labwc, fullscreen launcher in front), Steam's web renderer sat near 125 % CPU, its clock froze, screenshots over 30 s were byte-identical, and it never answered the launch step (`ShowInterstitials`); the same Steam opened in it did open games when it was in front at start. Hypothesis: labwc/wlroots scene culls a surface fully covered by an opaque one, so it gets no frame callbacks; Xwayland falls back to a slow timer and vsynced drawing stalls. A launcher that declares no opaque region (a transparent toplevel whose page paints fully opaque content) should let everything behind receive frames, including a game behind the in-game menu, without showing anything through.

## Method

Throwaway containers derived from `localhost/open-console:dev` (own image tag and container names; `:dev` untouched, no rebuild, no Steam, no host desktop/GPU; `WLR_RENDERER=pixman` like the image tests). Product session: real `oc-slot-root`/`oc-session`, headless labwc 0.20.3 + Xwayland, held virtual keyboard, real Tauri launcher against `images/console/test/fake-slot-api.py`, fake pad `/dev/input/event90`.

Measurement clients (scratch, removed):
- **X11 Present client**: 1280×720 toplevel; one `PresentPixmap` in flight, draws and presents again on `PresentCompleteNotify` (vsync cadence, the path Chromium/Steam uses under Xwayland).
- **Native Wayland client**: 1280×720 `xdg_toplevel` with a `wl_shm` buffer; requests `wl_surface.frame` after each commit and counts callbacks.
- **Test cover**: fullscreen 1920×1080 native Wayland toplevel, same pixels, with `wl_surface.set_opaque_region(full)` (opaque) or an explicit empty region (non-opaque). Verified by screenshot that it covered the whole output.
- **Bright background**: fullscreen magenta `#ff00ff` `zwlr_layer_shell_v1` background surface (layer background, not a foreign-toplevel, so the launcher never treats it as a source window).

`grim` screenshots in the session namespace; CPU from `/proc` process ticks inside the session namespace.

## Numbers (steady state after the cover/launcher was in front)

| Client | Alone | Behind current launcher (opaque) | Behind fixed launcher (transparent toplevel) | Behind opaque test window | Behind non-opaque test window |
| --- | --- | --- | --- | --- | --- |
| X11 Present (fps) | 59.9 (5 s) | **1.00** (per-second; 48 frames / 8.04 s total) | **57.1–58.1** (465 / 8.01 s; 800 / 14.01 s) | 1.00 (per-second; 70 / 7.01 s) | 57.0–57.3 (403 / 7.01 s) |
| Native WL frame callbacks (fps) | 60.8 (304 / 5.00 s) | **~0 after cover** (58 / 8.03 s total, all before cover; no progress line after it) | **61.5** (493 / 8.01 s; 243 / 4.01 s) | ~0 after cover (92 / 7.00 s total, none after t≈1.5 s) | 62.0–62.4 (431 / 7.01 s) |

The X11 client's 1.00 fps is exactly Xwayland's ~1 s fallback timer when its `wl_surface` gets no frame callbacks; the non-opaque cover restores full speed with the same pixels and geometry. That proves the labwc/wlroots opaque-region culling cause and refutes any need for a labwc/compositor option or an off-by-one window: the corrected launcher fixes both clients.

### Visibility: nothing behind the launcher shows through

Bright magenta layer-shell background behind the fixed launcher, compared with no background (black root), on every launcher screen at 1920×1080: `profiles`, `opening_profile`, `games`, `opening_game`, `playing` (waiting view), `menu`, `closing_game`, `closing_profile`, `error`, plus `profiles` and `games` at 1280×720.

- Magenta pixels in every bright-behind screenshot: **0**.
- Screens captured in paired dark/bright runs (clock minute could differ): `profiles`, `opening_profile`, `opening_game`, `playing`, `menu`, `closing_game`, `error` differ only in the clock glyphs (194 pixels in a 17×22 box at 1920×1080; 106 pixels in a 12×14 box at 1280×720); `games` (settled) and `closing_profile` pairs are **byte-identical (0 differing pixels)**, at both 1280×720 and 1920×1080 for `games`.
- **Startup** (fresh launcher after SIGKILL, bright background behind): 43 consecutive grim frames. Before the new window mapped: 4 frames old screen, 4 frames full magenta (the supervisor's gap with no launcher window), then 35 frames after `window: show fullscreen` with **0 magenta pixels** in all. The first mapped frames are opaque white (WebKit/page default before CSS) for ~3 frames, then the dark page UI; nothing behind is visible. The WebKit background was also set to `#0d1412`, visible as the opaque teal background during reload.
- **Reload** (`webkit_web_view.reload` through a temporary test hook on the main loop, removed before the final build): 28 frames captured around reload, load finished/ready counts advanced (+27 ms), **0 magenta pixels** in all frames; seen background `#0d1412` and UI.
- **Focus/hide/show**: startup focused at +154 ms; with a non-launcher window in front, killing and restarting the launcher left `window: show fullscreen` unchanged (restarted hidden), SELECT+START mapped it fullscreen on `menu` with `window: focused=true` at +1194 ms, and B resumed to `playing`. Pad navigation through every screen above worked.

### CPU with a constantly drawing window behind

4 s samples inside the session namespace (headless pixman; one core percent):

| Situation | launcher (Tauri + WebKit) | Xwayland | labwc | session total |
| --- | --- | --- | --- | --- |
| Launcher idle, nothing behind | 0.25 % | 0.00 % | 0.00 % | 0.50 % |
| Launcher over a 1280×720 X11 Present client drawing 57 fps | 0.25 % | 29.73 % | 14.49 % | 44.47 % |

The launcher's own CPU is unchanged (0.25 %). The extra ~44 % of one core is the background X11 client, Xwayland and labwc actually rendering at 57 fps under software pixman — the intended cost of not throttling the covered window; it should be much smaller on the real GPU.

## Decision

Implemented in `launcher/shell` only:

1. `tauri.conf.json`: `"transparent": true` and `"backgroundColor": "#0d1412"` on the main window. Tao sets an RGBA visual and `app_paintable`, GTK does not declare an opaque region, and the transparent-window draw path fills the configured opaque dark colour instead of transparent.
2. `src/main.rs`: after WebView creation, `webkit_web_view_set_background_color` sets WebKit's own background opaque `#0d1412` (wry sets it fully transparent when the window is transparent, so this must be done explicitly).
3. The page already paints an opaque `--bg: #0d1412` on `html, body, #app`; no `launcher/page` change was needed. Startup still shows opaque white first frames until CSS arrives — nothing behind shows, but if a dark first frame is wanted later, inline the background in `launcher/page/index.html` (not changed here).

The page never shows through because both the GTK/Tao window layer and WebKit's layer are opaque and the page background is opaque; the Wayland toplevel simply advertises no opaque region, so wlroots keeps compositing/frame-calling what is behind it.

## Limits

- Measured without a GPU (headless pixman in a container), without real Steam/Moonlight; the real console's NVIDIA/WebKit renderer must still confirm the frozen Steam clock/CPU and game launch (`T6e`). The culling/fallback mechanism and the fix are measured at the Xwayland/Wayland frame-callback level, which is the mechanism Steam's vsync stalls on.
- A fully transparent *X11* window or another app covering the launcher is outside this fix; the launcher's own surface declares no opaque region, so a game on top of it does not cull it either.
- The reload measurement used a temporary main-loop reload hook in `launcher/shell/src/main.rs`, removed before the final build and verification.
- Two pre-existing clippy lints in `src/main.rs` (`field_reassign_with_default`, `useless_conversion`) were fixed while verifying `cargo clippy -- -D warnings`; no behaviour change.
