# Open Console launcher page (T6c2)

The console launcher's Svelte 5 page. It follows the chosen design
[`design/launcher/04-calma.html`](../../design/launcher/04-calma.html) with the
L74 change: there is no separate «Jugar» button (the hint says it) and the
information block stays inside the safe margin.

The page is deliberately self-contained: it has **no network, file or socket
access**. While a profile opens the page offers no cancel button and ignores
accept/back; `opening_game` offers «Volver a los juegos» (`cancel_opening()`)
and «Ver qué está pasando» (`show_source()`), focuses «Ver qué está pasando»
by default and ignores A/B during the first 2.5 s after the screen appears (a
held or repeated launching press never cancels), and shows that the game needs
an answer when `game.attention` is true. Its status line shows the source's
`game.stage` text instead of elapsed seconds (with `game.progress` it shows the
percentage and a bar), or a neutral truthful text when no stage has arrived;
stages follow the last snapshot even if they repeat or go backwards. Closing
shows «Cerrando el juego» then «Cerrando el cliente» text from the stage. Client
names are data (`game.client`) from the source label table, so no page copy
names Steam; a source without a client label uses neutral text. `game_failed`
maps to «No se pudo abrir el juego» / «No se pudo abrir el juego. Inténtalo de
nuevo en un momento.». `playing` with `game.waiting: true` is the waiting view
for a game that already runs while its window has not appeared: it offers «Ver
qué está pasando» (`show_source()`) when `game.source_window` says a
source/game window exists (default focus there) and a visible «Abrir menú»
(`open_menu()`), and A/B never close or cancel the running game; the pad chord
opens the menu through the logic. The opening and waiting texts do not promise
a time; the missing-pad notice only asks to connect a controller (the product
has no keyboard handling).
 It receives whole state snapshots and input events, draws them, and
sends small actions back through one module (`src/bridge.js`). All logic — the
slot socket, pad reading, windows and screen ownership — lives in the Rust
launcher (`crates/oc-launcher`, T6c1); T6d joins both inside the Tauri 2 window.

## Run, test, build

Requirements: Node `^22.12` (or `>=24`), `npm`, and Firefox for the layout check
(WebKitGTK 2.54 is the product runtime, Firefox is only the test browser).

```bash
npm ci          # install the committed lockfile
npm run dev     # Vite dev server with the fake bridge (development only)
npm test        # Vitest: 76 tests (logic helpers, fake bridge, bridge, build, DOM flows)
npm run build   # production build in dist/, relative paths, no fake bridge
npm run check   # svelte-check (0 errors, 0 warnings)
npm run layout  # Firefox layout check + screenshots at 1920x1080
```

`npm run layout` builds a test-mode bundle (with the fake bridge) into a
temporary directory outside the repository, serves it locally under the
production CSP, drives headless Firefox through WebDriver BiDi with its own
temporary profile, checks 25 scenarios at 6 viewports (1920x1080, 1280x720,
3840x2160, 1920x1200, 1024x768, 2400x1080) and writes screenshots to
`/tmp/oc-page-shots/`. It removes its build and profile scratch directories and
stops Firefox when done.

The production build is static and works at first paint with no network: one
HTML file, one stylesheet and one ES module with relative `./assets/...` paths,
no inline scripts, no external fonts or URLs, system font stack only.

## Interface with the logic (as implemented)

The binding contract is L74 of
[`odd/tasks/phase-1-remote-session.md`](../../odd/tasks/phase-1-remote-session.md);
this is its English rendering as implemented by this page.

### State (version 1)

Sent whole at start and on every change:

```text
{
  version: 1,
  console: { name },
  locale,
  connection: "ok" | "reconnecting",
  screen,                        // see below
  profiles: [{ id, name, image?, status: "free" | "in_use" | "unavailable", where? }],
  profile?: { id, name, image? },
  games: [{ key, source, name, installed,
            description?, genres?, developer?,
            images: { cover?, wide?, logo? } }],
  game?: { key, name, state: "opening" | "running" | "closing",
            stage?, progress?, client?, attention?: true,
            waiting?: true, source_window?: true },
  error?: { code, retry },
  pad: { connected }
}
```

- `screen`: `loading`, `profiles`, `opening_profile`, `games`, `opening_game`,
  `playing`, `menu` (over a running game), `closing_game`, `closing_profile`,
  `error`.
- `image` values are opaque URLs. Only `oc-image:`, `http://oc-image.localhost/`
  and `data:image/...` URLs are used (`src/lib/images.js`); anything else is
  treated as missing and the page draws the fallback art.
