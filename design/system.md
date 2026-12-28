# Open Console design system

The design system of the Open Console desktop product, synced read-only from the
sources present on branch `feat/desktop-app`. The product is one desktop app
with two views (`plan.md`): a console view (fullscreen, remote screen on a TV,
gamepad first) and an administration view (window, mouse, text). The only UI
sources in this tree are the console launcher page (`launcher/page`) and its
Tauri host (`launcher/shell`); no desktop administration window CSS or tokens
exist yet, so nothing here invents them.

All values below are recorded verbatim from the sources. Every custom property
is listed under the `##` group that matches its value type; the source cell
gives the defining file and line.

## Sources read

- `launcher/page/src/styles/tokens.css` — 248 `--*` custom properties on `:root`, base reset, generated cover/hero art rules, derived backdrop rule, reduced-motion rule and cursor rule. No Tailwind, no `@theme`, no `[data-theme]`, no other token file.
- `launcher/page/index.html` — CSP meta (`font-src 'self'`, `style-src 'self' 'unsafe-inline'`, no external origins), title `Open Console`; no font links.
- `launcher/page/src/App.svelte` — screen layout and shared `.btn`, `.panel`, `.bar`, `.kicker`, `.stage`, `.mark`, `.mitem` styles consuming the tokens.
- `launcher/page/src/components/TopBar.svelte`, `Hints.svelte`, `ProfilePicker.svelte`, `GamesRow.svelte`, `GameInfo.svelte`, `Hero.svelte`, `HeroMedia.svelte`, `GameCover.svelte`, `GenCover.svelte`, `GenHero.svelte`, `Avatar.svelte` — component markup and scoped styles consuming the tokens; literal values noted below.
- `launcher/page/src/lib/art.js` — palette count 6 and avatar colour count 8, hash-selected from game name / profile id.
- `launcher/page/src/i18n/en.js`, `es.js`, `index.js` — product copy (English is the fallback locale) and the error-code map.
- `launcher/page/vite.config.js`, `launcher/page/package.json` — Svelte 5 + Vite; no Tailwind and no font packages.
- `launcher/shell/tauri.conf.json` — window 1920×1080 fullscreen, transparent, `backgroundColor: "#0d1412"`, CSP.
- `launcher/shell/src/main.rs` — WebKit background set to the same `#0d1412` RGB, context menu disabled, devtools off.
- `launcher/shell/README.md`, `launcher/page/README.md` — documented window, bridge, motion and accessibility behaviour.
- `plan.md` (lines 103, 150, 227) — one desktop app with an administration view (window, mouse) and a console view (fullscreen, gamepad); the mouse pointer is hidden in the console UI.

No sources were edited for this sync. No other token file, Tailwind config,
`@theme`, `[data-theme]` or `@font-face` exists in `launcher/page` or
`launcher/shell`.

## Token groups

| Group | Tokens |
| --- | --- |
| Colours | 73 |
| Typography | 44 |
| Spacing | 57 |
| Sizing and layout | 48 |
| Radius | 9 |
| Shadows | 2 |
| Focus rings | 12 |
| Motion | 3 |
| **Total** | **248** |

## Value scale and root sizing

`launcher/page/src/styles/tokens.css:276-277` sets the root size:

```css
html {
  font-size: min(calc(100vw / 19.2), calc(100vh / 10.8));
}
```

Every token value in `rem` is therefore a viewport unit, not a fixed CSS pixel:
at 1920×1080 `1rem = 100px` (`--fs-body: 0.28rem` renders as 28px,
`--mx: 0.96rem` as 96px); at 1280×720 `1rem = 66.67px`. All values below are the
literal token values from the file. The dark palette is the only theme.

## Colours


The palette is dark-only; there is no light theme, `[data-theme]` or `@theme`
block in the sources. `--pal0`–`--pal5` and `--av-0`–`--av-7` are applied by
class (`.palette-0` … `.palette-5` and `.avatar-color-0` … `.avatar-color-7` in
`tokens.css:332-346`, consumed by `GenCover.svelte`, `GenHero.svelte`,
`HeroMedia.svelte` and `Avatar.svelte`). Usage names the component or rule that
consumes each token; "declared" means no consumer was found.


### Core surfaces and text

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--bg` | `#0d1412` | App/page background; launcher window background in `launcher/shell` and Tauri config. | `launcher/page/src/styles/tokens.css:4` |
| `--surface` | `#131d19` | Menu panel and confirmation dialog background. | `launcher/page/src/styles/tokens.css:5` |
| `--surface-2` | `#1b2823` | Buttons, menu items, notices, progress track and error mark background. | `launcher/page/src/styles/tokens.css:6` |
| `--surface-3` | `#24352d` | Declared; no usage found in `launcher/page`. | `launcher/page/src/styles/tokens.css:7` |
| `--edge` | `#2e4339` | Border of buttons, panels, notices, profile notice and error mark. | `launcher/page/src/styles/tokens.css:8` |
| `--edge-soft` | `#35483e` | Border of the game source pill in `GameInfo`. | `launcher/page/src/styles/tokens.css:9` |
| `--text` | `#f7f2e7` | Primary foreground text. | `launcher/page/src/styles/tokens.css:10` |
| `--muted` | `#b9c7bc` | Secondary text: top bar, welcome greeting, centered body copy, game meta, elapsed time, pad note. | `launcher/page/src/styles/tokens.css:11` |
| `--quiet` | `#9fb0a4` | Tertiary text: console tag, cue position, source pill label, stage hint, combo note. | `launcher/page/src/styles/tokens.css:12` |
| `--desc` | `#e3dccd` | Game description text in `GameInfo`. | `launcher/page/src/styles/tokens.css:28` |

### Accent, focus and state

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--accent` | `#f4b860` | Kickers, primary button and focused menu item fill, progress bar fill, attention text, reconnecting notice text. | `launcher/page/src/styles/tokens.css:13` |
| `--accent-ink` | `#23180a` | Text on `--accent` (primary button, focused menu item). | `launcher/page/src/styles/tokens.css:14` |
| `--accent-sub` | `rgba(35, 24, 10, 0.78)` | Sub-label of the focused menu item, drawn on `--accent`. | `launcher/page/src/styles/tokens.css:15` |
| `--focus` | `#ffe9c2` | Focus outline colour for buttons, menu items, game covers and the profile avatar ring. | `launcher/page/src/styles/tokens.css:16` |
| `--danger` | `#ffb3a3` | Lock badge icon, locked profile state text and error mark glyph. | `launcher/page/src/styles/tokens.css:17` |
| `--danger-surface` | `#4d211c` | Danger button background. | `launcher/page/src/styles/tokens.css:18` |
| `--danger-text` | `#ffd9d1` | Danger button label. | `launcher/page/src/styles/tokens.css:19` |
| `--danger-edge` | `#6d3028` | Danger button border. | `launcher/page/src/styles/tokens.css:20` |

### Media, avatars and profiles

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--cover-bg` | `#141d19` | Placeholder background behind game covers and the launch cover. | `launcher/page/src/styles/tokens.css:21` |
| `--avatar-bg` | `#1a2622` | Fallback background of a profile avatar. | `launcher/page/src/styles/tokens.css:22` |
| `--avatar-ink` | `#f7f2e7` | Avatar initial letter colour. | `launcher/page/src/styles/tokens.css:23` |
| `--lock-badge-bg` | `#15201c` | Circular lock badge background on locked profiles. | `launcher/page/src/styles/tokens.css:24` |
| `--profile-name` | `#cfd9cf` | Profile name label. | `launcher/page/src/styles/tokens.css:25` |
| `--profile-name-focused` | `#fff8ea` | Focused profile name label. | `launcher/page/src/styles/tokens.css:26` |
| `--profile-name-locked` | `#9fb0a4` | Locked profile name label. | `launcher/page/src/styles/tokens.css:27` |

