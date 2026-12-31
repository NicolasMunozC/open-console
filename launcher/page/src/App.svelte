<script>
  import './styles/tokens.css';
  import { onMount } from 'svelte';
  import * as defaultBridge from './bridge.js';
  import { getStrings, format, formatError, resolveLocale } from './i18n/index.js';
  import {
    neighborIndex,
    jumpIndex,
    reconcileIndex,
    wrapIndex,
  } from './lib/focus.js';
  import Hero from './components/Hero.svelte';
  import TopBar from './components/TopBar.svelte';
  import Hints from './components/Hints.svelte';
  import ProfilePicker from './components/ProfilePicker.svelte';
  import GamesRow from './components/GamesRow.svelte';
  import GameInfo from './components/GameInfo.svelte';
  import GameCover from './components/GameCover.svelte';

  let { bridge = defaultBridge } = $props();

  const FALLBACK_STATE = {
    version: 1,
    console: { name: '' },
    locale: 'es',
    connection: 'ok',
    screen: 'loading',
    profiles: [],
    games: [],
    pad: { connected: true },
  };

  const OPENING_GUARD_MS = 2500;
  const GAME_STAGES = new Set([
    'starting_client',
    'updating_client',
    'signing_in',
    'syncing',
    'installing',
    'preparing_graphics',
    'preparing_prefix',
    'launching',
    'closing_game',
    'closing_client',
  ]);
  const HERO_SCREENS = ['games', 'opening_game', 'playing', 'menu', 'closing_game'];
  const VEIL_SCREENS = ['opening_game', 'playing', 'menu', 'closing_game'];

  let state = $state(FALLBACK_STATE);
  let loaded = $state(false);
  let clockNow = $state(new Date());

  let profileFocusKey = $state(null);
  let profileIndex = $state(0);
  let gameFocusKey = $state(null);
  let gameIndex = $state(0);

  let noticeProfileId = $state(null);
  let dialog = $state(null);
  let dialogGameKey = $state(null);
  let dialogFocus = $state(0);
  let menuFocus = $state(0);
  let openingFocus = $state(1);
  let openingSince = $state(0);
  let waitingFocus = $state(0);
  let errorFocus = $state(0);
  let cueLeft = $state(false);
  let cueRight = $state(false);
  let elapsed = $state(0);

  const strings = $derived(getStrings(state.locale));
  const profiles = $derived(state.profiles ?? []);
  const notice = $derived.by(() => {
    if (!noticeProfileId) return '';
    const p = profiles.find((x) => x.id === noticeProfileId);
    if (!p) return '';
    if (p.status === 'in_use') {
      return p.where
        ? format(strings.profiles.noticeInUse, { name: p.name, where: p.where })
        : format(strings.profiles.noticeInUseNoWhere, { name: p.name });
    }
    if (p.status === 'unavailable') {
      return format(strings.profiles.noticeUnavailable, { name: p.name });
    }
    return '';
  });
  const games = $derived(state.games ?? []);
  const focusedProfile = $derived(profiles[profileIndex] ?? null);
  const focusedGame = $derived(games[gameIndex] ?? null);
  const gameByKey = $derived(
    state.game ? games.find((g) => g.key === state.game.key) ?? null : null,
  );

  const heroGame = $derived.by(() => {
    if (state.screen === 'games') return focusedGame;
    if (state.game) {
      if (gameByKey) return gameByKey;
      return { key: state.game.key, name: state.game.name, source: '', images: {} };
    }
    return null;
  });
  const showHero = $derived(HERO_SCREENS.includes(state.screen));
  const showVeil = $derived(VEIL_SCREENS.includes(state.screen) || !!dialog);
  const showBrandline = $derived(
    !['games', 'playing', 'menu'].includes(state.screen) && !dialog,
  );

  const clockText = $derived.by(() => {
    const hh = String(clockNow.getHours()).padStart(2, '0');
    const mm = String(clockNow.getMinutes()).padStart(2, '0');
    return `${hh}:${mm}`;
  });

  const greeting = $derived.by(() => {
    const h = clockNow.getHours();
    if (h < 6) return strings.greeting.night;
    if (h < 12) return strings.greeting.morning;
    if (h < 21) return strings.greeting.afternoon;
    return strings.greeting.evening;
  });

  const cuePosition = $derived(
    games.length > 0
      ? format(strings.games.position, { position: gameIndex + 1, total: games.length })
      : '',
  );

  const openingProfileTitle = $derived(
    state.profile?.name
      ? format(strings.openingProfile.title, { name: state.profile.name })
      : strings.openingProfile.titleGeneric,
  );

  const openingAttention = $derived(state.game?.attention === true);
  const openingGameTitle = $derived(
    state.game?.name
      ? format(strings.openingGame.title, { name: state.game.name })
      : strings.openingGame.titleGeneric,
  );
  const openingGameCover = $derived(
    state.game
      ? gameByKey ?? { key: state.game.key, name: state.game.name, source: '', images: {} }
      : null,
  );

  const gameWaiting = $derived(state.screen === 'playing' && state.game?.waiting === true);
  const waitingHasSource = $derived(state.game?.source_window === true);
  const waitingItems = $derived([
    ...(waitingHasSource ? [{ id: 'source', label: strings.waiting.viewSource }] : []),
    { id: 'menu', label: strings.waiting.menu },
  ]);
  const waitingFocusIndex = $derived(
    Math.min(Math.max(waitingFocus, 0), Math.max(0, waitingItems.length - 1)),
  );
  const waitingMenuIndex = $derived(waitingHasSource ? 1 : 0);
  const waitingTitle = $derived(
    state.game?.name
      ? format(strings.waiting.title, { name: state.game.name })
      : strings.waiting.titleGeneric,
  );
  const playingTitle = $derived(
    state.game?.name
      ? format(strings.playing.title, { name: state.game.name })
      : strings.playing.titleGeneric,
  );
  const menuTitle = $derived(
    state.game?.name ? format(strings.menu.title, { name: state.game.name }) : strings.menu.titleGeneric,
  );
  const closingGameTitle = $derived(
    state.game?.name
      ? format(strings.closingGame.title, { name: state.game.name })
      : strings.closingGame.titleGeneric,
  );
  const stageName = $derived.by(() => {
    const value = state.game?.stage;
    return typeof value === 'string' && GAME_STAGES.has(value) ? value : null;
  });
  const stageClient = $derived.by(() => {
    const value = state.game?.client;
    return typeof value === 'string' && value.trim().length > 0 ? value.trim() : null;
  });
  const stageInfo = $derived.by(() => {
    if (!stageName) return null;
    const s = strings.stages;
    switch (stageName) {
      case 'starting_client':
        return {
          text: stageClient ? format(s.startingClient, { client: stageClient }) : s.startingClientNeutral,
        };
      case 'updating_client':
        return {
          text: stageClient ? format(s.updatingClient, { client: stageClient }) : s.updatingClientNeutral,
        };
      case 'signing_in':
        return { text: s.signingIn };
      case 'syncing':
        return { text: s.syncing };
      case 'installing':
        return { text: s.installing };
      case 'preparing_graphics':
        return { text: s.preparingGraphics, hint: s.preparingGraphicsHint };
      case 'preparing_prefix':
        return { text: s.preparingPrefix };
      case 'launching':
        return { text: s.launching };
      case 'closing_game':
        return { text: s.closingGame };
      case 'closing_client':
        return {
          text: stageClient ? format(s.closingClient, { client: stageClient }) : s.closingClientNeutral,
          hint: s.closingClientHint,
        };
      default:
        return null;
    }
  });
  const stageProgress = $derived.by(() => {
    if (!stageName) return null;
    const value = state.game?.progress;
    return Number.isInteger(value) && value >= 0 && value <= 100 ? value : null;
  });

  const menuItems = $derived([
    {
      id: 'continue',
      label: strings.menu.continueTitle,
      sub: strings.menu.continueSub,
    },
    { id: 'close', label: strings.menu.closeTitle, sub: strings.menu.closeSub },
    { id: 'switch', label: strings.menu.switchTitle, sub: strings.menu.switchSub },
  ]);

  const errorMsg = $derived(formatError(strings, state.error?.code));
  const errorButtons = $derived.by(() => {
    const list = [];
    if (state.error?.retry) list.push({ action: 'retry', label: strings.error.retry });
    let dismissLabel = strings.error.dismissGeneric;
    if (state.profile) dismissLabel = strings.error.dismissGame;
    else if (profiles.length > 0) dismissLabel = strings.error.dismissProfile;
    list.push({ action: 'dismiss', label: dismissLabel });
    return list;
  });
  const errorFocusIndex = $derived(
    Math.min(Math.max(errorFocus, 0), Math.max(0, errorButtons.length - 1)),
  );

  const dialogTitle = $derived(
    dialog === 'confirmSwitch' ? strings.confirmSwitch.title : strings.confirmClose.title,
  );
  const dialogBody = $derived.by(() => {
    const name = state.game?.name;
    if (dialog === 'confirmSwitch') {
      return name
        ? format(strings.confirmSwitch.body, { name })
        : strings.confirmSwitch.bodyGeneric;
    }
    return name
      ? format(strings.confirmClose.body, { name })
      : strings.confirmClose.bodyGeneric;
  });

  function normalizeState(next) {
    const n = next && typeof next === 'object' ? next : {};
    return {
      version: typeof n.version === 'number' ? n.version : 1,
      console:
        n.console && typeof n.console === 'object'
          ? { name: typeof n.console.name === 'string' ? n.console.name : '' }
          : { name: '' },
      locale: typeof n.locale === 'string' ? n.locale : 'en',
      connection: n.connection === 'reconnecting' ? 'reconnecting' : 'ok',
      screen: typeof n.screen === 'string' ? n.screen : 'loading',
      profiles: Array.isArray(n.profiles) ? n.profiles : [],
      profile: n.profile && typeof n.profile === 'object' ? n.profile : undefined,
      games: Array.isArray(n.games) ? n.games : [],
      game: n.game && typeof n.game === 'object' ? n.game : undefined,
      error: n.error && typeof n.error === 'object' ? n.error : undefined,
      pad:
        n.pad && typeof n.pad === 'object'
          ? { connected: n.pad.connected !== false }
          : { connected: true },
    };
  }

  function syncProfileFocus(list) {
    profileIndex = reconcileIndex(list, (p) => p.id, profileFocusKey, profileIndex);
    const p = list[profileIndex];
    profileFocusKey = p ? p.id : null;
  }

  function syncGameFocus(list) {
    gameIndex = reconcileIndex(list, (g) => g.key, gameFocusKey, gameIndex);
    const g = list[gameIndex];
    gameFocusKey = g ? g.key : null;
  }

  function setProfileIndex(index) {
    profileIndex = index;
    profileFocusKey = profiles[index]?.id ?? null;
  }

  function setGameIndex(index) {
    gameIndex = index;
    gameFocusKey = games[index]?.key ?? null;
  }

  function applyState(next) {
    if (!next || typeof next !== 'object') return;
    const n = normalizeState(next);
    const prevScreen = state.screen;
    syncProfileFocus(n.profiles);
    syncGameFocus(n.games);

    if (n.screen !== prevScreen) {
      noticeProfileId = null;
      if (n.screen === 'menu') menuFocus = 0;
      if (n.screen === 'error') errorFocus = 0;
      if (n.screen === 'playing') waitingFocus = 0;
    }
    if (
      n.screen === 'opening_game' &&
      (prevScreen !== 'opening_game' || state.game?.key !== n.game?.key)
    ) {
      openingFocus = 1;
      openingSince = Date.now();
    }
    if (n.game?.key !== state.game?.key || n.game?.waiting !== state.game?.waiting) {
      waitingFocus = 0;
    }
    if (dialog) {
      if (n.screen !== 'menu' || !n.game || n.game.key !== dialogGameKey) {
        dialog = null;
        dialogFocus = 0;
        dialogGameKey = null;
      }
    }
    state = n;
    loaded = true;
  }

  function send(action, arg) {
    try {
      if (arg === undefined) bridge.send(action);
      else bridge.send(action, arg);
    } catch {
      // the bridge never throws in normal operation; keep the UI alive either way
    }
  }

  function activateProfile(index) {
    const p = profiles[index];
    if (!p) return;
    setProfileIndex(index);
    if (p.status !== 'free') {
      noticeProfileId = p.id;
      return;
    }
    noticeProfileId = null;
    send('pick_profile', p.id);
  }

  function activateGame(index) {
    const g = games[index];
    if (!g) return;
    setGameIndex(index);
    send('launch', g.key);
  }

  function openDialog(kind) {
    if (state.screen !== 'menu' || !state.game) return;
    dialog = kind;
    dialogGameKey = state.game.key;
    dialogFocus = 0;
  }

  function closeDialog() {
    dialog = null;
    dialogFocus = 0;
    dialogGameKey = null;
  }

  function activateMenuItem(index) {
    menuFocus = index;
    if (index === 0) send('resume_game');
    else if (index === 1) openDialog('confirmClose');
    else openDialog('confirmSwitch');
  }

  function activateDialogButton(index) {
    dialogFocus = index;
    if (index === 0) {
      closeDialog();
      return;
    }
    const kind = dialog;
    closeDialog();
    if (kind === 'confirmClose') send('close_game');
    else if (kind === 'confirmSwitch') send('leave_profile');
  }

  function openingChoiceReady() {
    return openingSince > 0 && Date.now() - openingSince >= OPENING_GUARD_MS;
  }

  function activateOpeningCancel() {
    if (!openingChoiceReady()) return;
    send('cancel_opening');
  }

  function activateOpeningSource() {
    if (!openingChoiceReady()) return;
    send('show_source');
  }

  function activateWaitingItem(index) {
    const item = waitingItems[index];
    if (!item) return;
    waitingFocus = index;
    if (item.id === 'source') send('show_source');
    else send('open_menu');
  }

  function activateError(index) {
    const btn = errorButtons[index];
    if (!btn) return;
    errorFocus = index;
    if (btn.action === 'retry') send('retry');
    else send('dismiss_error');
  }

  function onCueChange(cues) {
    const left = !!cues?.left;
    const right = !!cues?.right;
    if (left !== cueLeft) cueLeft = left;
    if (right !== cueRight) cueRight = right;
  }

  function handleDialogInput(name) {
    if (name === 'left' || name === 'right') {
      dialogFocus = wrapIndex(dialogFocus, name === 'left' ? -1 : 1, 2);
      return;
    }
    if (name === 'accept') {
      activateDialogButton(dialogFocus);
      return;
    }
    if (name === 'back') {
      closeDialog();
    }
  }

  function handleInput(name) {
    if (typeof name !== 'string' || name.length === 0) return;
    if (dialog) {
      handleDialogInput(name);
      return;
    }
    // `menu` is handled by the logic side (it raises the launcher and sends screen menu).
    if (name === 'menu') return;

    const screen = state.screen;
    if (screen === 'profiles') {
      if (profiles.length === 0) return;
      if (name === 'left' || name === 'right') {
        noticeProfileId = null;
        setProfileIndex(neighborIndex(profileIndex, name === 'left' ? -1 : 1, profiles.length, true));
      } else if (name === 'prev' || name === 'next') {
        noticeProfileId = null;
        setProfileIndex(
          wrapIndex(profileIndex, (name === 'prev' ? -1 : 1) * 3, profiles.length),
        );
      } else if (name === 'accept') {
        activateProfile(profileIndex);
      }
      return;
    }

    if (screen === 'games') {
      if (name === 'left' || name === 'right') {
        if (games.length === 0) return;
        const nextIndex = neighborIndex(gameIndex, name === 'left' ? -1 : 1, games.length);
        if (nextIndex !== gameIndex) setGameIndex(nextIndex);
      } else if (name === 'prev' || name === 'next') {
        if (games.length === 0) return;
        const nextIndex = jumpIndex(gameIndex, name === 'prev' ? -1 : 1, 4, games.length);
        if (nextIndex !== gameIndex) setGameIndex(nextIndex);
      } else if (name === 'accept') {
        activateGame(gameIndex);
      } else if (name === 'back') {
        send('leave_profile');
      }
      return;
    }

    if (screen === 'opening_profile') {
      // The logic cannot cancel a pick once it is in flight; the page does not
      // offer it and ignores input until the profile opens or fails.
      return;
    }

    if (screen === 'opening_game') {
      if (name === 'left' || name === 'right' || name === 'up' || name === 'down') {
        openingFocus = wrapIndex(openingFocus, name === 'left' || name === 'up' ? -1 : 1, 2);
      } else if (name === 'accept') {
        if (openingFocus === 1) activateOpeningSource();
        else activateOpeningCancel();
      } else if (name === 'back') {
        activateOpeningCancel();
      }
      return;
    }

    if (screen === 'playing' && gameWaiting) {
      const count = waitingItems.length;
      if (name === 'left' || name === 'right' || name === 'up' || name === 'down') {
        if (count > 1) {
          waitingFocus = wrapIndex(
            waitingFocusIndex,
            name === 'left' || name === 'up' ? -1 : 1,
            count,
          );
        }
      } else if (name === 'accept') {
        activateWaitingItem(waitingFocusIndex);
      }
      // A and B never close or cancel a running game from the waiting view.
      return;
    }

    if (screen === 'menu') {
      if (name === 'up' || name === 'down') {
        menuFocus = wrapIndex(menuFocus, name === 'up' ? -1 : 1, menuItems.length);
      } else if (name === 'accept') {
        activateMenuItem(menuFocus);
      } else if (name === 'back') {
        send('resume_game');
      }
      return;
    }

    if (screen === 'error') {
      const count = errorButtons.length;
      if (name === 'left' || name === 'right') {
        if (count > 1) {
          errorFocus = wrapIndex(errorFocusIndex, name === 'left' ? -1 : 1, count);
        }
      } else if (name === 'accept') {
        activateError(errorFocusIndex);
      } else if (name === 'back') {
        send('dismiss_error');
      }
    }
  }

  $effect(() => {
    // Keep DOM focus on the single element marked as focused for the current screen.
    void state.screen;
    void state.profile?.id;
    void state.game?.key;
    void state.error?.retry;
    void profiles;
    void games;
    void profileIndex;
    void gameIndex;
    void dialog;
    void dialogFocus;
    void menuFocus;
    void openingFocus;
    void waitingFocus;
    void state.game?.attention;
    void state.game?.waiting;
    void state.game?.source_window;
    void errorFocusIndex;
    if (typeof document === 'undefined') return;
    const el = document.querySelector('.focused');
    if (el && document.activeElement !== el) {
      try {
        el.focus({ preventScroll: true });
      } catch {
        try {
          el.focus();
        } catch {
          // ignore
        }
      }
    }
  });

  $effect(() => {
    if (typeof document !== 'undefined') {
      document.documentElement.lang = resolveLocale(state.locale);
    }
  });

  $effect(() => {
    const screen = state.screen;
    if (screen !== 'opening_profile') {
      elapsed = 0;
      return;
    }
    elapsed = 0;
    const started = Date.now();
    const id = setInterval(() => {
      elapsed = Math.floor((Date.now() - started) / 1000);
    }, 500);
    return () => clearInterval(id);
  });

  onMount(() => {
    let offState = null;
    let offInput = null;
    try {
      offState = bridge.onState(applyState);
      offInput = bridge.onInput(handleInput);
    } catch {
      // bridge problems never break the page; it stays on its last screen
    }
    const clockId = setInterval(() => {
      clockNow = new Date();
    }, 15000);
    return () => {
      try {
        if (typeof offState === 'function') offState();
        if (typeof offInput === 'function') offInput();
      } catch {
        // ignore
      }
      clearInterval(clockId);
    };
  });

  function onProfileActivate(index) {
    activateProfile(index);
  }
  function onGameActivate(index) {
    activateGame(index);
  }
