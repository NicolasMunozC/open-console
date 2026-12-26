//! Window policy and thin Wayland foreign-toplevel client.
//!
//! The policy is pure: events in, commands and a view out. Only the
//! launcher's own `app_id` is special; every other toplevel is a game/source
//! window, never decided by its name.
//!
//! One front rule (L90): the launcher owns the front and the pad on every
//! screen except (a) `Playing` with an eligible game window and (b) the source
//! shown by request or because it needs attention (`attention`). Eligible
//! windows appeared after the game was known to run, or were explicitly chosen
//! by the player through resume/see; an eligible window stays chosen until it
//! closes or the launcher is brought back. A window that existed before is
//! never brought forward by itself. Error, Menu and closing screens always
//! keep the launcher in front. On a launcher restart during a running game the
//! pre-existing game window stays in front (the game keeps the pad/front as
//! before).

use crate::wire::clean_text;
use std::collections::{HashMap, HashSet};

pub const LAUNCHER_APP_ID: &str = "open-console-launcher";
pub const MAX_APP_ID_BYTES: usize = 256;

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

/// The flow screen as seen by the one front rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontScreen {
    /// loading, profiles, opening_profile, games, closing_profile
    Launcher,
    /// opening_game: only the source exception can show a window
    Opening,
    /// playing: an eligible game window, or the source exception, can show
    Playing,
    /// menu over a running game: always launcher
    Menu,
    /// closing_game: always launcher
    Closing,
    /// error: always launcher
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrontTarget {
    Launcher,
    Window(u64),
}