### Overlays, veils and atmosphere

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--brand-ink` | `rgba(247, 242, 231, 0.5)` | Brand line text colour when shown. | `launcher/page/src/styles/tokens.css:29` |
| `--cue-off` | `rgba(247, 242, 231, 0.26)` | Disabled chevron colour of the game row position cue. | `launcher/page/src/styles/tokens.css:30` |
| `--hero-veil` | `rgba(9, 14, 12, 0.8)` | Full-screen veil over the hero while opening/playing, and behind the menu or dialog. | `launcher/page/src/styles/tokens.css:31` |
| `--atmos-glow-1` | `rgba(244, 184, 96, 0.17)` | First radial glow of the ambient background. | `launcher/page/src/styles/tokens.css:32` |
| `--atmos-glow-2` | `rgba(86, 150, 128, 0.22)` | Second radial glow of the ambient background. | `launcher/page/src/styles/tokens.css:33` |
| `--atmos-glow-3` | `rgba(40, 70, 60, 0.5)` | Third radial glow of the ambient background. | `launcher/page/src/styles/tokens.css:34` |
| `--hero-fade-0` | `rgba(13, 20, 18, 0.92)` | Hero gradient stop at 0%. | `launcher/page/src/styles/tokens.css:58` |
| `--hero-fade-1` | `rgba(13, 20, 18, 0.62)` | Hero gradient stop at 14%. | `launcher/page/src/styles/tokens.css:59` |
| `--hero-fade-2` | `rgba(13, 20, 18, 0)` | Hero gradient stop at 34%. | `launcher/page/src/styles/tokens.css:60` |
| `--hero-fade-3` | `rgba(13, 20, 18, 0.5)` | Hero gradient stop at 72%; the gradient ends at `--bg` at 100%. | `launcher/page/src/styles/tokens.css:61` |

### Controller glyphs

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--glyph-a-bg` | `#74cf62` | A button glyph background. | `launcher/page/src/styles/tokens.css:62` |
| `--glyph-a-ink` | `#0d1f14` | A button glyph letter. | `launcher/page/src/styles/tokens.css:63` |
| `--glyph-b-bg` | `#f07f6b` | B button glyph background. | `launcher/page/src/styles/tokens.css:64` |
| `--glyph-b-ink` | `#2a0a06` | B button glyph letter. | `launcher/page/src/styles/tokens.css:65` |
| `--glyph-key-bg` | `#d7dde3` | Keyboard and shoulder glyph background (arrows, LB/RB, SELECT/START). | `launcher/page/src/styles/tokens.css:66` |
| `--glyph-key-ink` | `#16181a` | Keyboard and shoulder glyph letter. | `launcher/page/src/styles/tokens.css:67` |

### Generated art palettes

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--pal0-g1` | `#1f3b34` | Palette 0 (hash-selected by game name in `src/lib/art.js`); gradient start of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:71` |
| `--pal0-g2` | `#2f5a4a` | Palette 0 (hash-selected by game name in `src/lib/art.js`); gradient end of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:72` |
| `--pal0-ac` | `#f0c26a` | Palette 0 (hash-selected by game name in `src/lib/art.js`); accent band and glow of the generated art. | `launcher/page/src/styles/tokens.css:73` |
| `--pal0-ink` | `#f6efdf` | Palette 0 (hash-selected by game name in `src/lib/art.js`); initial letter and detail ink of the generated art. | `launcher/page/src/styles/tokens.css:74` |
| `--pal1-g1` | `#2c2a4a` | Palette 1 (hash-selected by game name in `src/lib/art.js`); gradient start of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:75` |
| `--pal1-g2` | `#494078` | Palette 1 (hash-selected by game name in `src/lib/art.js`); gradient end of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:76` |
| `--pal1-ac` | `#f2a36b` | Palette 1 (hash-selected by game name in `src/lib/art.js`); accent band and glow of the generated art. | `launcher/page/src/styles/tokens.css:77` |
| `--pal1-ink` | `#f6efdf` | Palette 1 (hash-selected by game name in `src/lib/art.js`); initial letter and detail ink of the generated art. | `launcher/page/src/styles/tokens.css:78` |
| `--pal2-g1` | `#3a2a22` | Palette 2 (hash-selected by game name in `src/lib/art.js`); gradient start of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:79` |
| `--pal2-g2` | `#6a4630` | Palette 2 (hash-selected by game name in `src/lib/art.js`); gradient end of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:80` |
| `--pal2-ac` | `#f4b860` | Palette 2 (hash-selected by game name in `src/lib/art.js`); accent band and glow of the generated art. | `launcher/page/src/styles/tokens.css:81` |
| `--pal2-ink` | `#fbf1dc` | Palette 2 (hash-selected by game name in `src/lib/art.js`); initial letter and detail ink of the generated art. | `launcher/page/src/styles/tokens.css:82` |
| `--pal3-g1` | `#163246` | Palette 3 (hash-selected by game name in `src/lib/art.js`); gradient start of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:83` |
| `--pal3-g2` | `#2c5674` | Palette 3 (hash-selected by game name in `src/lib/art.js`); gradient end of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:84` |
| `--pal3-ac` | `#ffd166` | Palette 3 (hash-selected by game name in `src/lib/art.js`); accent band and glow of the generated art. | `launcher/page/src/styles/tokens.css:85` |
| `--pal3-ink` | `#eef7f8` | Palette 3 (hash-selected by game name in `src/lib/art.js`); initial letter and detail ink of the generated art. | `launcher/page/src/styles/tokens.css:86` |
| `--pal4-g1` | `#3d2436` | Palette 4 (hash-selected by game name in `src/lib/art.js`); gradient start of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:87` |
| `--pal4-g2` | `#6b3550` | Palette 4 (hash-selected by game name in `src/lib/art.js`); gradient end of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:88` |
| `--pal4-ac` | `#f0b8de` | Palette 4 (hash-selected by game name in `src/lib/art.js`); accent band and glow of the generated art. | `launcher/page/src/styles/tokens.css:89` |
| `--pal4-ink` | `#fbe9f6` | Palette 4 (hash-selected by game name in `src/lib/art.js`); initial letter and detail ink of the generated art. | `launcher/page/src/styles/tokens.css:90` |
| `--pal5-g1` | `#243b2e` | Palette 5 (hash-selected by game name in `src/lib/art.js`); gradient start of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:91` |
| `--pal5-g2` | `#3e5f45` | Palette 5 (hash-selected by game name in `src/lib/art.js`); gradient end of the generated cover and hero backdrops. | `launcher/page/src/styles/tokens.css:92` |
| `--pal5-ac` | `#e8e3c9` | Palette 5 (hash-selected by game name in `src/lib/art.js`); accent band and glow of the generated art. | `launcher/page/src/styles/tokens.css:93` |
| `--pal5-ink` | `#f7f2e7` | Palette 5 (hash-selected by game name in `src/lib/art.js`); initial letter and detail ink of the generated art. | `launcher/page/src/styles/tokens.css:94` |

### Profile avatar colours

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--av-0` | `#2f4a3a` | Avatar colour 0 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:97` |
| `--av-1` | `#2a3350` | Avatar colour 1 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:98` |
| `--av-2` | `#20362e` | Avatar colour 2 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:99` |
| `--av-3` | `#4a2f45` | Avatar colour 3 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:100` |
| `--av-4` | `#213c44` | Avatar colour 4 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:101` |
| `--av-5` | `#1f3a4a` | Avatar colour 5 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:102` |
| `--av-6` | `#3a4a55` | Avatar colour 6 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:103` |
| `--av-7` | `#4b3a2a` | Avatar colour 7 (hash-selected by profile id in `src/lib/art.js`). | `launcher/page/src/styles/tokens.css:104` |

## Typography

The only declared family is the `--font` system stack; components never set
another family, and the page CSP allows only `font-src 'self'` without any font
file. Sizes, line heights and letter spacing are tokens (tables below); font
weights, `text-transform: uppercase` and a few line-height/letter-spacing
values are literals in component styles and are recorded separately after the
tables. All `--fs-*` values scale with the root viewport unit described above.


