//! Window policy and thin Wayland foreign-toplevel client.
//!
//! The policy is pure: events in, commands and a view out. Only the
//! launcher's own `app_id` is special; every other toplevel is a game/source
//! window, never decided by its name.
//!
//! T6f: while a game opens the launcher keeps the front even when a source
//! window appears; it gives way when the game's own window appears after the
//! game is running, when the source needs an answer (`attention`), or when
//! the player asks to see (`ShowSource`). The pad chord (`LauncherFront`)
//! brings the launcher back.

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
}

pub fn is_launcher_app_id(app_id: &str) -> bool {
    app_id == LAUNCHER_APP_ID
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontPhase {
    None,
    Opening,
    Running,
    Closing,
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
    pre_launch: HashSet<u64>,
    pending_own: bool,
    started: bool,
    phase: FrontPhase,
    attention: bool,
    menu_open: bool,
    post_running: HashSet<u64>,
    show_source_manual: bool,
    force_launcher: bool,
    hidden_start: bool,
    session_known: bool,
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
            pre_launch: HashSet::new(),
            pending_own: false,
            started: false,
            phase: FrontPhase::None,
            attention: false,
            menu_open: false,
            post_running: HashSet::new(),
            show_source_manual: false,
            force_launcher: false,
            hidden_start: false,
            session_known: false,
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

    fn source_window(&self) -> Option<u64> {
        self.game_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.non_launcher(*id))
            .or_else(|| {
                self.appeared
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| self.non_launcher(*id))
            })
    }

    fn game_window(&self) -> Option<u64> {
        self.game_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.post_running.contains(id) && self.non_launcher(*id))
            .or_else(|| {
                self.appeared
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| self.post_running.contains(id) && self.non_launcher(*id))
            })
    }

    fn desired_target(&self) -> FrontTarget {
        if self.hidden_start {
            return self
                .open_non_launcher()
                .last()
                .map(|id| FrontTarget::Window(*id))
                .unwrap_or(FrontTarget::Launcher);
        }
        if self.force_launcher || self.menu_open {
            return FrontTarget::Launcher;
        }
        if self.attention || self.show_source_manual {
            if let Some(id) = self.source_window() {
                return FrontTarget::Window(id);
            }
            return FrontTarget::Launcher;
        }
        if self.phase == FrontPhase::Running {
            if let Some(id) = self.game_window() {
                return FrontTarget::Window(id);
            }
        }
        FrontTarget::Launcher
    }

    /// True while the launcher owns the front for the pad, even before the
    /// compositor confirms the activation event.
    pub fn launcher_should_be_front(&self) -> bool {
        self.desired_target() == FrontTarget::Launcher
    }

    fn emit_target(&mut self, target: FrontTarget, out: &mut Vec<WindowCommand>, force: bool) {
        if target == self.front && !force {
            return;
        }
        self.front = target;
        match target {
            FrontTarget::Launcher => match self.own {
                Some(id) => {
                    out.push(WindowCommand::Activate(id));
                }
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

    fn apply_desired(&mut self, out: &mut Vec<WindowCommand>, force: bool) {
        if !self.started {
            self.front = self.desired_target();
            return;
        }
        let target = self.desired_target();
        if target != self.front || force {
            self.emit_target(target, out, force);
        } else if let FrontTarget::Launcher = target {
            if self.own.is_none() && self.pending_own && force {
                out.push(WindowCommand::ShowLauncher);
            }
        }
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
                self.post_running.remove(&id);
                if self.started {
                    let target = self.desired_target();
                    if target != self.front {
                        self.emit_target(target, &mut commands, false);
                    } else if self.own.is_none()
                        && self.pending_own
                        && matches!(target, FrontTarget::Launcher)
                    {
                        // keep waiting for our toplevel
                    }
                }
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
                    if self.phase == FrontPhase::Running && self.started {
                        self.post_running.insert(id);
                        // A window that appears after the game is running
                        // takes the front even if the player had explicitly
                        // brought the launcher back while it was opening.
                        self.force_launcher = false;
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
                        self.emit_target(target, &mut commands, false);
                    } else {
                        // Keep the policy's front owner in front, even when the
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

    pub fn intent(&mut self, intent: WindowIntent) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        match intent {
            WindowIntent::Start => {
                self.started = true;
                if self.session_known {
                    if self.phase == FrontPhase::Running && self.post_running.is_empty() {
                        self.post_running = self.open_non_launcher().into_iter().collect();
                    }
                    let target = self.desired_target();
                    self.front = target;
                    if matches!(target, FrontTarget::Launcher) {
                        commands.extend(self.show_and_activate());
                    }
                } else if self.open_non_launcher().is_empty() {
                    self.front = FrontTarget::Launcher;
                    commands.extend(self.show_and_activate());
                } else {
                    // Restart-safe until the session snapshot says who owns
                    // the front: an existing window keeps the launcher hidden.
                    self.hidden_start = true;
                    self.front = self
                        .open_non_launcher()
                        .last()
                        .map(|id| FrontTarget::Window(*id))
                        .unwrap_or(FrontTarget::Launcher);
                }
            }
            WindowIntent::MenuOpened => {
                self.hidden_start = false;
                self.menu_open = true;
                self.force_launcher = false;
                commands.extend(self.show_and_activate());
                self.front = FrontTarget::Launcher;
            }
            WindowIntent::GameEnded => {
                self.hidden_start = false;
                self.menu_open = false;
                self.phase = FrontPhase::None;
                self.attention = false;
                self.show_source_manual = false;
                self.force_launcher = false;
                self.post_running.clear();
                self.pre_launch.clear();
                commands.extend(self.show_and_activate());
                self.front = FrontTarget::Launcher;
            }
            WindowIntent::ResumeGame => {
                self.hidden_start = false;
                self.menu_open = false;
                self.force_launcher = false;
                // Resuming always shows the newest window that is not the
                // launcher's, if any, even if it appeared before "running".
                let target = match self.source_window() {
                    Some(id) => FrontTarget::Window(id),
                    None => FrontTarget::Launcher,
                };
                if let FrontTarget::Window(id) = target {
                    commands.push(WindowCommand::Activate(id));
                }
                self.front = target;
            }
            WindowIntent::ShowSource => {
                self.hidden_start = false;
                self.show_source_manual = true;
                self.force_launcher = false;
                self.apply_desired(&mut commands, true);
            }
            WindowIntent::LauncherFront => {
                self.hidden_start = false;
                self.force_launcher = true;
                self.front = FrontTarget::Launcher;
                match self.own {
                    Some(id) => commands.push(WindowCommand::Activate(id)),
                    None => {
                        self.pending_own = true;
                        commands.push(WindowCommand::ShowLauncher);
                    }
                }
            }
        }
        commands
    }

    fn show_and_activate(&mut self) -> Vec<WindowCommand> {
        if let Some(own) = self.own {
            vec![WindowCommand::Activate(own)]
        } else {
            self.pending_own = true;
            vec![WindowCommand::ShowLauncher]
        }
    }

    /// Keep the window policy aligned with the session state from every
    /// snapshot: while a game opens (or is shown without a window) the
    /// launcher owns the front; once the game is running only a window that
    /// appears after that point takes it over; attention and the player's
    /// ShowSource let the source window in front.
    pub fn set_session(
        &mut self,
        phase: FrontPhase,
        attention: bool,
        menu_open: bool,
    ) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        self.session_known = true;
        self.hidden_start = false;
        if attention != self.attention {
            self.force_launcher = false;
            self.show_source_manual = false;
            self.attention = attention;
        }
        if phase != self.phase {
            let previous = self.phase;
            let keep_launcher_front = previous == FrontPhase::Opening
                && phase == FrontPhase::Running
                && self.force_launcher;
            if phase == FrontPhase::Opening && previous != FrontPhase::Opening {
                // Baseline for "appeared since this launch was requested":
                // windows already open before the launch are not shown by
                // themselves when the game becomes running.
                self.pre_launch = self.open_non_launcher().into_iter().collect();
            }
            match (previous, phase) {
                (FrontPhase::Opening, FrontPhase::Running) => {
                    let baseline = std::mem::take(&mut self.pre_launch);
                    self.post_running = self
                        .open_non_launcher()
                        .into_iter()
                        .filter(|id| !baseline.contains(id))
                        .collect();
                }
                (_, FrontPhase::Running) => {
                    self.pre_launch.clear();
                    self.post_running = self.open_non_launcher().into_iter().collect();
                }
                _ => {
                    self.post_running.clear();
                    if phase != FrontPhase::Opening {
                        self.pre_launch.clear();
                    }
                }
            }
            if phase != FrontPhase::Opening {
                self.show_source_manual = false;
            }
            self.force_launcher = keep_launcher_front;
            self.phase = phase;
        }
        if menu_open != self.menu_open {
            self.menu_open = menu_open;
            if menu_open {
                self.force_launcher = false;
            }
        }
        self.apply_desired(&mut commands, false);
        commands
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
        }
    }
}