- `key` is opaque; `source` is a short label shown only in the source pill.
  `genres` is a list of strings. Game names, descriptions, profile names and the
  console name are rendered strictly as text, never as HTML.
- `where` is shown as `En uso en <where>` (or `In use on <where>`). Profiles
  with `in_use` or `unavailable` cannot be picked; the page explains why.
- `game.stage` is one of `starting_client`, `updating_client`, `signing_in`,
  `syncing`, `installing`, `preparing_graphics`, `launching`, `closing_game`,
  `closing_client`; unknown values are treated as absent. `game.progress` is an
  integer 0-100, meaningful only with `stage`; invalid progress is ignored.
  `game.client` is the source's client display label as data (for example
  `"Steam"`); when absent the stage copy uses neutral text. Old `ocd` without
  these fields shows the neutral opening text and the previous closing screen.
- `game.attention: true` shows the page text that the game needs an answer in
  the opening screen (never mentions any source; no time promise).
- `game.waiting: true` is additive (interface version stays 1): on `playing`,
  the launcher is in front without an eligible game window and the page shows
  the waiting view. `game.source_window: true` says a non-launcher window
  already exists that `show_source()` can bring to the front. Both are omitted
  when false.
- `locale`: anything starting with `es` selects Spanish; everything else uses
  English. Missing pieces fall back to English. Texts live in
  `src/i18n/es.js` and `src/i18n/en.js`.
- `error.code` is mapped to readable title/body plus a way out. Every launcher
  state code and daemon pick/launch error code is listed in
  `src/i18n/index.js` (including `restart_required`, `game_not_ready`,
  `game_missing`, `pick_failed` and `launch_failed`); unknown codes use the
  general error. `restart_required` tells the player the console must be
  restarted from the desktop app and offers no retry. The page
  never shows a raw code or a system/daemon message.
- `error.retry` shows the retry button. `retry()` and `dismiss_error()` are sent
  only when the error screen is shown.

### Input events from the logic (pad, only while the launcher is in front)

`up`, `down`, `left`, `right`, `accept`, `back`, `prev`, `next`, `menu`
(repeats already applied). `menu` is accepted and ignored by the page: the
logic changes `screen` to `menu`/`playing` when it raises or lowers the launcher
over a running game. The page handles every other input, plus mouse clicks on
the visible controls, with:

| Screen | Inputs / actions |
| --- | --- |
| `profiles` | left/right move (wrap), prev/next move by 3, accept picks a free profile (`pick_profile(id)`); locked profiles show a notice and send nothing |
| `games` | left/right move (clamp), prev/next move by 4, accept launches (`launch(key)`), back sends `leave_profile()` with no confirmation |
| `opening_profile` | no action (the logic cannot cancel a pick in flight; the page offers no cancel) |
| `opening_game` | default focus on the harmless «Ver qué está pasando»; left/right/up/down move focus between «Volver a los juegos» and «Ver qué está pasando»; A and B are ignored during the first 2.5 s after the screen appears; then accept sends `show_source()` or `cancel_opening()` for the focused button and back sends `cancel_opening()`; hints show the focused A choice (`Ver qué está pasando` / `Volver a los juegos`) and B `Volver a los juegos` |
| `playing` (window in front) | no page action (the game is in front) |
| `playing` (waiting view) | left/right/up/down move between «Ver qué está pasando» (when `source_window` is true) and «Abrir menú»; accept sends `show_source()` or `open_menu()`; back/B does nothing (never closes or cancels the running game) |
| `menu` | up/down cycle the three items, accept chooses, back sends `resume_game()`; «Cerrar juego» opens a page confirmation → `close_game()`; «Cambiar perfil» opens a page confirmation → `leave_profile()` |
| `closing_game`, `closing_profile`, `loading` | ignored |
| `error` | left/right cycle the buttons, accept triggers `retry()` or `dismiss_error()`, back sends `dismiss_error()` |

Confirmations are page-owned dialogs shown while the state stays on `menu`.
«Cancelar» has focus by default; left/right moves between the two buttons;
back/Escape cancels without sending anything. The dialogs also close if the
state changes (screen changes, the running game key changes, or the state
leaves `menu`) while they are open. Leaving a profile with no game open never
asks for confirmation.

`leave_profile()` over a running game is the change-profile action (the logic
would close the game and leave the profile). `resume_game()` returns from the
menu to the game without closing it.

### Actions (page → logic)