### Font family

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--font` | `system-ui, 'Segoe UI', Roboto, 'Noto Sans', 'DejaVu Sans', sans-serif` | The only font family declared: system UI stack. No `@font-face`, web font or font file exists in `launcher/page` or `launcher/shell`; the page CSP sets `font-src 'self'`. | `launcher/page/src/styles/tokens.css:230` |

### Font sizes

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--fs-body` | `0.28rem` | Default body text size (`body` rule in `tokens.css`). | `launcher/page/src/styles/tokens.css:231` |
| `--fs-top` | `0.28rem` | Top bar profile name and left label. | `launcher/page/src/styles/tokens.css:232` |
| `--fs-tag` | `0.25rem` | Console tag in the top bar. | `launcher/page/src/styles/tokens.css:233` |
| `--fs-mini` | `0.24rem` | Cue position in the top bar and mini avatar initial. | `launcher/page/src/styles/tokens.css:234` |
| `--fs-profile` | `0.42rem` | Profile name under the avatar. | `launcher/page/src/styles/tokens.css:235` |
| `--fs-state` | `0.24rem` | Profile state text (In use / Unavailable). | `launcher/page/src/styles/tokens.css:236` |
| `--fs-notice` | `0.26rem` | Profile notice and reconnecting notice. | `launcher/page/src/styles/tokens.css:237` |
| `--fs-welcome` | `0.36rem` | Greeting line above the profile heading. | `launcher/page/src/styles/tokens.css:238` |
| `--fs-h1` | `0.68rem` | Profile picker heading. | `launcher/page/src/styles/tokens.css:239` |
| `--fs-center-h1` | `0.52rem` | Heading of centered screens (loading, opening, error) and empty-games heading. | `launcher/page/src/styles/tokens.css:240` |
| `--fs-desc` | `0.27rem` | Body copy of centered screens and empty profile state. | `launcher/page/src/styles/tokens.css:241` |
| `--fs-title` | `0.46rem` | Focused game title in `GameInfo`. | `launcher/page/src/styles/tokens.css:242` |
| `--fs-meta` | `0.26rem` | Game meta line (genres and developer). | `launcher/page/src/styles/tokens.css:243` |
| `--fs-source` | `0.24rem` | Source pill label. | `launcher/page/src/styles/tokens.css:244` |
| `--fs-hint` | `0.27rem` | Controller hint text at the bottom right. | `launcher/page/src/styles/tokens.css:245` |
| `--fs-glyph` | `0.24rem` | Glyph letter inside controller badges. | `launcher/page/src/styles/tokens.css:246` |
| `--fs-kicker` | `0.24rem` | Uppercase kicker above centered headings. | `launcher/page/src/styles/tokens.css:247` |
| `--fs-clock` | `0.3rem` | Clock digits and cue chevrons in the top bar. | `launcher/page/src/styles/tokens.css:248` |
| `--fs-brand` | `0.24rem` | Brand line text. | `launcher/page/src/styles/tokens.css:249` |
| `--fs-elapsed` | `0.24rem` | Elapsed seconds and stage status line. | `launcher/page/src/styles/tokens.css:250` |
| `--fs-btn` | `0.3rem` | Button labels. | `launcher/page/src/styles/tokens.css:251` |
| `--fs-panel-h2` | `0.42rem` | Panel heading (menu and confirmation). | `launcher/page/src/styles/tokens.css:252` |
| `--fs-menu-label` | `0.34rem` | Menu item label. | `launcher/page/src/styles/tokens.css:253` |
| `--fs-menu-sub` | `0.24rem` | Menu item sub-label. | `launcher/page/src/styles/tokens.css:254` |
| `--fs-confirm-body` | `0.27rem` | Confirmation dialog body text. | `launcher/page/src/styles/tokens.css:255` |
| `--fs-mark` | `0.4rem` | Error mark glyph. | `launcher/page/src/styles/tokens.css:256` |
| `--fs-gen-cover` | `0.92rem` | Generated cover initial letter. | `launcher/page/src/styles/tokens.css:257` |
| `--fs-gen-hero` | `3.4rem` | Generated hero backdrop letter. | `launcher/page/src/styles/tokens.css:258` |
| `--fs-avatar` | `0.7rem` | Avatar initial letter in the profile picker. | `launcher/page/src/styles/tokens.css:259` |
| `--fs-detail` | `0.24rem` | Stage hint, combo note and pad-disconnected note. | `launcher/page/src/styles/tokens.css:260` |

### Line heights

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--lh-body` | `1.3` | Line height of notices and the pad note. | `launcher/page/src/styles/tokens.css:261` |
| `--title-lh` | `1.04` | Line height of the focused game title. | `launcher/page/src/styles/tokens.css:167` |
| `--desc-lh` | `1.33` | Line height of the game description. | `launcher/page/src/styles/tokens.css:171` |
| `--center-p-lh` | `1.4` | Line height of centered body copy and confirmation body text. | `launcher/page/src/styles/tokens.css:190` |

### Letter spacing

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--ls-tight-1` | `-0.006rem` | Tight tracking for centered screen headings and the empty-games heading. | `launcher/page/src/styles/tokens.css:38` |
| `--ls-tight-2` | `-0.004rem` | Tight tracking for panel headings. | `launcher/page/src/styles/tokens.css:39` |
| `--ls-tight-3` | `-0.005rem` | Tight tracking for the game title and stage status line. | `launcher/page/src/styles/tokens.css:40` |
| `--ls-tight-profile` | `-0.01rem` | Tight tracking for the profile picker heading. | `launcher/page/src/styles/tokens.css:41` |
| `--ls-clock` | `0.01rem` | Tracking of clock digits. | `launcher/page/src/styles/tokens.css:42` |
| `--ls-glyph` | `0.005rem` | Tracking of pill glyphs. | `launcher/page/src/styles/tokens.css:43` |
| `--ls-tag` | `0.03rem` | Wide tracking of uppercase labels: console tag and kickers. | `launcher/page/src/styles/tokens.css:262` |
| `--ls-brand` | `0.04rem` | Tracking of the brand line. | `launcher/page/src/styles/tokens.css:263` |
| `--ls-source` | `0.012rem` | Tracking of the uppercase source pill label. | `launcher/page/src/styles/tokens.css:264` |

### Literal typography values in components

These are not custom properties; they are recorded because the components rely
on them.

| Element / selector | Literal | Source |
| --- | --- | --- |
| `.kicker`, `.center h1`, `.games-empty h1`, `.btn`, `.panel h2`, `.mitem .mlabel`, `.mark`, `.glyph`, `.avatar.initial`, `.gen-cover .gen-letter`, `.gen-hero .gen-letter` | `font-weight: 800` | `launcher/page/src/App.svelte:985,991,1045,1092,1126,1149,1209`, `launcher/page/src/styles/tokens.css:371,408`, `launcher/page/src/components/Hints.svelte:170`, `launcher/page/src/components/Avatar.svelte:52` |
| `.stage`, `.attention`, `.brandline`, `.console-tag`, `.clock`, `.pitem .pname`, `.src` | `font-weight: 700` | `launcher/page/src/App.svelte:1026,1039,1221`, `launcher/page/src/components/TopBar.svelte:105,149`, `launcher/page/src/components/ProfilePicker.svelte:234`, `launcher/page/src/components/GameInfo.svelte:124` |
| `.top-left`, `.connection-notice`, `.cue`, `.hints`, `.gmeta`, `.pstate`, `.pnotice span`, `.pad-note` | `font-weight: 600` | `launcher/page/src/components/TopBar.svelte:76,110,130`, `launcher/page/src/components/Hints.svelte:153`, `launcher/page/src/components/GameInfo.svelte:110`, `launcher/page/src/components/ProfilePicker.svelte:253,280`, `launcher/page/src/App.svelte:1238` |
| `.greet`, `.gdesc`, `.mitem .msub` | `font-weight: 500` | `launcher/page/src/components/ProfilePicker.svelte:138`, `launcher/page/src/components/GameInfo.svelte:94`, `launcher/page/src/App.svelte:1154` |
| `.center h1`, `.games-empty h1` | `line-height: 1.06` | `launcher/page/src/App.svelte:989,1207` |
| `.welcome h1`, `.p-empty h1` | `line-height: 1.04` | `launcher/page/src/components/ProfilePicker.svelte:145` |
| `.panel h2` | `line-height: 1.08` | `launcher/page/src/App.svelte:1125` |
| `.mitem .mlabel` | `line-height: 1.12` | `launcher/page/src/App.svelte:1150` |
| `.pitem .pname` | `line-height: 1.1` | `launcher/page/src/components/ProfilePicker.svelte:235` |
| `.pstate` | `line-height: 1.2` | `launcher/page/src/components/ProfilePicker.svelte:252` |
| `.connection-notice`, `.pad-note` | `line-height: 1.25` | `launcher/page/src/components/TopBar.svelte:116`, `launcher/page/src/App.svelte:1244` |
| `.clock`, `.cue-chev`, `.gen-hero .gen-letter` | `line-height: 1` | `launcher/page/src/components/TopBar.svelte:137`, `launcher/page/src/styles/tokens.css:409` |
| `.gen-cover .gen-letter` | `line-height: 0.8`, `letter-spacing: -0.04rem` | `launcher/page/src/styles/tokens.css:372,374` |
| `.gen-hero .gen-letter` | `letter-spacing: -0.18rem` | `launcher/page/src/styles/tokens.css:410` |
| `.kicker`, `.console-tag`, `.src` | `text-transform: uppercase` | `launcher/page/src/App.svelte:983`, `launcher/page/src/components/TopBar.svelte:103`, `launcher/page/src/components/GameInfo.svelte:119` |
| `.elapsed`, `.cue` | `font-variant-numeric: tabular-nums` | `launcher/page/src/App.svelte:1021`, `launcher/page/src/components/TopBar.svelte:132` |