</script>

<main
  class="page"
  data-screen={state.screen}
  data-dialog={dialog ?? ''}
  data-loaded={loaded ? '1' : '0'}
>
  <div class="atmos" aria-hidden="true"></div>
  <Hero game={heroGame} visible={showHero} />
  {#if showVeil}<div class="veil" aria-hidden="true"></div>{/if}

  <div class="app">
    <TopBar
      {state}
      {strings}
      clock={clockText}
      cueVisible={state.screen === 'games' && games.length > 0}
      {cuePosition}
      {cueLeft}
      {cueRight}
    />

    {#if state.screen === 'loading'}
      <section class="screen center" aria-label={strings.aria.loading} data-screen="loading">
        <div class="kicker">{strings.loading.kicker}</div>
        <h1>{strings.loading.title}</h1>
        <p>{strings.loading.body}</p>
        <div class="bar" aria-hidden="true"><i></i></div>
      </section>
    {:else if state.screen === 'profiles'}
      <ProfilePicker
        appState={state}
        {strings}
        {greeting}
        {profileIndex}
        {notice}
        onActivate={onProfileActivate}
      />
    {:else if state.screen === 'games'}
      {#if games.length === 0}
        <section class="screen scr-games" aria-label={strings.aria.games} data-screen="games">
          <div class="games-empty" data-empty-games>
            <h1>{strings.games.emptyTitle}</h1>
            <p>{strings.games.emptyBody}</p>
          </div>
        </section>
      {:else}
        <section class="screen scr-games" aria-label={strings.aria.games} data-screen="games">
          <div class="g-up"></div>
          <GamesRow
            {games}
            focusIndex={gameIndex}
            onActivate={onGameActivate}
            onCueChange={onCueChange}
          />
          <GameInfo game={focusedGame} {strings} />
        </section>
      {/if}
    {:else if state.screen === 'opening_profile'}
      <section
        class="screen center"
        aria-label={strings.aria.openingProfile}
        data-screen="opening_profile"
      >
        <div class="kicker">{strings.openingProfile.kicker}</div>
        <h1>{openingProfileTitle}</h1>
        <p>{strings.openingProfile.body}</p>
        <div class="bar" aria-hidden="true"><i></i></div>
        <div class="elapsed">
          {format(strings.openingProfile.elapsed, { seconds: elapsed })}
        </div>
      </section>
    {:else if state.screen === 'opening_game'}
      <section
        class="screen center"
        aria-label={strings.aria.openingGame}
        data-screen="opening_game"
      >
        <div class="kicker">{strings.openingGame.kicker}</div>
        {#if openingGameCover}
          <div class="launch-cover">
            <GameCover game={openingGameCover} />
          </div>
        {/if}
        <h1>{openingGameTitle}</h1>
        <p>{strings.openingGame.body}</p>
        {#if openingAttention}
          <p class="attention" data-opening-attention>{strings.openingGame.attention}</p>
        {/if}
        <div class="stage" role="status" aria-live="polite" data-opening-stage>
          {stageInfo ? stageInfo.text : strings.stages.noStage}
        </div>
        {#if stageInfo?.hint}
          <p class="stage-hint" data-stage-hint>{stageInfo.hint}</p>
        {/if}
        {#if stageProgress !== null}
          <div
            class="bar"
            role="progressbar"
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow={stageProgress}
          >
            <i style={`width: ${stageProgress}%`}></i>
          </div>
          <div class="elapsed" data-opening-progress>
            {format(strings.stages.progress, { value: stageProgress })}
          </div>
        {:else}
          <div class="bar" aria-hidden="true"><i></i></div>
        {/if}
        <div class="btn-row">
          <button
            type="button"
            class={`btn${openingFocus === 0 ? ' focused' : ''}`}
            data-opening-cancel
            onclick={() => activateOpeningCancel()}
          >{strings.openingGame.back}</button>
          <button
            type="button"
            class={`btn${openingFocus === 1 ? ' focused' : ''}`}
            data-opening-source
            onclick={() => activateOpeningSource()}
          >{strings.openingGame.viewSource}</button>
        </div>
      </section>
    {:else if state.screen === 'playing' && gameWaiting}
      <section
        class="screen center"
        aria-label={strings.aria.waiting}
        data-screen="playing"
        data-waiting
      >
        <div class="kicker">{strings.waiting.kicker}</div>
        {#if openingGameCover}
          <div class="launch-cover">
            <GameCover game={openingGameCover} />
          </div>
        {/if}
        <h1>{waitingTitle}</h1>
        <p>{strings.waiting.body}</p>
        <div class="btn-row">
          {#if waitingHasSource}
            <button
              type="button"
              class={`btn${waitingFocusIndex === 0 ? ' focused' : ''}`}
              data-waiting-source
              onclick={() => activateWaitingItem(0)}
            >{strings.waiting.viewSource}</button>
          {/if}
          <button
            type="button"
            class={`btn${waitingFocusIndex === waitingMenuIndex ? ' focused' : ''}`}
            data-waiting-menu
            onclick={() => activateWaitingItem(waitingMenuIndex)}
          >{strings.waiting.menu}</button>
        </div>
      </section>
    {:else if state.screen === 'playing'}
      <section class="screen center" aria-label={strings.aria.playing} data-screen="playing">
        <div class="kicker">{strings.playing.kicker}</div>
        <h1>{playingTitle}</h1>
        <p>{strings.playing.body}</p>
        <div class="combo-note">{strings.playing.comboNote}</div>
      </section>
    {:else if state.screen === 'menu' && !dialog}
      <section class="screen over" aria-label={strings.aria.menu} data-screen="menu">
        <div class="panel">
          <div class="kicker">{strings.menu.kicker}</div>
          <h2>{menuTitle}</h2>
          <div class="mstack">
            {#each menuItems as item, i (item.id)}
              <button
                type="button"
                class={`mitem${i === menuFocus ? ' primary' : ''}${i === menuFocus ? ' focused' : ''}`}
                data-menu-item={item.id}
                onclick={() => activateMenuItem(i)}
              >
                <span class="mlabel">{item.label}</span>
                <span class="msub">{item.sub}</span>
              </button>
            {/each}
          </div>
        </div>
      </section>
    {:else if state.screen === 'closing_game'}
      <section class="screen center" aria-label={strings.aria.closingGame} data-screen="closing_game">
        <div class="kicker">{strings.closingGame.kicker}</div>
        <h1>{closingGameTitle}</h1>
        {#if stageInfo}
          <div class="stage" role="status" aria-live="polite" data-closing-stage>{stageInfo.text}</div>
          {#if stageInfo.hint}
            <p class="stage-hint" data-stage-hint>{stageInfo.hint}</p>
          {/if}
        {/if}
        <p>{strings.closingGame.body}</p>
        {#if stageProgress !== null}
          <div
            class="bar"
            role="progressbar"
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow={stageProgress}
          >
            <i style={`width: ${stageProgress}%`}></i>
          </div>
          <div class="elapsed" data-closing-progress>
            {format(strings.stages.progress, { value: stageProgress })}
          </div>
        {:else}
          <div class="bar" aria-hidden="true"><i></i></div>
        {/if}
      </section>
    {:else if state.screen === 'closing_profile'}
      <section
        class="screen center"
        aria-label={strings.aria.closingProfile}
        data-screen="closing_profile"
      >
        <div class="kicker">{strings.closingProfile.kicker}</div>
        <h1>{strings.closingProfile.title}</h1>
        <p>{strings.closingProfile.body}</p>
        <div class="bar" aria-hidden="true"><i></i></div>
      </section>
    {:else if state.screen === 'error'}
      <section class="screen center" aria-label={strings.aria.error} data-screen="error">
        <div class="mark" aria-hidden="true">!</div>
        <div class="kicker">{strings.error.kicker}</div>
        <h1>{errorMsg.title}</h1>
        <p>{errorMsg.body}</p>
        <div class="btn-row">
          {#each errorButtons as btn, i (btn.action)}
            <button
              type="button"
              class={`btn${i === errorFocusIndex ? ' primary' : ''}${i === errorFocusIndex ? ' focused' : ''}`}
              data-error-action={btn.action}
              onclick={() => activateError(i)}
            >{btn.label}</button>
          {/each}
        </div>
      </section>
    {/if}

    {#if dialog}
      <section
        class="screen over"
        aria-label={dialog === 'confirmSwitch' ? strings.aria.confirmSwitch : strings.aria.confirmClose}
        data-screen={dialog}
      >
        <div
          class="panel confirm"
          role="dialog"
          aria-modal="true"
          aria-labelledby="confirm-dialog-title"
          data-dialog-panel={dialog}
        >
          <h2 id="confirm-dialog-title">{dialogTitle}</h2>
          <p>{dialogBody}</p>
          <div class="crow">
            <button
              type="button"
              class={`btn${dialogFocus === 0 ? ' primary' : ''}${dialogFocus === 0 ? ' focused' : ''}`}
              data-dialog-action="cancel"
              onclick={() => activateDialogButton(0)}
            >{strings.confirmClose.cancel}</button>
            <button
              type="button"
              class={`btn danger${dialogFocus === 1 ? ' primary' : ''}${dialogFocus === 1 ? ' focused' : ''}`}
              data-dialog-action="confirm"
              onclick={() => activateDialogButton(1)}
            >{dialog === 'confirmSwitch'
                ? strings.confirmSwitch.confirm
                : strings.confirmClose.confirm}</button>
          </div>
        </div>
      </section>
    {/if}

    <div class="foot-left">
      {#if showBrandline}
        <div class="brandline" aria-hidden="true">{strings.console.brand}</div>
      {/if}
      {#if state.pad?.connected === false}
        <div class="pad-note" role="status" data-pad-note>{strings.pad.disconnected}</div>
      {/if}
    </div>

    <Hints
      {strings}
      screen={state.screen}
      {dialog}
      gameCount={games.length}
      profileCount={profiles.length}
      {openingFocus}
      waiting={gameWaiting}
      sourceWindow={waitingHasSource}
    />
  </div>
</main>

<style>
  .page {
    position: relative;
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: var(--bg);
    cursor: none;
  }
  .page :global(*) {
    cursor: none;
  }
  .atmos {
    position: absolute;
    inset: 0;
    pointer-events: none;
    z-index: 0;
    background:
      radial-gradient(var(--atmos-layer-1), var(--atmos-glow-1), transparent 62%),
      radial-gradient(var(--atmos-layer-2), var(--atmos-glow-2), transparent 64%),
      radial-gradient(var(--atmos-layer-3), var(--atmos-glow-3), transparent 72%),
      var(--bg);
  }
  .veil {
    position: absolute;
    inset: 0;
    background: var(--hero-veil);
    pointer-events: none;
    z-index: 3;
  }
  .app {
    position: relative;
    width: 100%;
    height: 100%;
    z-index: 5;
    overflow: hidden;
  }
  .center {
    align-items: center;
    justify-content: center;
    text-align: center;
    gap: var(--center-gap);
    padding: var(--center-pad);
  }
  .kicker {
    font-size: var(--fs-kicker);
    letter-spacing: var(--ls-tag);
    text-transform: uppercase;
    color: var(--accent);
    font-weight: 800;
  }
  .center h1 {
    font-size: var(--fs-center-h1);
    line-height: 1.06;
    letter-spacing: var(--ls-tight-1);
    font-weight: 800;
    max-width: var(--center-h1-max-w);
    overflow-wrap: anywhere;
  }
  .center p {
    max-width: var(--center-p-max-w);
    font-size: var(--fs-desc);
    line-height: var(--center-p-lh);
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .bar {
    width: var(--bar-w);
    max-width: 100%;
    height: var(--bar-h);
    border-radius: var(--pill-radius);
    background: var(--surface-2);
    overflow: hidden;
    flex: none;
  }
  .bar > i {
    display: block;
    width: var(--bar-fill);
    height: 100%;
    border-radius: var(--pill-radius);
    background: var(--accent);
  }
  .elapsed {
    font-size: var(--fs-elapsed);
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }
  .stage {
    font-size: var(--fs-elapsed);
    color: var(--text);
    font-weight: 700;
    letter-spacing: var(--ls-tight-3);
    max-width: var(--center-p-max-w);
    overflow-wrap: anywhere;
  }
  .center .stage-hint {
    font-size: var(--fs-detail);
    line-height: var(--center-p-lh);
    color: var(--quiet);
    max-width: var(--center-p-max-w);
  }
  .attention {
    color: var(--accent) !important;
    font-weight: 700;
  }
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
  .btn.danger {
    background: var(--danger-surface);
    color: var(--danger-text);
    border-color: var(--danger-edge);
  }
  .btn.primary {
    background: var(--accent);
    color: var(--accent-ink);
    border-color: var(--accent);
  }
  .btn.focused {
    outline: var(--focus-ring) solid var(--focus);
    outline-offset: var(--focus-offset);
  }
  .launch-cover {
    width: var(--launch-cover-w);
    height: var(--launch-cover-h);
    border-radius: var(--cover-radius);
    overflow: hidden;
    background: var(--cover-bg);
    flex: none;
  }
  .launch-cover :global(img),
  .launch-cover :global(.gen-cover) {
    width: 100%;
    height: 100%;
    display: block;
    object-fit: cover;
  }
  .mark {
    width: var(--mark-size);
    height: var(--mark-size);
    border-radius: 50%;
    background: var(--surface-2);
    border: var(--mark-border) solid var(--edge);
    color: var(--danger);
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: var(--fs-mark);
    font-weight: 800;
    flex: none;
  }
  .btn-row {
    display: flex;
    gap: var(--btn-row-gap);
    margin-top: var(--btn-row-mt);
    flex-wrap: wrap;
    justify-content: center;
  }
  .combo-note {
    font-size: var(--fs-detail);
    color: var(--quiet);
    overflow-wrap: anywhere;
  }
  .over {
    align-items: center;
    justify-content: center;
    padding: var(--over-pad);
  }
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
    overflow-wrap: anywhere;
  }
  .mstack {
    display: flex;
    flex-direction: column;
    gap: var(--mstack-gap);
    margin-top: var(--mstack-mt);
  }
  .mitem {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--mitem-gap);
    text-align: left;
    padding: var(--mitem-pad);
    border-radius: var(--mitem-radius);
    background: var(--surface-2);
  }
  .mitem .mlabel {
    font-size: var(--fs-menu-label);
    font-weight: 800;
    line-height: 1.12;
  }
  .mitem .msub {
    font-size: var(--fs-menu-sub);
    font-weight: 500;
    color: var(--muted);
  }
  .mitem.primary {
    background: var(--accent);
    color: var(--accent-ink);
  }
  .mitem.primary .msub {
    color: var(--accent-sub);
  }
  .mitem.focused {
    outline: var(--focus-ring) solid var(--focus);
    outline-offset: var(--focus-offset);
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
    overflow-wrap: anywhere;
  }
  .crow {
    display: flex;
    gap: var(--crow-gap);
    justify-content: center;
    margin-top: var(--crow-mt);
    flex-wrap: wrap;
  }
  .scr-games {
    padding-top: var(--games-top-pad);
    padding-bottom: var(--safe-bottom);
  }
  .g-up {
    flex: 1;
    min-height: var(--g-up-min);
  }
  .games-empty {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
    gap: var(--center-gap);
  }
  .games-empty h1 {
    font-size: var(--fs-center-h1);
    line-height: 1.06;
    letter-spacing: var(--ls-tight-1);
    font-weight: 800;
    max-width: var(--center-h1-max-w);
  }
  .games-empty p {
    max-width: var(--center-p-max-w);
    font-size: var(--fs-desc);
    line-height: var(--center-p-lh);
    color: var(--muted);
  }
  .brandline {
    font-size: var(--fs-brand);
    letter-spacing: var(--ls-brand);
    font-weight: 700;
    color: var(--brand-ink);
    z-index: 10;
  }
  .foot-left {
    position: absolute;
    left: var(--mx);
    right: calc(var(--mx) + var(--foot-right-reserve));
    bottom: var(--brand-bottom);
    z-index: 10;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--foot-gap);
  }
  .pad-note {
    font-size: var(--fs-detail);
    font-weight: 600;
    color: var(--muted);
    background: var(--surface-2);
    border: var(--btn-border) solid var(--edge);
    border-radius: var(--pnotice-radius);
    padding: var(--pad-note-pad);
    line-height: 1.25;
    overflow-wrap: anywhere;
  }
</style>
