//! Window policy and thin Wayland foreign-toplevel client.
//!
//! The policy is pure: events in, commands and a view out. The launcher's
//! own `app_id` is special, and each source declares its own client windows
//! as a small data table of exact `app_id` matches (`SOURCE_CLIENT_WINDOWS`,
//! one entry today: source `steam` -> `steam`); every other toplevel is a
//! game/source window, never decided by its name.
//!
//! A window that is the client of a source OTHER than the current game's
//! source is foreign while a game of another source exists in the session
//! (`opening`, `playing`, `menu`, `closing`): it is never eligible, never
//! shown (not by attention, resume, show-source or launcher-restart adoption)
//! and never gets the seat focus; with no other window the focus is the
//! launcher's. The rule is evaluated whenever a window is chosen, not only
//! when it maps, so a late or changed `app_id` counts. With no current game,
//! or when the game's source is the client's own source, behaviour is
//! unchanged.
//!
//! Two separate things (Z1/Z2):
//! - Seen: the launcher is always on top (labwc `ToggleAlwaysOnTop` rule) and
//!   gives way by hiding its window, coming back by showing it. The front rule
//!   stays as in L90: the launcher is seen everywhere except `Playing` with an
//!   eligible game window, or the source shown on request or because it needs
//!   an answer (`attention`).
//! - Focus: whenever a source or game window exists, that window keeps the
//!   seat focus, also while the launcher is on top; the launcher never
//!   activates itself over it and takes focus back at once if it got it by
//!   being mapped. With several windows the newest eligible game window wins,
//!   else the newest source window. The launcher reads the pad by evdev, so
//!   it does not need focus; the pad follows what is seen, never the focus.

use crate::wire::clean_text;
use std::collections::{HashMap, HashSet};