## Spacing

Spacing values follow the same viewport-rem scale (`0.96rem = 96px` at
1920×1080). Border widths are listed in this group because they are strokes on
the same size scale; radius and focus-ring geometry have their own sections.


### Screen frame and safe margins

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--mx` | `0.96rem` | Horizontal screen margin; side inset of top bar, hints and foot; side padding in `--center-pad` and `--over-pad`. | `launcher/page/src/styles/tokens.css:107` |
| `--my` | `0.42rem` | Vertical screen margin and top inset of the top bar. | `launcher/page/src/styles/tokens.css:108` |
| `--screen-pad-bottom` | `0.16rem` | Bottom padding of the base `.screen` layout. | `launcher/page/src/styles/tokens.css:109` |
| `--safe-bottom` | `0.62rem` | Bottom padding of the games screen above the hint zone. | `launcher/page/src/styles/tokens.css:110` |

### Top bar, brand line and hints

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--top-gap` | `0.12rem` | Gap inside the top-left group (console tag or profile chip, plus reconnect notice). | `launcher/page/src/styles/tokens.css:112` |
| `--top-profile-gap` | `0.12rem` | Gap between mini avatar and profile name in the top bar. | `launcher/page/src/styles/tokens.css:53` |
| `--top-main-gap` | `0.2rem` | Gap between the top-left and top-right groups of the top bar. | `launcher/page/src/styles/tokens.css:54` |
| `--top-right-gap` | `0.28rem` | Gap between the cue and the clock. | `launcher/page/src/styles/tokens.css:113` |
| `--brand-bottom` | `0.2rem` | Bottom inset of the foot-left block (brand line and pad note). | `launcher/page/src/styles/tokens.css:114` |
| `--hints-bottom` | `0.2rem` | Bottom inset of the hints footer. | `launcher/page/src/styles/tokens.css:115` |
| `--hints-gap` | `0.34rem` | Gap between hint groups. | `launcher/page/src/styles/tokens.css:117` |
| `--hint-gap` | `0.1rem` | Gap between glyph and label inside a hint. | `launcher/page/src/styles/tokens.css:118` |
| `--glyph-pill-pad` | `0 0.12rem` | Horizontal padding of pill glyphs (SELECT/START). | `launcher/page/src/styles/tokens.css:51` |
| `--foot-gap` | `0.04rem` | Vertical gap between brand line and pad note. | `launcher/page/src/styles/tokens.css:46` |
| `--notice-gap` | `0.06rem` | Gap between cue chevrons and cue position. | `launcher/page/src/styles/tokens.css:125` |
| `--notice-pad` | `0.02rem 0.14rem` | Padding of the reconnecting notice pill. | `launcher/page/src/styles/tokens.css:55` |
| `--pad-note-pad` | `0.02rem 0.12rem` | Padding of the pad-disconnected note. | `launcher/page/src/styles/tokens.css:47` |

### Profiles screen

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--profile-gap` | `0.26rem` | Gap between profile items. | `launcher/page/src/styles/tokens.css:130` |
| `--pname-mt` | `0.1rem` | Top margin of the profile name below the avatar. | `launcher/page/src/styles/tokens.css:138` |
| `--pstate-mt` | `0.04rem` | Top margin of the profile state line. | `launcher/page/src/styles/tokens.css:139` |
| `--pstate-gap` | `0.06rem` | Gap between lock icon and state label. | `launcher/page/src/styles/tokens.css:140` |
| `--prow-pad-y` | `0.08rem` | Vertical padding of the profile row clip. | `launcher/page/src/styles/tokens.css:141` |
| `--pnotice-pad` | `0.1rem 0.22rem` | Padding of the profile notice. | `launcher/page/src/styles/tokens.css:143` |
| `--profiles-top-pad` | `0.92rem` | Top padding of the profiles screen. | `launcher/page/src/styles/tokens.css:146` |
| `--profiles-bottom-pad` | `0.58rem` | Bottom padding of the profiles screen. | `launcher/page/src/styles/tokens.css:147` |
| `--welcome-gap` | `0.22rem` | Gap between the welcome block and the profile row. | `launcher/page/src/styles/tokens.css:148` |
| `--greet-mb` | `0.04rem` | Bottom margin of the greeting line. | `launcher/page/src/styles/tokens.css:149` |

### Games screen

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--games-top-pad` | `0.96rem` | Top padding of the games screen. | `launcher/page/src/styles/tokens.css:152` |
| `--game-gap` | `0.26rem` | Gap between game items; also used in the spacer width calculation. | `launcher/page/src/styles/tokens.css:157` |
| `--game-pad` | `0.15rem` | Vertical padding of the game row. | `launcher/page/src/styles/tokens.css:158` |
| `--row-pad-x` | `0.16rem` | Horizontal row padding and negative side margin of the row clip. | `launcher/page/src/styles/tokens.css:159` |
| `--info-mt` | `0.1rem` | Top margin of the game information block below the row. | `launcher/page/src/styles/tokens.css:164` |
| `--desc-mt` | `0.03rem` | Top margin of the game description. | `launcher/page/src/styles/tokens.css:169` |
| `--meta-mt` | `0.04rem` | Top margin of the game meta line. | `launcher/page/src/styles/tokens.css:172` |
| `--meta-gap` | `0.12rem` | Gap between source pill and meta text. | `launcher/page/src/styles/tokens.css:174` |
| `--source-pad` | `0.01rem 0.12rem` | Padding of the source pill. | `launcher/page/src/styles/tokens.css:175` |
| `--source-border` | `0.03rem` | Border width of the source pill. | `launcher/page/src/styles/tokens.css:177` |

### Centered screens, buttons and panels

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--center-pad` | `0.88rem var(--mx) 0.82rem` | Padding of centered screens (top, sides via `--mx`, bottom). | `launcher/page/src/styles/tokens.css:186` |
| `--center-gap` | `0.14rem` | Vertical gap in centered screens and empty states. | `launcher/page/src/styles/tokens.css:187` |
| `--btn-pad` | `0.12rem 0.32rem` | Padding of pill buttons. | `launcher/page/src/styles/tokens.css:194` |
| `--btn-border` | `0.03rem` | Border width of buttons, notices, profile notice and pad note. | `launcher/page/src/styles/tokens.css:195` |
| `--btn-row-gap` | `0.18rem` | Gap between buttons in a button row. | `launcher/page/src/styles/tokens.css:196` |
| `--btn-row-mt` | `0.04rem` | Top margin of a button row. | `launcher/page/src/styles/tokens.css:197` |
| `--over-pad` | `0.8rem var(--mx)` | Padding of overlay screens that host a panel. | `launcher/page/src/styles/tokens.css:202` |
| `--panel-pad` | `0.28rem 0.32rem 0.32rem` | Padding of the menu panel. | `launcher/page/src/styles/tokens.css:207` |
| `--confirm-pad` | `0.34rem 0.38rem 0.36rem` | Padding of the confirmation dialog panel. | `launcher/page/src/styles/tokens.css:208` |
| `--panel-border` | `0.03rem` | Border width of panels and the confirmation dialog. | `launcher/page/src/styles/tokens.css:206` |
| `--panel-h2-mt` | `0.06rem` | Top margin of the panel heading. | `launcher/page/src/styles/tokens.css:209` |
| `--mstack-mt` | `0.2rem` | Top margin of the menu item stack. | `launcher/page/src/styles/tokens.css:210` |
| `--mstack-gap` | `0.12rem` | Gap between menu items. | `launcher/page/src/styles/tokens.css:211` |
| `--mitem-pad` | `0.13rem 0.22rem` | Padding of a menu item. | `launcher/page/src/styles/tokens.css:212` |
| `--mitem-gap` | `0.02rem` | Gap between menu item label and sub-label. | `launcher/page/src/styles/tokens.css:214` |
| `--crow-mt` | `0.2rem` | Top margin of the confirmation button row. | `launcher/page/src/styles/tokens.css:215` |
| `--crow-gap` | `0.18rem` | Gap between confirmation buttons. | `launcher/page/src/styles/tokens.css:216` |
| `--confirm-p-mt` | `0.1rem` | Top margin of the confirmation body text. | `launcher/page/src/styles/tokens.css:217` |
| `--elapsed-gap` | `0.06rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:218` |
| `--mark-border` | `0.03rem` | Border width of the error mark. | `launcher/page/src/styles/tokens.css:201` |

## Sizing and layout

Widths, heights, growth sizes and gradient geometry. Sizes in `rem` scale with
the root viewport unit; `--hero-h` is `58vh`, `--bar-fill` is `40%` and
`--derived-cover-right` is `10%`.


### Layout and widths

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--atmos-layer-1` | `13rem 7.6rem at 16% 6%` | Radial gradient size and position 1 of the atmospheric background. | `launcher/page/src/styles/tokens.css:35` |
| `--atmos-layer-2` | `12rem 8.2rem at 84% 94%` | Radial gradient size and position 2 of the atmospheric background. | `launcher/page/src/styles/tokens.css:36` |
| `--atmos-layer-3` | `10rem 6.8rem at 52% 54%` | Radial gradient size and position 3 of the atmospheric background. | `launcher/page/src/styles/tokens.css:37` |
| `--g-up-min` | `0.16rem` | Minimum height of the flexible spacer above the game row. | `launcher/page/src/styles/tokens.css:44` |
| `--foot-right-reserve` | `9.4rem` | Right reserve reserved for the hints next to the foot-left block. | `launcher/page/src/styles/tokens.css:45` |
| `--cue-chev-w` | `0.2rem` | Width of each cue chevron. | `launcher/page/src/styles/tokens.css:56` |
| `--title-max-h` | `1rem` | Maximum height of the game title block. | `launcher/page/src/styles/tokens.css:48` |
| `--logo-max-w` | `3.8rem` | Maximum width of a game logo image. | `launcher/page/src/styles/tokens.css:49` |
| `--src-max-w` | `6rem` | Maximum width of the source pill. | `launcher/page/src/styles/tokens.css:50` |