`pick_profile(id)`, `leave_profile()`, `launch(key)`, `cancel_opening()`,
`show_source()`, `open_menu()`, `resume_game()`, `close_game()`, `retry()`,
`dismiss_error()`. An action that does not fit the current screen is not sent.

### Page-owned state

Focus, dialogs, the profile-opening elapsed counter, the clock/greeting and
animation belong to the page; the game opening/closing stage and progress are
data from the logic, not a timer. The opening screen's 2.5 s A/B guard is
page-owned and starts again whenever `opening_game` appears or its game key
changes. Focus is remembered by
profile `id` and game `key` and reconciled when lists reorder or change,
falling back to the previous index clamped to the list.
Only the focused row window is rendered: the game row keeps at most 17 items in
the DOM (spacers preserve the real row width and scroll position) so a hundred
games stay fluid and images are only loaded when their item enters the window.

## Bridge and Tauri 2 names

`src/bridge.js` is the only file the page imports to talk to the logic. It
exports exactly:

```js
onState(cb)      // cb(state) on start and on every change; returns an unsubscribe function
onInput(cb)      // cb(name) for each input event; returns an unsubscribe function
send(action, arg) // arg is omitted for actions without an argument
```

Vite resolves `#bridge-impl` (see `vite.config.js`):

- Development, tests and the layout check: `src/bridge.fake.js`.
- Production build (`npm run build`): `src/bridge.tauri.js` and `@tauri-apps/api`.
  The fake module is not in the production bundle (verified by
  `tests/build.test.js`, which checks a real production build).

The Tauri 2 host (T6d) must provide:

| Direction | Name | Payload |
| --- | --- | --- |
| Tauri command | `launcher_ready` | no args; called once after the page subscribes; answer by emitting the current state |
| Tauri command | `launcher_send` | `{ action: string, arg: any \| null }` (`null` when omitted) |
| Tauri event | `launcher:state` | full state object (version 1), emitted at start and each change |
| Tauri event | `launcher:input` | one input event name string |

The real bridge uses `invoke` and `listen` from `@tauri-apps/api/core` and
`@tauri-apps/api/event` (global `window.__TAURI_INTERNALS__`, no `withGlobalTauri`
needed). It catches missing Tauri cleanly, so the built page opened in a plain
browser shows its loading screen without throwing.

### CSP

`index.html` carries the required meta CSP:

```text
default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline';
img-src oc-image: http://oc-image.localhost data:; font-src 'self';
connect-src ipc: http://ipc.localhost
```

`connect-src ipc: http://ipc.localhost` is the only addition and exists for
Tauri 2 IPC; `img-src` already allows the image schemes the logic uses. T6d
must serve the page with this CSP (or the same policy plus whatever Tauri's own
injection requires), register the image protocol/host behind `oc-image:` /
`http://oc-image.localhost`, and keep the assets relative. There are no inline
scripts; inline `style` attributes are used only for CSS variables referencing
`src/styles/tokens.css` and calculated spacer widths.

## Fake bridge (development and tests only)

`src/bridge.fake.js` simulates the whole flow in a normal browser:

- 12 mixed-source games as in the artboard, with generated data-URI covers/wide
  art/logos for a few of them and no images for the hand-added game.
- Free, in-use (with `where`) and unavailable profiles, with neutral fictional
  names; avatars are a generated data-URI image for one profile and initials
  for the rest.
- Slow opening: profile 1.8 s (no cancel while it opens), game 4 s through the
  T11 stages (`starting_client` to `launching` with progress), closing game
  1.2 s through `closing_game` then `closing_client`, closing profile 0.9 s,
  initial loading 350 ms; cancelling an opening also passes through closing.
- Picking the profile `Dani` fails with each mapped error code in turn (so every
  error code can be reviewed); retry repeats and cycles, dismiss returns.
- Keyboard mapping on the dev page: arrows → left/right/up/down, Enter/Space →
  accept, Escape → back, PageUp/PageDown → prev/next, `M` → menu. `M` also
  toggles `playing` ↔ `menu` as the logic chord would.
- Debug query parameters (dev only) select a screen/state immediately for review:
  `?screen=<screen>`, `?locale=en|es`, `?code=<error code>`, `?retry=0`,
  `?empty=profiles|games`, `?hundred=1`, `?long=1`, `?broken=1`,
  `?pad=off`, `?connection=reconnecting`, `?waiting=1`, `?source=1`,
  `?stage=<stage>&progress=<0-100>` (any T11 stage on `opening_game` or
  `closing_game`) and `?client=0` (simulate a source without a client label).
  Normal development (`npm run dev` without a query) starts at loading and
  runs the full flow.

