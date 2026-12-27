# Spike 08: Sunshine's settings and the desktop app

Date: 2026-12-26 (UTC) · Branch `docs/sunshine-map` · Study only, no product code.
Source: Sunshine pinned tag `v2026.914.233613` (commit `63d35f7`), read from a temporary clone that was deleted afterwards: `src/confighttp.cpp`, `src/config.cpp`, `src/nvhttp.cpp`, `src/platform/linux/misc.cpp`, `src/platform/common.h`, `src/process.cpp`, `src/src_assets/common/assets/web/` (`config.html`, the `configs/tabs/*.vue` tabs, `apps.html`, `pin.html`, `troubleshooting.html`, `password.html`, `welcome.html`, `index.html`, `featured.html`, `public/assets/locale/en.json`).
Our side: `images/console/session.sh`, `crates/ocd`, `docs/API.md`, `docs/CONFIG.md`, branch `feat/pairing` (commit `569251b`), `odd/tasks/phase-1-remote-session.md` L20, L49, L86, L93.

User (2026-12-26, verbatim):

> "En cuanto a eso de los comandos, trata de mapear todas o muchas funcionalidades utiles que se hacen en sunshine desde el panel web para ver que podemos aplicarlos que sean utiles desde la app de escritorio, no es una funcionalidad prioritaria pero si para una feature que seria buena tener, la idea es que todo sea configurable completamente desde la app de escritorio. No necesite tener que ir a menus complicados, ni paginas webs apartes, la idea es que sea una integracion completa."

## Result

The web panel is two things: pages that act on Sunshine at once (pairing, paired devices, logs, restart) and one big form over `sunshine.conf` whose Save/Apply only rewrites the file and restarts the whole Sunshine process. Every config key is read once, in `config::parse` → `apply_config` (`src/config.cpp`), so **no config key applies to a running stream**: it needs Sunshine restarted, and in Open Console that means the console is restarted (stop + start), which ends the session and closes the game. The useful part for the desktop app is small and concrete: devices and pairing, restart, logs, the console name, a few picture/sound choices, and a log-detail switch. Everything else is either fixed by us (network, capture, inputs, pad type, apps, commands, credentials) or dead in our slots (Windows-only, other encoders, Moonlight-side).

Saving from the panel is also unsafe as a model: `saveConfig` overwrites `sunshine.conf` with only the JSON keys it receives (`src/confighttp.cpp` `saveConfig`), and `config.html` deletes every key it thinks equals Sunshine's default before posting. Two writers on one file plus `session.sh` rewriting the file at every start means per-console settings must live in `ocd`'s `config.toml`, and `ocd` must be the only one that writes `sunshine.conf`.

## Verdicts used below

- **App, simple** — an ordinary choice in the desktop app; prefer a few presets over raw keys.
- **App, advanced** — a real setting, behind "Avanzado" (not in the first slice).
- **Open Console decides** — we set it and the app must not let it change; the reason is given.
- **Not useful here** — Windows, macOS, Moonlight-side, other GPU/encoder, duplicated, or dead in our slots.

"Applies" is for a console that is running: **live** = takes effect without touching the stream; **next start** = read only when Sunshine starts, so the console must be restarted; the running stream drops, the session ends and the game closes with the profile released (`session.sh` ends the session when Sunshine exits).

## 1. What the web panel does