### Top bar and hints

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--top-h` | `0.52rem` | Height of the top bar. | `launcher/page/src/styles/tokens.css:111` |
| `--hints-h` | `0.42rem` | Height of the hints footer. | `launcher/page/src/styles/tokens.css:116` |
| `--glyph-size` | `0.38rem` | Square size of controller glyph badges. | `launcher/page/src/styles/tokens.css:119` |
| `--glyph-wide` | `0.58rem` | Width of shoulder glyph badges (LB/RB). | `launcher/page/src/styles/tokens.css:120` |
| `--mini-size` | `0.5rem` | Size of the mini avatar in the top bar. | `launcher/page/src/styles/tokens.css:124` |

### Profiles

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--profile-w` | `2rem` | Width of an unfocused profile item. | `launcher/page/src/styles/tokens.css:128` |
| `--profile-focused-w` | `2.76rem` | Width of the focused profile item. | `launcher/page/src/styles/tokens.css:129` |
| `--av-wrap-h` | `2.5rem` | Height of the avatar wrapper row. | `launcher/page/src/styles/tokens.css:131` |
| `--avatar-size` | `1.5rem` | Avatar diameter when unfocused. | `launcher/page/src/styles/tokens.css:132` |
| `--avatar-focused` | `2.08rem` | Avatar diameter when focused. | `launcher/page/src/styles/tokens.css:133` |
| `--lock-badge` | `0.46rem` | Diameter of the lock badge. | `launcher/page/src/styles/tokens.css:136` |
| `--lock-icon` | `0.24rem` | Size of the lock icon. | `launcher/page/src/styles/tokens.css:137` |
| `--lock-offset` | `-0.04rem` | Right and bottom offset of the lock badge relative to the avatar box. | `launcher/page/src/styles/tokens.css:52` |
| `--pnotice-h` | `0.86rem` | Minimum height of the profile notice area. | `launcher/page/src/styles/tokens.css:142` |
| `--pnotice-max-w` | `15rem` | Maximum width of the profile notice and empty profile block. | `launcher/page/src/styles/tokens.css:144` |

### Games

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--game-w` | `1.3rem` | Width of an unfocused game cover. | `launcher/page/src/styles/tokens.css:153` |
| `--game-focused-w` | `1.8rem` | Width of the focused game cover. | `launcher/page/src/styles/tokens.css:154` |
| `--game-h` | `1.95rem` | Height of an unfocused game cover. | `launcher/page/src/styles/tokens.css:155` |
| `--game-focused-h` | `2.7rem` | Height of the focused game cover. | `launcher/page/src/styles/tokens.css:156` |
| `--info-max-w` | `10.4rem` | Maximum width of the game information block. | `launcher/page/src/styles/tokens.css:165` |
| `--title-h` | `0.56rem` | Minimum height and logo maximum height of the game title block. | `launcher/page/src/styles/tokens.css:166` |
| `--desc-max-w` | `10rem` | Maximum width of the game description. | `launcher/page/src/styles/tokens.css:168` |
| `--desc-min-h` | `0.72rem` | Minimum height of the game description. | `launcher/page/src/styles/tokens.css:170` |
| `--meta-min-h` | `0.32rem` | Minimum height of the game meta line. | `launcher/page/src/styles/tokens.css:173` |
| `--hero-h` | `58vh` | Height of the hero backdrop layer. | `launcher/page/src/styles/tokens.css:178` |
| `--derived-cover-w` | `2.9rem` | Width of the large cover in the derived backdrop. | `launcher/page/src/styles/tokens.css:179` |
| `--derived-cover-h` | `4.35rem` | Height of the large cover in the derived backdrop. | `launcher/page/src/styles/tokens.css:180` |
| `--derived-cover-right` | `10%` | Right inset of the large cover in the derived backdrop. | `launcher/page/src/styles/tokens.css:181` |
| `--derived-cover-top` | `0.6rem` | Top inset of the large cover in the derived backdrop. | `launcher/page/src/styles/tokens.css:182` |

### Centered screens and panels

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--center-h1-max-w` | `15rem` | Maximum width of centered screen headings. | `launcher/page/src/styles/tokens.css:188` |
| `--center-p-max-w` | `11.2rem` | Maximum width of centered screen body copy. | `launcher/page/src/styles/tokens.css:189` |
| `--bar-w` | `5.2rem` | Width of the progress bar. | `launcher/page/src/styles/tokens.css:191` |
| `--bar-h` | `0.11rem` | Height of the progress bar. | `launcher/page/src/styles/tokens.css:192` |
| `--bar-fill` | `40%` | Static fill width of the progress bar when no percentage is reported. | `launcher/page/src/styles/tokens.css:193` |
| `--launch-cover-w` | `1.36rem` | Width of the launch cover on opening and waiting screens. | `launcher/page/src/styles/tokens.css:198` |
| `--launch-cover-h` | `2.04rem` | Height of the launch cover on opening and waiting screens. | `launcher/page/src/styles/tokens.css:199` |
| `--mark-size` | `0.72rem` | Diameter of the error mark. | `launcher/page/src/styles/tokens.css:200` |
| `--panel-w` | `7.8rem` | Width of the menu panel. | `launcher/page/src/styles/tokens.css:203` |
| `--confirm-w` | `8.2rem` | Width of the confirmation dialog panel. | `launcher/page/src/styles/tokens.css:204` |

## Radius

Corner radii are tokens for every rounded component except perfect circles,
which use the literal `border-radius: 50%` recorded below the table.