pub struct WindowPolicy {
    toplevels: HashMap<u64, String>,
    own: Option<u64>,
    active: Option<u64>,
    game_order: Vec<u64>,
    appeared: Vec<u64>,
    pending_own: bool,
    started: bool,
    session_known: bool,
    hidden_start: bool,
    adopt_preexisting: bool,
    screen: FrontScreen,
    attention: bool,
    attention_dismissed: bool,
    source_request: bool,
    source_target: Option<u64>,
    eligible: HashSet<u64>,
    front: FrontTarget,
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
            own: None,
            active: None,
            game_order: Vec::new(),
            appeared: Vec::new(),
            pending_own: false,
            started: false,
            session_known: false,
            hidden_start: false,
            adopt_preexisting: false,
            screen: FrontScreen::Launcher,
            attention: false,
            attention_dismissed: false,
            source_request: false,
            source_target: None,
            eligible: HashSet::new(),
            front: FrontTarget::Launcher,
        }
    }

    fn non_launcher(&self, id: u64) -> bool {
        self.own != Some(id) && self.toplevels.contains_key(&id)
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

    fn newest_eligible(&self) -> Option<u64> {
        self.newest_open_matching(|id| self.eligible.contains(&id))
    }

    /// Exception (b): the source window shown by an explicit request or
    /// because the source needs an answer, unless the player brought the
    /// launcher back over it.
    fn source_window_for_exception(&self) -> Option<u64> {
        if self.source_request {
            if let Some(id) = self.source_target {
                return self.non_launcher(id).then_some(id);
            }
            return self.newest_non_launcher();
        }
        if self.attention && !self.attention_dismissed {
            return self.newest_non_launcher();
        }
        None
    }

    /// The single front rule: one place decides who owns the front and pad.
    fn desired_target(&self) -> FrontTarget {
        if self.hidden_start {
            return self
                .newest_non_launcher()
                .map(FrontTarget::Window)
                .unwrap_or(FrontTarget::Launcher);
        }
        match self.screen {
            FrontScreen::Launcher
            | FrontScreen::Menu
            | FrontScreen::Closing
            | FrontScreen::Error => FrontTarget::Launcher,
            FrontScreen::Opening => self
                .source_window_for_exception()
                .map(FrontTarget::Window)
                .unwrap_or(FrontTarget::Launcher),
            FrontScreen::Playing => {
                if let Some(id) = self.source_window_for_exception() {
                    return FrontTarget::Window(id);
                }
                if let Some(id) = self.newest_eligible() {
                    return FrontTarget::Window(id);
                }
                FrontTarget::Launcher
            }
        }
    }

    /// True while the launcher owns the front for the pad, even before the
    /// compositor confirms the activation event.
    pub fn launcher_should_be_front(&self) -> bool {
        self.desired_target() == FrontTarget::Launcher
    }

    fn emit_target(&mut self, target: FrontTarget, out: &mut Vec<WindowCommand>) {
        self.front = target;
        match target {
            FrontTarget::Launcher => match self.own {
                Some(id) => out.push(WindowCommand::Activate(id)),
                None => {
                    self.pending_own = true;
                    out.push(WindowCommand::ShowLauncher);
                }
            },
            FrontTarget::Window(id) => {
                if self.toplevels.contains_key(&id) {
                    out.push(WindowCommand::Activate(id));
                }
            }
        }
    }

    fn show_and_activate(&mut self) -> Vec<WindowCommand> {
        if let Some(own) = self.own {
            vec![WindowCommand::Activate(own)]
        } else {
            self.pending_own = true;
            vec![WindowCommand::ShowLauncher]
        }
    }

    fn apply_desired(&mut self, out: &mut Vec<WindowCommand>) {
        let target = self.desired_target();
        if !self.started {
            self.front = target;
            return;
        }
        if target != self.front {
            self.emit_target(target, out);
        }
    }

    fn apply_session(&mut self, screen: FrontScreen, attention: bool) {
        let first_session = !self.session_known;
        self.session_known = true;
        self.hidden_start = false;
        if screen != self.screen {
            match screen {
                FrontScreen::Playing => {
                    if first_session {
                        // Launcher restart during a running game: existing
                        // game windows (also ones the compositor still has to
                        // enumerate before Ready) keep the front.
                        for id in self.open_non_launcher() {
                            self.eligible.insert(id);
                        }
                        if !self.started {
                            self.adopt_preexisting = true;
                        }
                    } else if self.screen == FrontScreen::Opening {
                        // Windows seen while opening stay ineligible; an
                        // explicit see/resume choice stays chosen.
                        self.source_request = false;
                        self.source_target = None;
                    } else {
                        // Coming back from a launcher-owned screen (Menu,
                        // Error, Closing, Launcher) clears chosen windows.
                        self.eligible.clear();
                    }
                }
                FrontScreen::Opening => {
                    self.adopt_preexisting = false;
                    self.eligible.clear();
                    self.source_request = false;
                    self.source_target = None;
                    self.attention_dismissed = false;
                }
                FrontScreen::Launcher
                | FrontScreen::Menu
                | FrontScreen::Closing
                | FrontScreen::Error => {
                    self.adopt_preexisting = false;
                    self.eligible.clear();
                    self.source_request = false;
                    self.source_target = None;
                }
            }
            self.screen = screen;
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

    fn apply_intent(&mut self, intent: WindowIntent, out: &mut Vec<WindowCommand>) {
        match intent {
            WindowIntent::Start => {
                self.started = true;
                self.adopt_preexisting = false;
                if self.session_known {
                    let target = self.desired_target();
                    self.front = target;
                    if matches!(target, FrontTarget::Launcher) {
                        out.extend(self.show_and_activate());
                    }
                } else if self.open_non_launcher().is_empty() {
                    self.front = FrontTarget::Launcher;
                    out.extend(self.show_and_activate());
                } else {
                    // Restart-safe until the first session snapshot says who
                    // owns the front: an existing window keeps the launcher
                    // hidden until then.
                    self.hidden_start = true;
                    self.front = self
                        .newest_non_launcher()
                        .map(FrontTarget::Window)
                        .unwrap_or(FrontTarget::Launcher);
                }
            }
            WindowIntent::MenuOpened => {
                self.hidden_start = false;
                self.adopt_preexisting = false;
                self.screen = FrontScreen::Menu;
                self.eligible.clear();
                self.source_request = false;
                self.source_target = None;
                out.extend(self.show_and_activate());
                self.front = FrontTarget::Launcher;
            }
            WindowIntent::GameEnded => {
                self.hidden_start = false;
                self.adopt_preexisting = false;
                self.eligible.clear();
                self.source_request = false;
                self.source_target = None;
                self.attention = false;
                self.attention_dismissed = false;
                out.extend(self.show_and_activate());
                self.front = FrontTarget::Launcher;
            }
            WindowIntent::ResumeGame => {
                self.hidden_start = false;
                self.adopt_preexisting = false;
                self.screen = FrontScreen::Playing;
                self.source_request = false;
                self.source_target = None;
                self.attention_dismissed = false;
                if let Some(id) = self.newest_non_launcher() {
                    self.eligible.insert(id);
                    out.push(WindowCommand::Activate(id));
                    self.front = FrontTarget::Window(id);
                }
            }
            WindowIntent::ShowSource => {
                self.hidden_start = false;
                self.adopt_preexisting = false;
                self.attention_dismissed = false;
                let newest = self.newest_non_launcher();
                if let Some(id) = newest {
                    self.eligible.insert(id);
                }
                if self.screen == FrontScreen::Opening {
                    self.source_request = true;
                    self.source_target = newest;
                } else if let Some(id) = newest {
                    self.source_request = false;
                    self.source_target = None;
                    out.push(WindowCommand::Activate(id));
                    self.front = FrontTarget::Window(id);
                } else {
                    self.source_request = true;
                    self.source_target = None;
                }
            }
            WindowIntent::LauncherFront => {
                self.hidden_start = false;
                self.adopt_preexisting = false;
                self.eligible.clear();
                self.source_request = false;
                self.source_target = None;
                self.attention_dismissed = self.attention;
                out.extend(self.show_and_activate());
                self.front = FrontTarget::Launcher;
            }
        }
    }

    /// Apply a flow session update together with any window intents produced
    /// by the same flow event, then recompute the one front target once.
    pub fn update(
        &mut self,
        screen: FrontScreen,
        attention: bool,
        intents: &[WindowIntent],
    ) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        self.apply_session(screen, attention);
        for intent in intents {
            self.apply_intent(*intent, &mut commands);
        }
        self.apply_desired(&mut commands);
        commands
    }

    pub fn intent(&mut self, intent: WindowIntent) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        self.apply_intent(intent, &mut commands);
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
                self.game_order.retain(|x| *x != id);
                self.appeared.retain(|x| *x != id);
                self.eligible.remove(&id);
                if self.source_target == Some(id) {
                    self.source_target = None;
                    self.source_request = false;
                }
                self.apply_desired(&mut commands);
            }
            WindowEvent::Toplevel {
                id,
                app_id,
                activated,
            } => {
                let app_id = clean_text(&app_id, MAX_APP_ID_BYTES);
                let app_is_launcher = is_launcher_app_id(&app_id);
                let known = self.toplevels.contains_key(&id);
                let was_own = self.own == Some(id);
                // Only the first launcher-app_id window is ours; any later
                // window claiming the same app_id is an ordinary window.
                let is_own = if was_own {
                    app_is_launcher
                } else {
                    self.own.is_none() && app_is_launcher && !known
                };
                if !known && !is_own {
                    self.appeared.push(id);
                    if self.adopt_preexisting
                        || (self.started
                            && self.session_known
                            && self.screen == FrontScreen::Playing)
                    {
                        self.eligible.insert(id);
                    }
                    if self.source_request && self.source_target.is_none() {
                        self.source_target = Some(id);
                    }
                }
                self.toplevels.insert(id, app_id.clone());
                if is_own {
                    if self.own != Some(id) {
                        self.own = Some(id);
                    }
                    if self.pending_own {
                        self.pending_own = false;
                        commands.push(WindowCommand::Activate(id));
                    }
                } else if was_own && !app_is_launcher {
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

                if self.started {
                    let target = self.desired_target();
                    if target != self.front {
                        self.emit_target(target, &mut commands);
                    } else {
                        // Keep the rule's front owner in front even when the
                        // compositor activates another window behind it.
                        match target {
                            FrontTarget::Launcher => {
                                if self.active != self.own {
                                    if let Some(own) = self.own {
                                        if activated && !is_own {
                                            commands.push(WindowCommand::Activate(own));
                                        }
                                    }
                                }
                            }
                            FrontTarget::Window(want) => {
                                if activated && id != want {
                                    commands.push(WindowCommand::Activate(want));
                                }
                            }
                        }
                    }
                }
            }
        }
        commands
    }

    /// True when a window that appeared after running (or was chosen) is
    /// eligible to own the front on the Playing screen.
    pub fn game_window_visible(&self) -> bool {
        self.screen == FrontScreen::Playing && self.newest_eligible().is_some()
    }

    pub fn view(&self) -> WindowView {
        let launcher_in_front = self.own.is_some() && self.active == self.own;
        let any_game_window = self.toplevels.keys().any(|id| self.own != Some(*id));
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