pub const LAUNCHER_APP_ID: &str = "open-console-launcher";
pub const MAX_APP_ID_BYTES: usize = 256;
/// While the menu is open, focus activations of the game window are bounded
/// so a game that minimizes itself every time it loses focus cannot fight the
/// launcher or the source client forever. `ResumeGame` resets the bound.
const MENU_FOCUS_BUDGET: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowIntent {
    Start,
    MenuOpened,
    ResumeGame,
    GameEnded,
    ShowSource,
    LauncherFront,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowEvent {
    Toplevel {
        id: u64,
        app_id: String,
        activated: bool,
        minimized: bool,
    },
    Closed {
        id: u64,
    },
    Ready,
    Disconnected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowCommand {
    ShowLauncher,
    HideLauncher,
    Activate(u64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowView {
    pub launcher_in_front: bool,
    pub any_game_window: bool,
    pub last_game: Option<u64>,
    pub game_window_eligible: bool,
}

pub fn is_launcher_app_id(app_id: &str) -> bool {
    app_id == LAUNCHER_APP_ID
}

/// Client windows each source owns: `(source, exact app_id)`. Other sources
/// add their own rows here; the policy never special-cases a source by name.
const SOURCE_CLIENT_WINDOWS: &[(&str, &str)] = &[("steam", "steam")];

/// The source whose own client window has this exact `app_id`, if any.
fn client_window_source(app_id: &str) -> Option<&'static str> {
    SOURCE_CLIENT_WINDOWS
        .iter()
        .find(|(_, client)| *client == app_id)
        .map(|(source, _)| *source)
}

/// The flow screen as seen by the one front rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontScreen {
    /// loading, profiles, opening_profile, games, closing_profile
    Launcher,
    /// opening_game: only the source exception can show a window
    Opening,
    /// playing: an eligible game window, or the source exception, can show a window
    Playing,
    /// menu over a running game: always launcher seen
    Menu,
    /// closing_game: always launcher seen
    Closing,
    /// error: always launcher seen
    Error,
}

pub struct WindowPolicy {
    toplevels: HashMap<u64, String>,
    minimized: HashSet<u64>,
    own: Option<u64>,
    active: Option<u64>,
    game_order: Vec<u64>,
    appeared: Vec<u64>,
    pending_own: bool,
    own_may_remap: bool,
    started: bool,
    session_known: bool,
    hold_hidden: bool,
    adopt_preexisting: bool,
    screen: FrontScreen,
    game_source: Option<String>,
    opening_new: HashSet<u64>,
    attention: bool,
    attention_dismissed: bool,
    source_request: bool,
    source_target: Option<u64>,
    eligible: HashSet<u64>,
    menu_front: Option<u64>,
    menu_new: Vec<u64>,
    menu_focus_budget: u8,
    force_focus: bool,
    visible: bool,
    focus_sent: Option<u64>,
}

impl Default for WindowPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowPolicy {
    pub fn new() -> Self {
        Self {
            toplevels: HashMap::new(),
            minimized: HashSet::new(),
            own: None,
            active: None,
            game_order: Vec::new(),
            appeared: Vec::new(),
            pending_own: false,
            own_may_remap: false,
            started: false,
            session_known: false,
            hold_hidden: false,
            adopt_preexisting: false,
            screen: FrontScreen::Launcher,
            game_source: None,
            opening_new: HashSet::new(),
            attention: false,
            attention_dismissed: false,
            source_request: false,
            source_target: None,
            eligible: HashSet::new(),
            menu_front: None,
            menu_new: Vec::new(),
            menu_focus_budget: MENU_FOCUS_BUDGET,
            force_focus: false,
            visible: false,
            focus_sent: None,
        }
    }

    /// A game of another source exists in the session on these screens.
    fn foreign_rule_applies(&self) -> bool {
        self.game_source.is_some()
            && matches!(
                self.screen,
                FrontScreen::Opening
                    | FrontScreen::Playing
                    | FrontScreen::Menu
                    | FrontScreen::Closing
            )
    }

    /// Whether this `app_id` is another source's own client window while the
    /// session has a game of a different source.
    fn window_is_foreign(&self, app_id: &str) -> bool {
        if !self.foreign_rule_applies() {
            return false;
        }
        let Some(current) = self.game_source.as_deref() else {
            return false;
        };
        match client_window_source(app_id) {
            Some(owner) => owner != current,
            None => false,
        }
    }

    fn is_foreign(&self, id: u64) -> bool {
        self.toplevels
            .get(&id)
            .is_some_and(|app_id| self.window_is_foreign(app_id))
    }

    /// A source's own client window (for example Steam's `steam` window), of
    /// the current source or any other. It is never taken for the game.
    fn is_client_window(&self, id: u64) -> bool {
        self.toplevels
            .get(&id)
            .is_some_and(|app_id| client_window_source(app_id).is_some())
    }

    fn non_launcher(&self, id: u64) -> bool {
        self.own != Some(id) && self.toplevels.contains_key(&id) && !self.is_foreign(id)
    }

    /// Non-launcher, non-foreign and not any source's client window.
    fn is_game_window(&self, id: u64) -> bool {
        self.non_launcher(id) && !self.is_client_window(id)
    }

    fn open_non_launcher(&self) -> Vec<u64> {
        self.appeared
            .iter()
            .copied()
            .filter(|id| self.non_launcher(*id))
            .collect()
    }

    fn newest_open_matching(&self, pred: impl Fn(u64) -> bool) -> Option<u64> {
        self.game_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.non_launcher(*id) && pred(*id))
            .or_else(|| {
                self.appeared
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| self.non_launcher(*id) && pred(*id))
            })
    }

    fn newest_non_launcher(&self) -> Option<u64> {
        self.newest_open_matching(|_| true)
    }

    fn newest_game_window(&self) -> Option<u64> {
        self.newest_open_matching(|id| !self.is_client_window(id))
    }

    /// Prefer a game window; fall back to a source client window only when
    /// there is no other candidate (attention/show-source exceptions).
    fn preferred_window(&self) -> Option<u64> {
        self.newest_game_window()
            .or_else(|| self.newest_non_launcher())
    }

    fn newest_eligible(&self) -> Option<u64> {
        self.newest_open_matching(|id| self.eligible.contains(&id))
    }

    /// The game window that owned the front on `Playing` before the menu
    /// opened, captured before the screen change clears eligible windows.
    fn front_game_before_menu(&self) -> Option<u64> {
        self.front_window_id()
            .filter(|id| self.is_game_window(*id))
            .or_else(|| self.newest_game_window())
    }

    /// Newest non-client game window that mapped while the menu was open.
    fn newest_menu_new_game(&self) -> Option<u64> {
        self.menu_new
            .iter()
            .rev()
            .copied()
            .find(|id| self.is_game_window(*id))
    }

    /// Newest eligible game window by appearance order (focus rule).
    fn newest_eligible_by_appearance(&self) -> Option<u64> {
        self.appeared
            .iter()
            .rev()
            .copied()
            .find(|id| self.non_launcher(*id) && self.eligible.contains(id))
            .or_else(|| self.newest_eligible())
    }

    /// Exception (b): the source window shown by an explicit request or
    /// because the source needs an answer, unless the player brought the
    /// launcher back over it.
    fn source_window_for_exception(&self) -> Option<u64> {
        if self.source_request {
            if let Some(id) = self.source_target {
                return self.non_launcher(id).then_some(id);
            }
            return self.preferred_window();
        }
        if self.attention && !self.attention_dismissed {
            return self.preferred_window();
        }
        None
    }

    /// Whether the launcher window should be visible (on top of any windows).
    fn launcher_seen_now(&self) -> bool {
        if self.hold_hidden {
            return false;
        }
        match self.screen {
            FrontScreen::Launcher
            | FrontScreen::Menu
            | FrontScreen::Closing
            | FrontScreen::Error => true,
            FrontScreen::Opening => self.source_window_for_exception().is_none(),
            FrontScreen::Playing => {
                self.source_window_for_exception().is_none() && self.newest_eligible().is_none()
            }
        }
    }

    /// The source/game window that must own the seat focus, if any.
    fn focus_window(&self) -> Option<u64> {
        if self.screen == FrontScreen::Menu {
            if let Some(id) = self.menu_front.filter(|id| self.is_game_window(*id)) {
                return Some(id);
            }
            if let Some(id) = self.newest_game_window() {
                return Some(id);
            }
        }
        if self.screen == FrontScreen::Playing {
            if let Some(id) = self.newest_eligible_by_appearance() {
                return Some(id);
            }
        }
        self.newest_non_launcher()
    }

    fn focus_target(&self) -> Option<u64> {
        self.focus_window().or(self.own)
    }

    fn emit_sync(&mut self, out: &mut Vec<WindowCommand>) {
        if !self.started {
            return;
        }
        if !self.hold_hidden {
            let want = self.launcher_seen_now();
            if want != self.visible {
                self.visible = want;
                if want {
                    out.push(WindowCommand::ShowLauncher);
                    if self.own.is_none() {
                        self.pending_own = true;
                    }
                } else {
                    out.push(WindowCommand::HideLauncher);
                    self.own_may_remap = true;
                }
            }
        }
        let mut target = self.focus_target();
        if self.screen == FrontScreen::Menu && self.menu_focus_budget == 0 && target != self.own {
            // The game keeps minimizing itself on focus loss: stop chasing it
            // until the player explicitly resumes. The menu stays seen and
            // keeps the pad regardless.
            target = None;
        }
        let force = self.force_focus;
        self.focus_sent = target;
        if let Some(id) = target {
            let minimized = self.minimized.contains(&id);
            if self.active != Some(id) || minimized || force {
                out.push(WindowCommand::Activate(id));
                self.active = Some(id);
                self.minimized.remove(&id);
                if self.screen == FrontScreen::Menu && self.own != Some(id) {
                    self.menu_focus_budget = self.menu_focus_budget.saturating_sub(1);
                }
            }
        }
        self.force_focus = false;
    }

    /// True while the launcher is seen and owns the pad, even before the
    /// compositor confirms any focus event. Focus may be on a window behind.
    pub fn launcher_should_be_front(&self) -> bool {
        self.launcher_seen_now()
    }

    /// True while the launcher window is meant to be shown.
    pub fn launcher_visible(&self) -> bool {
        self.visible || (self.started && !self.hold_hidden && self.launcher_seen_now())
    }

    fn apply_desired(&mut self, out: &mut Vec<WindowCommand>) {
        self.emit_sync(out);
    }

    fn apply_session(&mut self, screen: FrontScreen, attention: bool, source: Option<&str>) {
        let first_session = !self.session_known;
        self.session_known = true;
        self.hold_hidden = false;
        let previous_screen = self.screen;
        let local_source = source == Some("local");
        if source.map(str::to_string) != self.game_source {
            if source.is_none() || self.game_source.is_some() {
                self.opening_new.clear();
            }
            self.game_source = source.map(str::to_string);
        }
        if screen != self.screen {
            let entering_menu = screen == FrontScreen::Menu;
            let front_before_menu = if entering_menu {
                self.front_game_before_menu()
            } else {
                None
            };
            // Set the screen first so the foreign rule of the new screen is
            // the one that decides adoption and promotion below.
            self.screen = screen;
            match screen {
                FrontScreen::Playing => {
                    if first_session {
                        // Launcher restart during a running game: existing
                        // game windows keep the front; a source client
                        // window (even the current source's own) is never
                        // adopted as the game.
                        for id in self.open_non_launcher() {
                            if !self.is_client_window(id) {
                                self.eligible.insert(id);
                            }
                        }
                        if !self.started {
                            self.adopt_preexisting = true;
                        }
                    } else if previous_screen == FrontScreen::Opening {
                        if local_source {
                            // A local game has no source window: a window
                            // that appeared while opening is its game window
                            // and must be shown and focused now; a source
                            // client window stays ineligible.
                            for id in std::mem::take(&mut self.opening_new) {
                                if self.is_game_window(id) {
                                    self.eligible.insert(id);
                                }
                            }
                        }
                        // Windows seen while opening stay ineligible; an
                        // explicit see/resume choice stays chosen.
                        self.source_request = false;
                        self.source_target = None;
                    } else {
                        // Coming back from a launcher-owned screen (Menu,
                        // Error, Closing, Launcher) clears chosen windows.
                        self.eligible.clear();
                    }
                    self.opening_new.clear();
                }
                FrontScreen::Opening => {
                    self.adopt_preexisting = false;
                    self.eligible.clear();
                    self.source_request = false;
                    self.source_target = None;
                    self.attention_dismissed = false;
                    self.opening_new.clear();
                    self.menu_new.clear();
                    self.menu_focus_budget = MENU_FOCUS_BUDGET;
                }
                FrontScreen::Launcher
                | FrontScreen::Menu
                | FrontScreen::Closing
                | FrontScreen::Error => {
                    self.adopt_preexisting = false;
                    self.eligible.clear();
                    self.source_request = false;
                    self.source_target = None;
                    self.opening_new.clear();
                    if entering_menu {
                        self.menu_front = front_before_menu;
                        self.menu_new.clear();
                    } else {
                        self.menu_new.clear();
                    }
                    self.menu_focus_budget = MENU_FOCUS_BUDGET;
                }
            }
        }
        if attention != self.attention {
            self.attention = attention;
            self.attention_dismissed = false;
            if !attention && self.screen == FrontScreen::Opening {
                self.source_request = false;
                self.source_target = None;
            }
        }
    }

    fn apply_intent(&mut self, intent: WindowIntent) {
        match intent {
            WindowIntent::Start => {
                self.started = true;
                self.adopt_preexisting = false;
                if self.session_known {
                    // The snapshot already chose the screen.
                } else if self.open_non_launcher().is_empty() {
                    // No other window yet: show the launcher.
                    self.hold_hidden = false;
                } else {
                    // Restart-safe until the first session snapshot says who
                    // should be seen: stay hidden while other windows exist.
                    self.hold_hidden = true;
                }
            }
            WindowIntent::MenuOpened => {
                // `update_with_source` captures the pre-menu front before the
                // screen change; a direct intent captures it here.
                if self.screen != FrontScreen::Menu {
                    self.menu_front = self.front_game_before_menu();
                    self.menu_new.clear();
                }
                self.hold_hidden = false;
                self.adopt_preexisting = false;
                self.screen = FrontScreen::Menu;
                self.eligible.clear();
                self.source_request = false;
                self.source_target = None;
                self.menu_focus_budget = MENU_FOCUS_BUDGET;
                self.force_focus = false;
            }
            WindowIntent::GameEnded => {
                self.hold_hidden = false;
                self.adopt_preexisting = false;
                self.eligible.clear();
                self.source_request = false;
                self.source_target = None;
                self.menu_front = None;
                self.menu_new.clear();
                self.menu_focus_budget = MENU_FOCUS_BUDGET;
                self.force_focus = false;
                self.attention = false;
                self.attention_dismissed = false;
            }
            WindowIntent::ResumeGame => {
                self.hold_hidden = false;
                self.adopt_preexisting = false;
                self.screen = FrontScreen::Playing;
                self.source_request = false;
                self.source_target = None;
                self.attention_dismissed = false;
                // A non-client window of the game that mapped after the menu
                // opened wins (newest such); otherwise the window that was
                // front before the menu, else the newest non-client window. A
                // source client window is only the fallback when it is the
                // only candidate (L89-L90).
                let target = self
                    .newest_menu_new_game()
                    .or_else(|| self.menu_front.filter(|id| self.is_game_window(*id)))
                    .or_else(|| self.newest_game_window())
                    .or_else(|| self.newest_non_launcher());
                self.menu_front = None;
                self.menu_new.clear();
                self.menu_focus_budget = MENU_FOCUS_BUDGET;
                if let Some(id) = target {
                    self.eligible.insert(id);
                    // Always ask the compositor to activate/unminimize it,
                    // even if the policy believes it is already active.
                    self.force_focus = true;
                }
            }
            WindowIntent::ShowSource => {
                self.hold_hidden = false;
                self.adopt_preexisting = false;
                // Explicitly show the preferred (game) window; a source
                // client window only when there is no other candidate. A
                // previous chord dismissal is kept: once that window closes
                // the launcher is seen again and must not give way by itself.
                let newest = self.preferred_window();
                if let Some(id) = newest {
                    self.eligible.insert(id);
                }
                self.source_request = true;
                self.source_target = newest;
            }
            WindowIntent::LauncherFront => {
                self.hold_hidden = false;
                self.adopt_preexisting = false;
                self.eligible.clear();
                self.source_request = false;
                self.source_target = None;
                self.menu_new.clear();
                self.menu_focus_budget = MENU_FOCUS_BUDGET;
                self.force_focus = false;
                self.attention_dismissed = self.attention;
            }
        }
    }

    /// Apply a flow session update together with any window intents produced
    /// by the same flow event, then recompute visibility and focus once.
    pub fn update(
        &mut self,
        screen: FrontScreen,
        attention: bool,
        intents: &[WindowIntent],
    ) -> Vec<WindowCommand> {
        self.update_with_source(screen, attention, None, intents)
    }

    /// Like [`update`](Self::update), with the current session game source
    /// (`steam`, `local`, ...) when one exists. Local games have no source
    /// window: their own window must be shown and focused, while a prepared
    /// Steam window in the same profile must never take the focus from it.
    pub fn update_with_source(
        &mut self,
        screen: FrontScreen,
        attention: bool,
        source: Option<&str>,
        intents: &[WindowIntent],
    ) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        self.apply_session(screen, attention, source);
        for intent in intents {
            self.apply_intent(*intent);
        }
        self.apply_desired(&mut commands);
        commands
    }

    pub fn intent(&mut self, intent: WindowIntent) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        self.apply_intent(intent);
        self.apply_desired(&mut commands);
        commands
    }

    pub fn handle(&mut self, event: WindowEvent) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        match event {
            WindowEvent::Ready | WindowEvent::Disconnected => {}
            WindowEvent::Closed { id } => {
                let was_own = self.own == Some(id);
                self.toplevels.remove(&id);
                if was_own {
                    self.own = None;
                    self.pending_own = false;
                }
                if self.active == Some(id) {
                    self.active = None;
                }
                self.minimized.remove(&id);
                self.game_order.retain(|x| *x != id);
                self.appeared.retain(|x| *x != id);
                self.eligible.remove(&id);
                self.opening_new.remove(&id);
                self.menu_new.retain(|x| *x != id);
                if self.menu_front == Some(id) {
                    self.menu_front = None;
                }
                if self.source_target == Some(id) {
                    self.source_target = None;
                    self.source_request = false;
                }
                self.emit_sync(&mut commands);
            }
            WindowEvent::Toplevel {
                id,
                app_id,
                activated,
                minimized,
            } => {
                let app_id = clean_text(&app_id, MAX_APP_ID_BYTES);
                let app_is_launcher = is_launcher_app_id(&app_id);
                let known = self.toplevels.contains_key(&id);
                let was_own = self.own == Some(id);
                let can_claim =
                    self.own.is_none() && (self.pending_own || !self.started || self.visible);
                let can_remap =
                    self.own_may_remap && self.visible && self.own.is_some_and(|own| own != id);
                let is_own = if was_own {
                    app_is_launcher
                } else {
                    app_is_launcher && !known && (can_claim || can_remap)
                };
                if is_own && !was_own {
                    if let Some(old) = self.own {
                        if old != id {
                            self.toplevels.remove(&old);
                            self.game_order.retain(|x| *x != old);
                            self.appeared.retain(|x| *x != old);
                            self.eligible.remove(&old);
                            if self.active == Some(old) {
                                self.active = None;
                            }
                        }
                    }
                    self.own = Some(id);
                    self.pending_own = false;
                    self.own_may_remap = false;
                } else if is_own {
                    self.pending_own = false;
                    self.own_may_remap = false;
                } else if !known {
                    self.appeared.push(id);
                    if self.screen == FrontScreen::Opening {
                        self.opening_new.insert(id);
                    }
                    let is_client = client_window_source(&app_id).is_some();
                    let is_foreign = self.window_is_foreign(&app_id);
                    if self.screen == FrontScreen::Menu && !is_client && !is_foreign {
                        self.menu_new.push(id);
                    }
                    if !is_client
                        && !is_foreign
                        && (self.adopt_preexisting
                            || (self.started
                                && self.session_known
                                && self.screen == FrontScreen::Playing))
                    {
                        self.eligible.insert(id);
                    }
                    if self.source_request
                        && self.source_target.is_none()
                        && !self.window_is_foreign(&app_id)
                    {
                        self.source_target = Some(id);
                    }
                }
                self.toplevels.insert(id, app_id.clone());
                if minimized {
                    self.minimized.insert(id);
                } else {
                    self.minimized.remove(&id);
                }
                if !is_own && was_own && !app_is_launcher {
                    // Our toplevel changed its app_id away from ours.
                    self.own = None;
                }
                if activated {
                    if !is_own {
                        self.game_order.retain(|x| *x != id);
                        self.game_order.push(id);
                    }
                    self.active = Some(id);
                } else if self.active == Some(id) {
                    self.active = None;
                }
                self.emit_sync(&mut commands);
            }
        }
        commands
    }

    /// True when a window that appeared after running (or was chosen) is
    /// eligible to own the front on the Playing screen.
    pub fn game_window_visible(&self) -> bool {
        self.screen == FrontScreen::Playing && self.newest_eligible().is_some()
    }

    /// App id of an open toplevel (already cleaned), for bounded logging.
    pub fn app_id_of(&self, id: u64) -> Option<&str> {
        self.toplevels.get(&id).map(String::as_str)
    }

    pub fn is_eligible(&self, id: u64) -> bool {
        self.eligible.contains(&id) && !self.is_foreign(id)
    }

    /// Why a window is (not) eligible to take the seen front on `playing`.
    pub fn window_reason(&self, id: u64) -> &'static str {
        if self.own == Some(id) {
            return "launcher";
        }
        if !self.toplevels.contains_key(&id) {
            return "closed";
        }
        if self.is_foreign(id) {
            return "foreign_source";
        }
        if self.eligible.contains(&id) {
            return "eligible";
        }
        if self.is_client_window(id)
            && self
                .toplevels
                .get(&id)
                .and_then(|app_id| client_window_source(app_id))
                == self.game_source.as_deref()
        {
            return "source_client";
        }
        if self.adopt_preexisting {
            return "preexisting_adopted";
        }
        if !self.started {
            return "not_started";
        }
        if !self.session_known {
            return "session_unknown";
        }
        if self.hold_hidden {
            return "restart_waiting_snapshot";
        }
        match self.screen {
            FrontScreen::Opening => "screen_opening",
            FrontScreen::Playing => "not_eligible_playing",
            _ => "screen_not_playing",
        }
    }

    /// Why the launcher visibility/focus decision is what it is.
    pub fn front_reason(&self) -> &'static str {
        if !self.started {
            return "not_started";
        }
        if self.hold_hidden {
            return "restart_waiting_snapshot";
        }
        if !self.session_known {
            return "session_unknown";
        }
        match self.screen {
            FrontScreen::Launcher => "launcher_screen",
            FrontScreen::Menu => "menu_screen",
            FrontScreen::Closing => "closing_screen",
            FrontScreen::Error => "error_screen",
            FrontScreen::Opening => {
                if self.source_request {
                    "source_requested"
                } else if self.attention && !self.attention_dismissed {
                    "source_attention"
                } else {
                    "opening_launcher"
                }
            }
            FrontScreen::Playing => {
                if self.source_request {
                    "source_requested"
                } else if self.attention && !self.attention_dismissed {
                    "source_attention"
                } else if self.newest_eligible().is_some() {
                    "playing_eligible_window"
                } else {
                    "playing_no_eligible_window"
                }
            }
        }
    }

    /// The source/game window shown instead of the launcher, if any.
    pub fn front_window_id(&self) -> Option<u64> {
        if let Some(id) = self.source_window_for_exception() {
            return Some(id);
        }
        if self.screen == FrontScreen::Playing {
            return self.newest_eligible_by_appearance();
        }
        None
    }

    pub fn view(&self) -> WindowView {
        let launcher_in_front = self.own.is_some() && self.active == self.own;
        let any_game_window = self
            .toplevels
            .keys()
            .any(|id| self.own != Some(*id) && !self.is_foreign(*id));
        let last_game = self
            .game_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.non_launcher(*id));
        WindowView {
            launcher_in_front,
            any_game_window,
            last_game,
            game_window_eligible: self.game_window_visible(),
        }
    }
}