### Radius

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--glyph-radius` | `0.1rem` | Corner radius of shoulder glyph badges and pill glyphs. | `launcher/page/src/styles/tokens.css:121` |
| `--glyph-key-radius` | `0.09rem` | Corner radius of key glyph badges (arrows). | `launcher/page/src/styles/tokens.css:122` |
| `--pill-radius` | `9.99rem` | Full pill radius for buttons, notices, progress bar and source pill. | `launcher/page/src/styles/tokens.css:123` |
| `--pnotice-radius` | `0.16rem` | Corner radius of the profile notice and the pad note. | `launcher/page/src/styles/tokens.css:145` |
| `--cover-radius` | `0.12rem` | Corner radius of game covers and the launch cover. | `launcher/page/src/styles/tokens.css:160` |
| `--source-radius` | `0.12rem` | Declared; unused (the source pill uses `--pill-radius`). | `launcher/page/src/styles/tokens.css:176` |
| `--derived-cover-radius` | `0.16rem` | Corner radius of the large cover in the derived backdrop. | `launcher/page/src/styles/tokens.css:183` |
| `--panel-radius` | `0.24rem` | Corner radius of panels. | `launcher/page/src/styles/tokens.css:205` |
| `--mitem-radius` | `0.18rem` | Corner radius of menu items. | `launcher/page/src/styles/tokens.css:213` |

### Literal circle radii

| Element | Literal | Source |
| --- | --- | --- |
| `.avatar`, `.av-box`, `.lock-badge` | `border-radius: 50%` | `launcher/page/src/components/Avatar.svelte:36`, `launcher/page/src/components/ProfilePicker.svelte:199,216` |
| `.mark` (error mark) | `border-radius: 50%` | `launcher/page/src/App.svelte:1084` |
| `.glyph` (base controller glyph; `.lb`, `.rb`, `.key`, `.pill` override with `--glyph-radius` / `--glyph-key-radius`) | `border-radius: 50%` | `launcher/page/src/components/Hints.svelte:168` |


## Shadows

The system has no blurred elevation shadows. Its only shadow tokens are flat
spread rings used around the focused game cover; the focused profile avatar
also uses a two-layer flat `box-shadow` built from ring/focus tokens (listed
under Focus rings). Both patterns are reproduced exactly below.


### Shadows

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--cover-shadow-color` | `rgba(8, 12, 10, 0.9)` | Colour of the flat box-shadow under the focused game cover. | `launcher/page/src/styles/tokens.css:68` |
| `--cover-shadow-size` | `0.06rem` | Spread of the flat box-shadow under the focused game cover; no blur radius is used. | `launcher/page/src/styles/tokens.css:163` |

```css
/* GamesRow.svelte:142 — focused cover shadow and ring */
.gitem.focused .cover {
  box-shadow: 0 0 0 var(--cover-shadow-size) var(--cover-shadow-color);
  outline: var(--cover-ring) solid var(--focus);
  outline-offset: var(--cover-ring-gap);
}

/* ProfilePicker.svelte:204 — focused avatar ring (box-shadow, no blur) */
.pitem.focused .av-box {
  box-shadow: 0 0 0 var(--profile-ring) var(--bg), 0 0 0 var(--profile-ring-offset) var(--focus);
}
```


## Focus rings

Focus is always visible on the focused control (pad focus in the console view),
using an outline on buttons and menu items and outlines or flat ring shadows on
covers and profiles. The `--qr-focus-*` and `--avatar-ring*` tokens are declared
in the source but have no consumer yet. The button and menu item rules are:

```css
/* App.svelte:1062-1065 and 1164-1167 */
.btn.focused,
.mitem.focused {
  outline: var(--focus-ring) solid var(--focus);
  outline-offset: var(--focus-offset);
}
```