## How to replace the page

The page is replaceable because the Rust side only knows the interface above
and the Tauri event/command names. To swap in another page:

1. Implement `onState` / `onInput` / `send` over the same Tauri events and
   commands (`launcher:state`, `launcher:input`, `launcher_ready`,
   `launcher_send`).
2. Produce static assets with relative URLs, no inline scripts and no external
   fonts/URLs, and respect the CSP (plus `connect-src ipc: http://ipc.localhost`
   for Tauri IPC).
3. Keep the logic's screen ownership: the page must not invent transitions, and
   it must keep confirmations for closing a game or changing profile over a
   running game with «Cancelar» focused.
4. Put colours, sizes and motion in one token file
   (`src/styles/tokens.css` is the starting point) and keep untrusted state
   strings as text only; image URLs must stay restricted to the expected
   schemes.
5. Point T6d's build stage at the new output and keep the production build free
   of the fake bridge and any network calls.

## Files

```text
launcher/page/
  index.html                 CSP meta, no inline script, favicon data URI
  src/main.js                mounts App
  src/App.svelte             flow, focus, dialogs, input handling, screen layout
  src/bridge.js              the only bridge entry point (interface above)
  src/bridge.tauri.js        real Tauri 2 events/commands adapter
  src/bridge.fake.js         dev/test fake bridge + scenarios
  src/components/            TopBar, Hints, ProfilePicker, GamesRow, GameInfo,
                             Hero, HeroMedia, Avatar, GameCover, GenCover, GenHero
  src/i18n/                  es.js, en.js, index.js (locale + error code map)
  src/lib/                   focus.js, images.js, art.js
  src/styles/tokens.css      all colours, sizes and motion tokens
  tests/                     Vitest (jsdom) tests and production build check
  scripts/layout-check.mjs   headless Firefox layout check + screenshots
```

## Deviations from the 04-calma artboard (and why)

- No «Jugar» button (L74): the focused game launches with A/Enter and the hint
  reads «Jugar».
- Progress bars never animate indefinitely: the task forbids constant
  animation. With `game.progress` the bar fills to the reported percentage and
  the percentage is shown; without progress the bar keeps its static 04-calma
  fill. Only profile opening still shows elapsed time as text; game opening
  shows the stage text instead. Transitions respect
  `prefers-reduced-motion`.
- The error screen does not show a raw daemon detail line: only mapped readable
  text and recovery buttons (never raw codes/messages).
- `playing` with the game window in front has no menu button: raising the menu
  is logic-owned state (pad combination / screen `menu`); the waiting view
  (launcher in front, no eligible window) has a visible «Abrir menú» option as
  well as the pad combination.
- The game information block is anchored above the bottom safe margin
  (`--safe-bottom`) so it never collides with the hints or the pad notice.
- Sample data uses fictional profile names and generated programmatic art in
  the dev fake; the product itself never embeds copyrighted images or names.

## Accessibility and motion

- Visible focus ring on the focused control, semantic buttons with accessible
  names, `role="dialog"` + `aria-modal` for confirmations, `role="status"` /
  `aria-live` for the reconnecting, locked-profile and pad notices.
- Dialogs move focus to «Cancelar» on open; closing returns focus to the menu
  item that opened it. Focus is also restored by profile id/game key as lists
  change.
- Reduced motion removes all transitions; there are no infinite animations.
- Text scales with the viewport unit (`min(100vw / 19.2, 100vh / 10.8)`); long
  names wrap or ellipsis without breaking layout; the row is virtualized for
  large libraries.

## Dependencies and build

Runtime: `svelte` 5.63.0, `@tauri-apps/api` 2.13.0.
Dev: `vite` 8.4.6, `@sveltejs/vite-plugin-svelte` 7.4.0, `vitest` 5.1.2,
`jsdom` 31.3.0, `svelte-check` 4.8.2, `typescript` 5.9.3.
`npm audit` reports 0 vulnerabilities. The only dependency with an install
script is optional `fsevents` (macOS only, not installed on Linux); no
dependency downloads binaries at install time on Linux.

Production build (`npm run build`): `dist/index.html` 0.66 kB,
`dist/assets/*.css` 25.37 kB (5.77 kB gzip), `dist/assets/*.js` 110.92 kB
(36.09 kB gzip). The layout check is 23 scenarios × 6 viewports = 138 checks.