| Page / action | What a player gets, in plain words | Endpoint | Applies | Verdict | Source |
| --- | --- | --- | --- | --- | --- |
| First run: set web user and password | Login for Sunshine's page | `POST /api/password` | live (credentials reloaded) | **Open Console decides** — credentials are generated per console and held by `ocd`; the page is never shown (L20, L93) | `welcome.html`, `password.html`, `savePassword` |
| Login, logout, CSRF token | Session for the page | `GET /api/csrf-token` | live | **Not useful here** — we never open the page | `confighttp.cpp` resource table, `logout.html` |
| Dashboard: version, startup errors, update notice | "Is Sunshine up to date?" | `GET /api/config`, `GET /api/logs`, GitHub API | live (read-only) | **Not useful here** — the slot has no internet and the image pins Sunshine; our Health screen shows the same facts | `index.html` |
| Pairing page: waiting clients, send PIN, cancel | Type the 4-digit PIN the phone shows and approve it | `GET/POST/DELETE /api/pin` | live | **App, simple** — Devices screen; already done in `ocd` (`GET/POST /consoles/{n}/pairing/...`, `feat/pairing`) | `pin.html`, `getPendingPairings`/`savePin`/`cancelPairing` |
| Paired devices: list, enable/disable, unpair one | See which phones/TVs are paired; block one without deleting it; remove one | `GET /api/clients/list`, `POST /api/clients/update` | live; disabling or unpairing ends that client's stream (sessions of that certificate are terminated, then the app if no session is left) | **App, simple** — Devices screen; list/unpair exist in `ocd`, enable/disable needs a new route | `troubleshooting.html`, `getClients`/`updateClient`/`unpair` |
| Unpair all | Start clean when a phone will not pair again | `POST /api/clients/unpair-all` | live | **App, simple** — already in `ocd` (`DELETE /consoles/{n}/devices`) | `troubleshooting.html`, `unpairAll` |
| Apps page: list, add, edit, delete an app | Entries Moonlight shows (`name`, `cmd`, `working-dir`, `image-path`, `output`, `prep-cmd`, `detached`, `auto-detach`, `wait-all`, `exit-timeout`, `elevated`) | `GET/POST /api/apps`, `DELETE /api/apps/{i}` | live (`proc::refresh`) | **Open Console decides** — `apps.json` is generated per console with only "Open Console"; `cmd`/`prep-cmd`/`detached` run arbitrary programs in the session | `apps.html`, `getApps`/`saveApp`/`deleteApp`, `session.sh` |
| App covers (search on IGDB/SteamGridDB, upload) | A picture next to each app in Moonlight | `GET /api/covers/{i}`, `POST /api/covers/upload` | live | **Not useful here** — duplicated by our game covers and the optional SteamGridDB key (T6b, L67) | `apps.html`, `getCover`/`uploadCover` |
| Browse the slot's filesystem | Pick an image or folder by clicking | `GET /api/browse` | live | **Open Console decides** — browses the session filesystem; must never be reachable from the app | `browseDirectory` |
| Force-close the running app | "Stop the game now" | `POST /api/apps/close` | live (kills the launched app) | **Not useful here** — duplicated by `ocd` `POST /consoles/{n}/close-game` | `closeApp`, `docs/API.md` |
| Configuration page: every key of table 2 | All of Sunshine's tuning in one form | `GET /api/config`, `POST /api/config` | **next start**; Save only writes the file, Apply also calls `POST /api/restart` | **Open Console decides** — one writer (`ocd`); the page rewrites the whole file with only non-default keys and would drop `session.sh`'s keys | `config.html`, `getConfig`/`saveConfig` |
| Restart Sunshine | "Apply and reconnect" | `POST /api/restart` | immediate; re-execs Sunshine in place (`atexit` + `execv`), closing its sockets: the stream drops and the game it launched keeps running untracked | **App, simple** — but as "Restart console" (`ocd` stop + start), which ends the session cleanly | `restart`, `src/platform/linux/misc.cpp` `restart_on_exit` |
| Logs, with a text filter | Read what Sunshine did | `GET /api/logs` | live (read-only, whole log file) | **App, simple** — Health and logs | `troubleshooting.html`, `getLogs` |
| Reset XDG Portal token | Fix desktop capture permission | `POST /api/reset-portal-token` | live | **Not useful here** — we capture `wlr`, no portal | `resetPortalToken` |
| Reset display-device persistence | Fix stuck display changes | `POST /api/reset-display-device-persistence` | live | **Not useful here** — no `display_device` on Linux in this version | `resetDisplayDevicePersistence`, `src/platform/` |
| Virtual gamepad driver and licence | Windows virtual pad driver | `GET /api/virtual-input/status`, `GET/POST /api/virtual-input/license` | live | **Not useful here** — Windows paid driver; our pads are uhid event nodes (L86) | `troubleshooting.html` |
| Featured apps page | Online list of Sunshine add-ons | GitHub-hosted index | — | **Not useful here** — internet; our app list is ours | `featured.html` |
| Page language | Language of Sunshine's own page | `GET /api/configLocale` | live | **Not useful here** | `locale.js` |
| Moonlight protocol (not a page): server info, pair, app list, app image, launch, resume, cancel | What the phone talks to | `GET /serverinfo`, `/pair`, `/applist`, `/appasset`, `/launch`, `/resume`, `/cancel` (HTTPS; `/serverinfo` and `/pair` also on HTTP) | live | **Open Console decides** — the app list is only "Open Console" and the launcher starts by itself; pairing approval goes through `ocd` (L93) | `src/nvhttp.cpp` resource table |