### Focus rings

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--focus-ring` | `0.06rem` | Outline width of focused buttons and menu items. | `launcher/page/src/styles/tokens.css:221` |
| `--focus-offset` | `0.04rem` | Outline offset of focused buttons and menu items. | `launcher/page/src/styles/tokens.css:222` |
| `--profile-ring` | `0.08rem` | Inner ring width (background-coloured gap) of the focused profile avatar shadow. | `launcher/page/src/styles/tokens.css:223` |
| `--profile-ring-offset` | `0.19rem` | Outer focus ring width of the focused profile avatar shadow. | `launcher/page/src/styles/tokens.css:224` |
| `--avatar-ring` | `0.19rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:135` |
| `--avatar-ring-gap` | `0.08rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:134` |
| `--avatar-ring-size` | `0.12rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:57` |
| `--qr-focus-ring` | `0.03rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:225` |
| `--qr-focus-radius` | `0.06rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:226` |
| `--qr-focus-pad` | `0.03rem 0.08rem` | Declared; unused (no usage found). | `launcher/page/src/styles/tokens.css:227` |
| `--cover-ring` | `0.07rem` | Outline width of the focused game cover. | `launcher/page/src/styles/tokens.css:162` |
| `--cover-ring-gap` | `0.06rem` | Outline offset of the focused game cover. | `launcher/page/src/styles/tokens.css:161` |

## Motion

### Durations, easing, stagger and reduced motion

| Token | Value | Usage | Source |
| --- | --- | --- | --- |
| `--motion-fast` | `140ms` | Declared; unused in the launcher page (no transition uses it). | `launcher/page/src/styles/tokens.css:267` |
| `--motion-med` | `280ms` | Duration of the hero layer and hero fade opacity transitions. | `launcher/page/src/styles/tokens.css:268` |
| `--ease-standard` | `cubic-bezier(0.2, 0.7, 0.2, 1)` | Easing curve of the hero layer and hero fade opacity transitions. | `launcher/page/src/styles/tokens.css:269` |

- **Durations:** `--motion-med` (`280ms`) is the only duration used by a transition; `--motion-fast` (`140ms`) is declared but unused.
- **Transitions found:** only `opacity var(--motion-med) var(--ease-standard)` on `.hero-layer` and `.hero-fade` in `launcher/page/src/components/Hero.svelte:74,109`. No other `transition`, `animation`, `@keyframes` or `transition-delay` exists in `launcher/page` or `launcher/shell`.
- **Easing:** `--ease-standard` = `cubic-bezier(0.2, 0.7, 0.2, 1)`.
- **Stagger:** none declared in the sources (no stagger token, delay or animation sequence). Row scrolling/centring in `GamesRow.svelte` and `ProfilePicker.svelte` is an immediate JS `transform` without a CSS transition; focus changes are immediate (no transition on buttons, covers, avatars or panels).
- **Reduced motion:** `tokens.css:447-454`:

```css
@media (prefers-reduced-motion: reduce) {
  *,
  *::before,
  *::after {
    transition: none !important;
    animation: none !important;
  }
}
```

`Hero.svelte:82` additionally sets `.hero-layer.no-anim { transition: none !important }`
and suppresses the first layer's animation on mount. Any artboard or
implementation must keep motion finite and honour `prefers-reduced-motion`.


## Component rules

These rules are the core components implemented by the sources; `system.html`
renders them.

### Buttons (`.btn`)

Source: `launcher/page/src/App.svelte:1041-1066`.

```css
.btn {
  border-radius: var(--pill-radius);
  padding: var(--btn-pad);
  font-size: var(--fs-btn);
  font-weight: 800;
  background: var(--surface-2);
  color: var(--text);
  border: var(--btn-border) solid var(--edge);
  max-width: 100%;
  overflow-wrap: anywhere;
}
.btn.primary { background: var(--accent); color: var(--accent-ink); border-color: var(--accent); }
.btn.danger { background: var(--danger-surface); color: var(--danger-text); border-color: var(--danger-edge); }
.btn.focused { outline: var(--focus-ring) solid var(--focus); outline-offset: var(--focus-offset); }
```

Rules: default buttons are `--surface-2` with an `--edge` border; the primary
choice uses `--accent` fill with `--accent-ink`; destructive confirmation uses
`--danger-*`; every focused button draws the `--focus` outline. Labels come from
`i18n/en.js` (for example "Cancel", "Yes, close game", "Try again", "Back to
games").

### Panels and cards (`.panel`, `.panel.confirm`)

Source: `launcher/page/src/App.svelte:1112-1190`.

```css
.panel {
  width: var(--panel-w);
  max-width: 100%;
  background: var(--surface);
  border: var(--panel-border) solid var(--edge);
  border-radius: var(--panel-radius);
  padding: var(--panel-pad);
  display: flex;
  flex-direction: column;
  align-items: stretch;
}
.panel h2 {
  font-size: var(--fs-panel-h2);
  line-height: 1.08;
  font-weight: 800;
  letter-spacing: var(--ls-tight-2);
  margin-top: var(--panel-h2-mt);
}
.panel.confirm {
  width: var(--confirm-w);
  align-items: center;
  text-align: center;
  padding: var(--confirm-pad);
}
.panel.confirm p {
  margin-top: var(--confirm-p-mt);
  font-size: var(--fs-confirm-body);
  line-height: var(--center-p-lh);
  color: var(--muted);
}
```

Menu items inside a panel (`.mitem`, optional `.primary` / `.focused`):

```css
.mitem {
  padding: var(--mitem-pad);
  border-radius: var(--mitem-radius);
  background: var(--surface-2);
  display: flex; flex-direction: column; align-items: flex-start; gap: var(--mitem-gap);
}
.mitem .mlabel { font-size: var(--fs-menu-label); font-weight: 800; line-height: 1.12; }
.mitem .msub { font-size: var(--fs-menu-sub); font-weight: 500; color: var(--muted); }
.mitem.primary { background: var(--accent); color: var(--accent-ink); }
.mitem.primary .msub { color: var(--accent-sub); }
.mitem.focused { outline: var(--focus-ring) solid var(--focus); outline-offset: var(--focus-offset); }
```

### Focus rings

Follow the Focus rings tokens and the rules above: `--focus` outline with
`--focus-ring` / `--focus-offset` on buttons and menu items;
`--profile-ring` + `--profile-ring-offset` flat rings on the focused avatar;
`--cover-ring` / `--cover-ring-gap` outline plus `--cover-shadow-*` flat spread
on the focused cover.

### Progress bar (`.bar`)

Source: `launcher/page/src/App.svelte:1002-1012, 1218-1230`.

```css
.bar { width: var(--bar-w); max-width: 100%; height: var(--bar-h); border-radius: var(--pill-radius); background: var(--surface-2); overflow: hidden; }
.bar > i { display: block; width: var(--bar-fill); height: 100%; border-radius: var(--pill-radius); background: var(--accent); }
```

Without `game.progress` the fill stays at the static `--bar-fill` (`40%`); with
progress the width is set inline from the reported percentage and a
`role="progressbar"` with `aria-valuenow` is rendered. No infinite animation.

### Notices and pills

- Reconnecting notice (`.connection-notice`, `TopBar.svelte:108-117`): `--fs-notice`, `font-weight: 600`, `color: var(--accent)`, `background: var(--surface-2)`, `border: var(--btn-border) solid var(--edge)`, `border-radius: var(--pill-radius)`, `padding: var(--notice-pad)`.
- Profile notice (`.pnotice span`, `ProfilePicker.svelte:273-284`): same surface/edge/border tokens, `--pnotice-pad`, `--pnotice-radius`, `--fs-notice`, `font-weight: 600`, `line-height: var(--lh-body)`.
- Pad notice (`.pad-note`, `App.svelte:1234-1246`): `--fs-detail`, `font-weight: 600`, `color: var(--muted)`, `--surface-2`, `--edge`, `--pnotice-radius`, `--pad-note-pad`, `line-height: 1.25`.
- Source pill (`.src`, `GameInfo.svelte:115-126`): `--fs-source`, `letter-spacing: var(--ls-source)`, uppercase, `color: var(--quiet)`, `border: var(--source-border) solid var(--edge-soft)`, `border-radius: var(--pill-radius)`, `padding: var(--source-pad)`, `font-weight: 700`.

### Controller glyphs and hints

Source: `launcher/page/src/components/Hints.svelte:144-199`.

```css
.hints { right: var(--mx); bottom: var(--hints-bottom); height: var(--hints-h); gap: var(--hints-gap); font-size: var(--fs-hint); font-weight: 600; }
.hint { gap: var(--hint-gap); }
.glyph { width: var(--glyph-size); height: var(--glyph-size); border-radius: 50%; font-size: var(--fs-glyph); font-weight: 800; color: var(--glyph-a-ink); background: var(--glyph-a-bg); }
.glyph.b { background: var(--glyph-b-bg); color: var(--glyph-b-ink); }
.glyph.lb, .glyph.rb { width: var(--glyph-wide); border-radius: var(--glyph-radius); background: var(--glyph-key-bg); color: var(--glyph-key-ink); }
.glyph.key { border-radius: var(--glyph-key-radius); background: var(--glyph-key-bg); color: var(--glyph-key-ink); }
.glyph.pill { border-radius: var(--glyph-radius); background: var(--glyph-key-bg); color: var(--glyph-key-ink); padding: var(--glyph-pill-pad); letter-spacing: var(--ls-glyph); }
```

Hint labels are English copy from `i18n/en.js` (Choose, Move, Play, Change
profile, Switch, Game menu, Back to games, Cancel, Try again).

### Profiles and avatars

Source: `ProfilePicker.svelte:121-284`, `Avatar.svelte:34-64`.

- Avatar is a 50% circle with `--avatar-bg` fallback, `--avatar-ink` initial and the `--av-N` colour chosen by hashing the profile id. In the picker it sits in an `.av-box` of `--avatar-size` (focused: `--avatar-focused`); the mini avatar in the top bar uses `--mini-size` and `--fs-mini`.
- Profile item width is `--profile-w` (focused `--profile-focused-w`), gap `--profile-gap`, wrapper height `--av-wrap-h`, row padding `--prow-pad-y`.
- Name: `--fs-profile`, `font-weight: 700`, `line-height: 1.1`, `color: var(--profile-name)`; focused `--profile-name-focused`; locked `--profile-name-locked`.
- Locked profiles: avatar content `opacity: 0.4`; lock badge circle with `--lock-badge-bg` and `--danger` icon at `--lock-badge` size, offset `--lock-offset`; state line `--fs-state`, `--danger`, `font-weight: 600`, `line-height: 1.2`, lock icon `--lock-icon`.
- Focused avatar draws the flat two-layer ring shadow (see Shadows).

### Games row, covers and information

Source: `GamesRow.svelte:99-145`, `GameInfo.svelte:52-136`, `tokens.css:349-445`.

- Row uses `gap: var(--game-gap)`, `padding: var(--game-pad) var(--row-pad-x)`, clipped with `margin: 0 calc(-1 * var(--row-pad-x))`. Covers are `--game-w` × `--game-h`; focused `--game-focused-w` × `--game-focused-h`; cover radius `--cover-radius`, background `--cover-bg`. The focused cover adds the shadow and `--focus` outline.
- Cover artwork: real image when supplied, otherwise `GenCover` (generated gradient `linear-gradient(155deg, var(--g1) 0%, var(--g2) 100%)` with a rotated `--ac` band at 0.34 opacity and `--ink` initial at `--fs-gen-cover`, `font-weight: 800`, `line-height: 0.8`, `letter-spacing: -0.04rem`).
- Hero backdrop: `Hero.svelte` layers at `--hero-h` height cross-fade via opacity with `--motion-med` / `--ease-standard`; `HeroMedia` picks a wide image, then the derived backdrop (cover on a `--g1` → `--g2` → `--ac` gradient with glow and large cover at `--derived-cover-*`), then `GenHero` (gradient 120deg `--g1` → `--g2`, `--ac` skewed band at 0.3 opacity, `--ink` letter at `--fs-gen-hero`, `letter-spacing: -0.18rem`, opacity 0.18). `--hero-fade-*` gradient sits over it, ending at `--bg`.
- Game info: title block `--title-h` / `--title-max-h`, title `--fs-title`, `font-weight: 800`, `letter-spacing: var(--ls-tight-3)`, `line-height: var(--title-lh)`; description `--fs-desc`, `color: var(--desc)`, `font-weight: 500`, `line-height: var(--desc-lh)`, `max-width: var(--desc-max-w)`, 2-line clamp; meta `--fs-meta`, `color: var(--muted)`, `font-weight: 600`, `gap: var(--meta-gap)`, with the source pill.

### Ambient background and layering

`App.svelte:948-964` layers `.atmos` (three radial gradients: `--atmos-layer-N` with `--atmos-glow-N`, over `--bg`) and `.veil` (`--hero-veil`). Stacking values found:

| Layer / element | `z-index` | Source |
| --- | --- | --- |
| `.atmos` | `0` | `launcher/page/src/App.svelte:952` |
| `.hero-layer` | `1` | `launcher/page/src/components/Hero.svelte:76` |
| `.hero-fade` | `2` | `launcher/page/src/components/Hero.svelte:110` |
| `.veil` | `3` | `launcher/page/src/App.svelte:964` |
| `.app` | `5` | `launcher/page/src/App.svelte:970` |
| `.screen` | `6` | `launcher/page/src/styles/tokens.css:324` |
| `.top`, `.hints`, `.brandline`, `.foot-left` | `10` | `launcher/page/src/components/TopBar.svelte:69`, `launcher/page/src/components/Hints.svelte:154`, `launcher/page/src/App.svelte:1223,1230` |

### Cursor

The console page hides the pointer (`App.svelte:937-946`, `tokens.css:457-461`):
`.page { cursor: none; }`, `.page :global(*) { cursor: none; }`, and the rule
`.page, .page * { cursor: auto !important; }` keeps WebKit from forcing a hidden
cursor over the page; the session compositor owns pointer visibility. This rule
is console-view specific.

### Reduced motion

Every transition and animation is removed under `prefers-reduced-motion:
reduce` (rule quoted in Motion); the page has no infinite animations. Motion
samples and any reproduction must keep that behaviour.


## Console view vs desktop administration window

Open Console is one desktop app with two views (`plan.md:103`): administration
(window, mouse, text: profiles, library, active sessions) and console
(fullscreen remote screen, TV distance, gamepad). Only the console launcher
page exists in the sources, so the split below classifies the tokens that do
exist; it does not invent desktop values.

### Console-view specific tokens and rules

These exist for the remote TV screen, reading distance and pad focus, and do
not transfer directly to the desktop administration window:

- **Viewport-driven root scale:** `html { font-size: min(calc(100vw / 19.2), calc(100vh / 10.8)); }` (`tokens.css:276-277`). Every `rem` value above is sized against that 1920×1080 / 100px-per-rem reference for a 3 m TV; in a resizable desktop window the same rule would make text grow and shrink with the window.
- **TV type scale:** all `--fs-*` tokens (`0.24rem`–`0.68rem` UI, `0.92rem` / `3.4rem` generated art, `--fs-avatar` 0.7rem) and their line-height/letter-spacing companions (`--ls-*`, `--lh-body`, `--title-lh`, `--desc-lh`, `--center-p-lh`) are calibrated to 28px body text at 1920×1080; smallest UI text is `0.24rem` = 24px at 1920×1080 (16px at 1280×720).
- **Pad focus and target growth:** `--focus`, `--focus-ring`, `--focus-offset`, `--profile-ring`, `--profile-ring-offset`, `--cover-ring`, `--cover-ring-gap`, `--cover-shadow-color`, `--cover-shadow-size`, and the focus growth pairs `--profile-w` → `--profile-focused-w`, `--avatar-size` → `--avatar-focused`, `--game-w` / `--game-h` → `--game-focused-w` / `--game-focused-h`. These are sized for a focused item expanding in a 10-foot UI, not for mouse hover or desktop keyboard focus.
- **Gamepad glyphs and hints:** `--glyph-*` colours and geometry (`--glyph-size`, `--glyph-wide`, `--glyph-radius`, `--glyph-key-radius`, `--glyph-pill-pad`, `--ls-glyph`, `--fs-glyph`), the hint footer layout (`--hints-bottom`, `--hints-h`, `--hints-gap`, `--hint-gap`, `--fs-hint`), `--notice-gap`, `--cue-chev-w`, `--cue-off`.
- **Remote screen and hero chrome:** `--hero-h`, `--hero-veil`, `--hero-fade-0`–`--hero-fade-3`, `--atmos-glow-1`–`--atmos-glow-3`, `--atmos-layer-1`–`--atmos-layer-3`, `--derived-cover-w` / `-h` / `-right` / `-top`, `--derived-cover-radius`, `--brand-ink`, `--lock-badge-bg`, `--avatar-bg`, `--avatar-ink`, `--profile-name-locked`, `--cover-bg`, and the generated art palettes `--pal0`–`--pal5`.
- **Console layout and safe margins:** `--mx`, `--my`, `--screen-pad-bottom`, `--safe-bottom`, `--top-h`, `--top-gap`, `--top-profile-gap`, `--top-main-gap`, `--top-right-gap`, `--brand-bottom`, `--foot-gap`, `--foot-right-reserve`, `--g-up-min`, `--mini-size`, `--panel-w`, `--confirm-w`, `--center-pad`, `--center-gap`, `--over-pad`, `--panel-pad`, `--confirm-pad`, `--launch-cover-w`, `--launch-cover-h`, `--bar-w`, `--bar-h`, `--bar-fill`, the error mark sizes (`--mark-size`, `--mark-border`, `--fs-mark`), the profile and game row geometry (`--profile-gap`, `--av-wrap-h`, `--prow-pad-y`, `--profiles-top-pad`, `--profiles-bottom-pad`, `--games-top-pad`, `--game-gap`, `--game-pad`, `--row-pad-x`, `--info-mt`, `--info-max-w`, `--title-h`, `--title-max-h`, `--logo-max-w`, `--src-max-w`, `--desc-max-w`, `--desc-min-h`, `--meta-min-h`), and the hidden cursor rule.
- **Pad-only interaction states:** locked profile colours `--danger`, `--profile-name-locked`, `--pstate-gap`, `--pstate-mt`, `--pname-mt`, and the `--fs-*` role fonts for those states.

### Tokens that suit the desktop administration window

No desktop administration window styles exist in the sources yet, so this is
the set that is legible and meaningful with a mouse and text:

- **Palette and semantics:** `--bg`, `--surface`, `--surface-2`, `--surface-3`, `--edge`, `--edge-soft`, `--text`, `--muted`, `--quiet`, `--desc`, `--accent`, `--accent-ink`, `--accent-sub`, `--focus`, `--danger`, `--danger-surface`, `--danger-text`, `--danger-edge`, and the semantic border/state pairings already used in buttons, notices and panels. Measured text contrast is well above WCAG AA (see Accessibility below).
- **Typography family:** `--font` (system UI stack; no font files ship).
- **Shape and motion:** corner radii (`--panel-radius`, `--mitem-radius`, `--pnotice-radius`, `--pill-radius`), border widths (`--btn-border`, `--panel-border`, `--source-border`, `--mark-border`), the flat shadow tokens (`--cover-shadow-color`, `--cover-shadow-size`) and the motion tokens (`--motion-med`, `--ease-standard`, with the same `prefers-reduced-motion` rule).
- **Components that adapt:** the button rules (default / primary / danger / focused outline), panel and menu-item rules, progress bar, notices, source pill and the English/Spanish copy structure. The focus colour and offset work as a keyboard `:focus-visible` ring in a desktop window.
- **Not transferable as-is:** the viewport-rem scale, TV type sizes, pad focus growth, controller glyphs/hints, safe-area margins, hero/ambient overlays, generated art palettes and avatar hash colours (unless the admin view deliberately shows game artwork). Text tokens for the admin window do not exist yet: applied literally at a normal 16px root, `--fs-body: 0.28rem` would render as 4.5px, so a desktop window needs its own fixed desktop scale rather than these values. Hover/focus/selected states for mouse, dense lists, tables and forms are not in the sources.

## Accessibility and contrast

Contrast ratios computed from the token values (WCAG 2.x relative luminance)
for the foreground/background pairs the components use:

| Pair | Ratio | AA |
| --- | --- | --- |
| `--text` on `--bg` | 16.71:1 | pass (AAA) |
| `--text` on `--surface` | 15.45:1 | pass (AAA) |
| `--text` on `--surface-2` | 13.69:1 | pass (AAA) |
| `--muted` on `--bg` | 10.62:1 | pass (AAA) |
| `--muted` on `--surface` | 9.82:1 | pass (AAA) |
| `--muted` on `--surface-2` | 8.70:1 | pass (AAA) |
| `--quiet` on `--bg` | 8.19:1 | pass (AAA) |
| `--quiet` on `--surface-2` | 6.71:1 | pass (AA/AAA) |
| `--accent` on `--bg` | 10.54:1 | pass (AAA) |
| `--accent-ink` on `--accent` | 9.84:1 | pass (AAA) |
| `--accent-sub` composited on `--accent` | 5.96:1 | pass (AA) |
| `--focus` on `--bg` | 15.71:1 | pass |
| `--danger` on `--bg` | 10.86:1 | pass (AAA) |
| `--danger-text` on `--danger-surface` | 10.39:1 | pass (AAA) |
| `--desc` on `--bg` | 13.66:1 | pass (AAA) |
| `--profile-name` on `--bg` | 12.86:1 | pass (AAA) |
| `--profile-name-focused` on `--bg` | 17.65:1 | pass (AAA) |
| `--profile-name-locked` on `--bg` | 8.19:1 | pass (AAA) |
| `--glyph-a-ink` on `--glyph-a-bg` | 8.87:1 | pass (AAA) |
| `--glyph-b-ink` on `--glyph-b-bg` | 6.95:1 | pass (AA/AAA) |
| `--glyph-key-ink` on `--glyph-key-bg` | 13.00:1 | pass (AAA) |
| `--avatar-ink` on `--av-0` … `--av-7` | 8.21:1 – 11.55:1 | pass (AA/AAA) |
| `--brand-ink` composited on `--bg` | 4.87:1 | pass (AA) for large/decorative text |
| `--cue-off` composited on `--bg` | 2.20:1 | below AA; disabled/decorative cue chevron only, not text |
| `--edge` on `--bg` | 1.76:1 | below 3:1 non-text boundary contrast; borders are subtle, controls remain identifiable by text and focus outline |

The `--edge` border and `--cue-off` findings are recorded as product risks, not
changed in this sync (project sources are read-only here).