## 2. Config keys (`sunshine.conf`)

Every row is read in `config::apply_config` (`src/config.cpp`) unless stated, and every row therefore applies at **next start** only. Panel file names in the verdict (`General.vue`, `NvidiaNvencEncoder.vue`, …) are under `src/src_assets/common/assets/web/configs/tabs/`.

| Area | Key | What a player gets, in plain words | Verdict and why |
| --- | --- | --- | --- |
| General | `locale` | Language of Sunshine's own page | **Not useful here** — we never show it (`General.vue`) |
| General | `sunshine_name` | The name the TV/phone sees in Moonlight | **App, simple** — the console's name in the app (`session.sh`, `ocd` `[{consoles}] name`, mDNS) |
| General | `min_log_level` | How much detail goes into Sunshine's log (0 verbose … 6 none) | **App, simple** — "More detail for support" in Health and logs |
| General | `global_prep_cmd` | Commands run before/after every app | **Open Console decides** — runs programs in the session (`General.vue`) |
| General | `notify_pre_releases` | Sunshine update notifications | **Not useful here** — no internet, no tray (`General.vue`) |
| General | `system_tray` | Tray icon and desktop notifications | **Not useful here** — headless slot, no desktop (`General.vue`) |
| General | `flags` | Startup flags `0` PIN from stdin, `1` fresh state, `2` force video header, `p` UPnP | **Open Console decides** — `1` wipes the console's paired identity (`apply_flags`) |
| Video | `encoder` | Which encoder Sunshine uses | **Open Console decides** — image pinned to `nvenc`; anything else can leave the slot without a stream (`session.sh`, `Advanced.vue`) |
| Video | `capture` | How Sunshine grabs the screen (`wlr`, `x11`, `kms`, `nvfbc`, `kwin`, `portal`) | **Open Console decides** — headless labwc needs `wlr`; the others reach for the PC's screen (S8; `session.sh`) |
| Video | `adapter_name`, `output_name` | Which GPU and which display to capture | **Open Console decides** — one headless output per slot; the desktop's displays are untouchable (S8) |
| Video | `hevc_mode` | Whether HEVC (H.265) may be offered (0 auto, 1 off, 2 Main, 3 Main+10-bit) | **App, simple** — "Video format" choice |
| Video | `av1_mode` | Whether AV1 may be offered (0 auto, 1 off, 2 8-bit, 3 8+10-bit) | **App, simple** — same choice |
| Video | `max_bitrate` | Upper limit on the stream in Kbps; 0 = whatever Moonlight asks | **App, simple** — picture presets and "limit bandwidth" |
| Video | `minimum_fps_target` | Lowest fps Sunshine keeps up when little moves (0 ≈ half the stream's fps) | **App, advanced** |
| Video | `qp` | Compression value for encoders without constant bitrate (higher = smaller, worse) | **App, advanced** (`Advanced.vue`) |
| Video | `nvenc_preset` | P1–P7: higher is a better picture at the same bitrate, a bit slower | **App, simple inside the presets**, advanced to override (`NvidiaNvencEncoder.vue`) |
| Video | `nvenc_twopass` | Extra analysis pass: better bitrate use, a bit slower | **App, advanced** (presets set it) |
| Video | `nvenc_spatial_aq` | Spends more bitrate on flat areas (fades, skies) | **App, advanced** (presets set it) |
| Video | `nvenc_vbv_increase` | Lets a frame exceed the bitrate by 0–400 % | **App, advanced** |
| Video | `nvenc_h264_cavlc` | Old H.264 mode for old decoders | **App, advanced** (compatibility only) |
| Video | `nvenc_split_encode`, `nvenc_realtime_hags`, `nvenc_opengl_vulkan_on_dxgi`, `nvenc_latency_over_power` | Windows NVENC options | **Not useful here** — Windows only (`NvidiaNvencEncoder.vue`) |
| Video | `min_threads`, `sw_preset`, `sw_tune` | CPU (software) encoder tuning | **Not useful here** — encoder is `nvenc`; CPU encoding cannot hold several sessions (`SoftwareEncoder.vue`) |
| Video | `qsv_preset`, `qsv_coder`, `qsv_slow_hevc`; `amd_usage`, `amd_rc`, `amd_enforce_hrd`, `amd_max_au_size`, `amd_quality`, `amd_preanalysis`, `amd_vbaq`, `amd_coder`; `vt_coder`, `vt_software`, `vt_realtime`; `vaapi_quality`, `vaapi_rc`, `vaapi_blbrc`, `vaapi_strict_rc_buffer`; `vk_tune`, `vk_rc_mode` | Other GPUs' and macOS encoders | **Not useful here** — not in this image (`nvenc` pinned); VAAPI/Vulkan only if we later publish for other GPUs (`config.cpp`, each encoder tab) |
| Video | `dd_configuration_option`, `dd_resolution_option`, `dd_manual_resolution`, `dd_refresh_rate_option`, `dd_manual_refresh_rate`, `dd_hdr_option`, `dd_config_revert_delay`, `dd_config_revert_on_disconnect`, `dd_mode_remapping`, `dd_wa_hdr_toggle_delay` | Sunshine changes the host display's resolution/refresh/HDR while streaming and reverts later | **Not useful here** — `display_device` is not implemented on Linux in this version (`src/platform/` has no Linux `display_device`), and the slot is headless (`DisplayDeviceOptions.vue`) |
| Audio | `audio_sink` | Which audio device Sunshine captures from | **Open Console decides** — one private PipeWire sink per slot; any other name captures nothing (`AudioVideo.vue`) |
| Audio | `stream_audio` | Whether sound is sent to the device | **App, simple** — Sound on/off (`AudioVideo.vue`) |
| Audio | `virtual_sink`, `install_steam_audio_drivers` | Windows virtual audio device | **Not useful here** — Windows only (`AudioVideo.vue`) |
| Network | `port` | Base port (the console uses base-5 … base+21) | **Open Console decides** — fixed per console at creation (L7) and matched by the firewall block |
| Network | `address_family`, `bind_address` | IPv4/IPv6 and which address Sunshine listens on | **Open Console decides** — network and isolation; pasta forwards IPv4 only (L9) |
| Network | `external_ip`, `upnp` | Address told to clients for internet play; automatic router port opening | **Open Console decides** — home network only (S3), no internet exposure |
| Network | `origin_web_ui_allowed` | Who may open Sunshine's page (pc/lan/wan) | **Open Console decides** — weakens isolation; the page is published on loopback only (L20, L49) |
| Network | `csrf_allowed_origins` | Extra sites allowed to call Sunshine's API | **Open Console decides** — weakens it (`Network.vue`) |
| Network | `lan_encryption_mode` | Encrypt the stream at home (0 off, 1 if the client supports it, 2 always) | **App, advanced** — costs some performance (`Network.vue`) |
| Network | `wan_encryption_mode` | Encryption over the internet | **Not useful here** — no internet streaming (`Network.vue`) |
| Network | `ping_timeout` | How long Sunshine waits for a silent client before ending the stream (ms) | **App, advanced** |
| Network | `packetsize` | Cap packet size for low-MTU or VPN links (0 = off) | **App, advanced** |
| Network | `fec_percentage` | Share of error-correction data: tolerates packet loss, uses more bandwidth | **App, advanced** — "unstable network" preset (`Advanced.vue`) |
| Input | `controller`, `keyboard`, `mouse` | Which kinds of input the client may send | **Open Console decides** — inputs are ours (L86): pad through its event node, keyboard and mouse by XTest inside the slot |
| Input | `gamepad` | Which pad is emulated for the launcher and games (auto, generic, x360, xone, xseries, ds4, ds5, switch) | **Open Console decides** — Xbox One (`xone`), the type that needs no hidraw (L86, `session.sh`); a DualSense type would need hidraw exposed again |
| Input | `gamepad_driver`, `motion_as_ds4`, `touchpad_as_ds4`, `ds4_back_as_touchpad_click`, `virtualhid_randomize_mac` | Driver choice and PlayStation/touchpad/motion/random-MAC behaviour of the emulated pad | **Open Console decides** — part of the pad type and its Windows driver |
| Input | `back_button_timeout` | Holding Select acts as Home/Guide after N ms (−1 off) | **App, advanced** |
| Input | `key_rightalt_to_key_win`, `keybindings` | Keyboard remapping | **App, advanced** — keyboard is a fallback (`Inputs.vue`, `config.cpp` `keybindings`) |
| Input | `high_resolution_scrolling` | Fine mouse-wheel steps | **App, advanced** |
| Input | `key_repeat_delay`, `key_repeat_frequency`, `always_send_scancodes` | Windows keyboard behaviour | **Not useful here** — Windows only (`Inputs.vue`) |
| Input | `native_pen_touch` | Pen/stylus passthrough | **Not useful here** — no pen device reaches a slot |
| Files | `file_apps` | Which app list file Sunshine reads | **Open Console decides** — `apps.json` generated per console (`Files.vue`) |
| Files | `pkey`, `cert`, `file_state`, `credentials_file` | TLS identity, paired-device state and web credentials | **Open Console decides** — credentials and per-console identity (L7, L20) |
| Files | `log_path` | Where the log goes | **Open Console decides** — `session.sh` caps it on a fixed path |

## 3. What `images/console/session.sh` writes today, and what is lost

`session.sh` rewrites `sunshine.conf` and `apps.json` on **every console start**:

| Written at each start | Value | Comes from |
| --- | --- | --- |
| `sunshine_name` | `$SLOT_NAME` | env `OC_NAME` (the console's name in `ocd`) |
| `port` | `$SLOT_PORT` | env `OC_PORT` (the port stored in `ocd`) |
| `capture` | `wlr` | fixed in the script |
| `encoder` | `nvenc` | fixed in the script |
| `origin_web_ui_allowed` | `lan` | fixed in the script |
| `min_log_level` | `${SUNSHINE_LOG_LEVEL:-info}` | env `SUNSHINE_LOG_LEVEL`, else `info` |
| `gamepad` | `$SLOT_GAMEPAD` (default `xone`) | env `OC_SLOT_GAMEPAD`, else `xone` |
| `apps.json` | `{"env":{},"apps":[{"name":"Open Console","image-path":""}]}` | fixed in the script |

Consequences:

- Anything else written into `sunshine.conf` or `apps.json` — by hand, by a spike, or by Sunshine's own configuration page — is **overwritten at the next console start**: any extra key, any app entry, any cover. Only `sunshine_state.json` (paired devices), `credentials/` (certificate and key) and the generated web password file are kept across starts, and Sunshine rewrites `sunshine_state.json` itself.
- Saving from the panel while a console runs (`POST /api/config`) rewrites `sunshine.conf` with only the keys the page sends (it strips what it thinks are Sunshine's defaults), so it can silently delete a key `session.sh` depends on; nothing changes in the running Sunshine until a restart, and the next start puts `session.sh`'s seven keys back.
- `min_log_level` and the console name already have an env path (`SUNSHINE_LOG_LEVEL`, `OC_NAME`), but every other useful choice (picture, sound, formats, `back_button_timeout`, …) has no place today.

**Where settings must live:** in `ocd`'s `config.toml`, per console, for example:

```toml
[[consoles]]
index = 1
name = "TV comedor"
port = 28989

[consoles.settings]
quality = "balanced"          # fast | balanced | best
video_format = "auto"         # auto | h264_only
stream_audio = true
log_level = "info"
# raw Sunshine keys, only when the app's advanced fold or config sets them
sunshine = { nvenc_preset = 4, nvenc_twopass = "quarter_res" }
```

`ocd` stays the only writer: it renders `sunshine.conf` at console start from the fixed keys plus the console's settings (and passes `SUNSHINE_LOG_LEVEL` or writes the level itself), and `session.sh` stops hardcoding the tunable ones. A setting edited while the console runs is saved and applies at the next start; the app says so and offers Restart console.

### Presets proposed for the app (which keys each one sets)

| Preset | Keys it sets | Why |
| --- | --- | --- |
| **Fast** | `nvenc_preset = 2`, `nvenc_twopass = disabled`, `nvenc_spatial_aq = false`, `nvenc_vbv_increase = 0`, `max_bitrate = 0` | Lowest latency, least GPU work on the encoder |
| **Balanced** (default) | `nvenc_preset = 4`, `nvenc_twopass = quarter_res`, `nvenc_spatial_aq = true`, `nvenc_vbv_increase = 0`, `max_bitrate = 0` | Better picture at the same bitrate than Sunshine's own default (P1), little extra latency |
| **Best picture** | `nvenc_preset = 6`, `nvenc_twopass = full_res`, `nvenc_spatial_aq = true`, `nvenc_vbv_increase = 100`, `max_bitrate = 50000` | Most quality, with a bandwidth ceiling for weaker networks |

| Choice | Keys it sets |
| --- | --- |
| Video format **Automatic** | `hevc_mode = 0`, `av1_mode = 0` (Sunshine offers what its encoder and the client can do) |
| Video format **H.264 only** | `hevc_mode = 1`, `av1_mode = 1` |
| Unstable network preset (advanced) | `fec_percentage = 40`, `packetsize = 1200`, `ping_timeout = 10000` |
| Sound **on / off** | `stream_audio = true / false` |

Resolution and frame rate are not in this list: the Moonlight client chooses them per connection, and the slot's headless output mode is the image's `OC_RES` (`session.sh`, `wlr-randr`).

## 4. Proposed screens for the desktop app

In the user's terms, in order of usefulness. `ocd` admin routes named in table 4 follow `docs/API.md`; "new" means it does not exist yet.

| Screen | What the player does, in the app's words | Admin API of `ocd` it needs |
| --- | --- | --- |
| **Devices** | "TV comedor aparece en Moonlight como «TV comedor»." When a phone asks to pair: shows the device name and address and a box for the 4-digit PIN. Lists paired devices with an on/off switch and a Remove button, plus "Remove all devices". | Existing on `feat/pairing`: `GET /consoles/{n}/pairing/requests`, `POST /consoles/{n}/pairing/pin`, `GET /consoles/{n}/devices`, `DELETE /consoles/{n}/devices/{uuid}`, `DELETE /consoles/{n}/devices`. New: `POST /consoles/{n}/devices/{uuid}/enabled` (enable/disable, Sunshine `/api/clients/update`), `DELETE /consoles/{n}/pairing/requests/{id}` (cancel, optional). |
| **Health and logs** | "The console is running; profile A is playing; Moonlight can find it." Last lines of Open Console's log and of Sunshine's log; the console's version and state; a "more detail" switch. | Existing: `GET /status` (version, discovery, rebuild), `GET /consoles`, `GET /consoles/{n}`, `GET /events`. New: `GET /consoles/{n}/logs?service=sunshine\|session\|launcher&lines=N` (bounded, read-only, from the capped logs in the console's session state) and `PATCH /consoles/{n}/settings` for the log level. |
| **Restart console** | "Restart" — with a warning that a stream in progress drops and the game closes. | New: `POST /consoles/{n}/restart` that does `stop` then `start` (refused while a previous stop is unconfirmed); today `POST /consoles/{n}/stop` + `POST /consoles/{n}/start`. |
| **Picture quality** | Pick **Fast / Balanced / Best picture**, and **Video format** (Automatic / H.264 only). It says "applies when the console restarts". An "Avanzado" fold exposes the raw keys of section 2 (App, advanced) for this console. | New: `GET /consoles/{n}/settings` (effective values, what is preset vs raw, what is fixed by Open Console and read-only), `PATCH /consoles/{n}/settings`. Existing: `GET /consoles` for name and port. |
| **Sound** | "Send sound to the device" on/off; notes that audio leaves the PC only through the console's private mixer. | Same settings routes (`stream_audio`). |
| **Controls** | Read-only facts: the emulated pad is an Xbox One pad; SELECT+START opens the menu over a game; rumble goes to the pad; keyboard and mouse are a fallback inside the console. Advanced: `back_button_timeout`. | `GET /consoles/{n}/settings` (read-only part) and `PATCH` for the advanced key. |
| **Console** (the entry point that holds the above) | Add, rename, remove a console; see its port family and firewall state; start/stop. | Existing: `POST /config/consoles`, `DELETE /config/consoles/{n}`, `POST /consoles/{n}/start`, `POST /consoles/{n}/stop`, `GET /consoles`. New: `PATCH /config/consoles/{n}` for the name (and settings), read-only firewall state if wanted (today only `ocd console firewall` through `pkexec`). |

### First small slice

**Devices + Health and logs + Restart** on top of what exists: the Devices screen uses the `feat/pairing` routes unchanged (except enable/disable, which can come right after or be dropped from the first slice), Health reads `GET /status` and `GET /consoles/{n}`, and Restart is `stop` + `start`. One new read-only route (`GET /consoles/{n}/logs`). No settings schema, no `config.toml` change, no image change — and it removes the last reason to open Sunshine's web page (`https://127.0.0.1:28990/troubleshooting` for Unpair All, L93).

Second slice: `[consoles.settings]` + `GET/PATCH /consoles/{n}/settings`, `session.sh` reading the rendered `sunshine.conf`, and the Picture quality and Sound screens with their presets. Then Controls and the advanced fold.

## 5. What cannot be integrated, and why

- **Applying a setting to a running stream.** No config key is read after Sunshine's start (`config::parse` → `apply_config`). `POST /api/restart` would re-exec Sunshine and drop the stream while leaving the game running untracked, so the app only restarts the whole console (`ocd` stop + start).
- **Sunshine's web page and its session**: login, password, CSRF, welcome page, page language. We never show it, its port stays loopback-only and out of the firewall block (L20, L49); the app never holds its password.
- **Apps and commands** (`apps.json`, `cmd`, `working-dir`, `prep-cmd`, `detached`, `detach`, `wait-all`, `exit-timeout`, `global_prep_cmd`): these run arbitrary programs in the session; `apps.json` is ours.
- **Display-device management** (`dd_*`): Windows-only here and it would touch the host desktop (S8).
- **Windows/macOS-only settings**: NVENC Windows options, QuickSync/AMF/VideoToolbox encoders, ViGEmBus and the paid virtual HID driver, `virtual_sink`, `install_steam_audio_drivers`, key repeat and scancodes, `nvenc_split_encode`, `system_tray`, `notify_pre_releases`, `locale`.
- **Other encoders**: the image pins `nvenc`; AMD, Intel, VAAPI, Vulkan and software keys do nothing there (per-console hardware a later decision if we publish for other GPUs).
- **Moonlight-side choices**: resolution, frame rate, bitrate request, HDR, codec preference and "optimize game settings" are chosen by the client per stream; Sunshine's only caps are `max_bitrate` and `minimum_fps_target`.
- **Duplicated or online pages**: force-close app (we have `close-game`), app covers (we have game covers and the optional SteamGridDB key), featured apps and update check (no internet in the slot; Sunshine version pinned), `/api/browse` filesystem browser.

## 6. Open questions for the owner

1. Pad type stays fixed to Xbox One as in L86 (no hidraw exposed to the console), or should the app ever offer a DualSense-style pad (needs hidraw again)?
2. Are the three picture presets (Fast / Balanced / Best picture) plus "Video format" enough, with raw keys only behind "Avanzado"?
3. Per-console settings edited while the console runs: save and apply at the next start with a visible "applies on restart" notice and a Restart button — or refuse editing while the console is running?
4. Firewall state in the app: keep it CLI-only (`ocd console firewall`, needs the polkit prompt) or add a read-only view?
5. Sound: is a single on/off enough, or should the app expose anything else (there is no microphone in a slot today)?
