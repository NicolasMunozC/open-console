//! Window policy and thin Wayland foreign-toplevel client.
//!
//! The policy is pure: events in, commands and a view out. Only the
//! launcher's own `app_id` is special; every other toplevel is a game/source
//! window, never decided by its name.

use crate::wire::clean_text;
use std::collections::HashMap;

pub const LAUNCHER_APP_ID: &str = "open-console-launcher";
pub const MAX_APP_ID_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowIntent {
    Start,
    MenuOpened,
    ResumeGame,
    GameEnded,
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

#[derive(Debug, Clone)]
struct Toplevel {
    app_id: String,
}

pub struct WindowPolicy {
    toplevels: HashMap<u64, Toplevel>,
    own: Option<u64>,
    active: Option<u64>,
    game_order: Vec<u64>,
    pending_own: bool,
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
            pending_own: false,
        }
    }

    pub fn handle(&mut self, event: WindowEvent) -> Vec<WindowCommand> {
        let mut commands = Vec::new();
        match event {
            WindowEvent::Ready | WindowEvent::Disconnected => {}
            WindowEvent::Closed { id } => {
                self.toplevels.remove(&id);
                if self.own == Some(id) {
                    self.own = None;
                    self.pending_own = false;
                }
                if self.active == Some(id) {
                    self.active = None;
                }
                self.game_order.retain(|x| *x != id);
            }
            WindowEvent::Toplevel {
                id,
                app_id,
                activated,
            } => {
                let app_id = clean_text(&app_id, MAX_APP_ID_BYTES);
                let is_launcher = is_launcher_app_id(&app_id);
                let was_launcher = self
                    .toplevels
                    .get(&id)
                    .map(|t| is_launcher_app_id(&t.app_id))
                    .unwrap_or(false);
                self.toplevels.insert(
                    id,
                    Toplevel {
                        app_id: app_id.clone(),
                    },
                );
                if is_launcher {
                    if self.own != Some(id) || !was_launcher {
                        self.own = Some(id);
                        if self.pending_own {
                            self.pending_own = false;
                            commands.push(WindowCommand::Activate(id));
                        }
                    }
                } else if self.own == Some(id) && was_launcher {
                    // The toplevel changed its app_id away from ours.
                    self.own = None;
                }
                if activated {
                    self.active = Some(id);
                    if !is_launcher {
                        self.game_order.retain(|x| *x != id);
                        self.game_order.push(id);
                    }
                } else if self.active == Some(id) {
                    self.active = None;
                }
            }
        }
        commands
    }

    pub fn intent(&mut self, intent: WindowIntent) -> Vec<WindowCommand> {
        match intent {
            WindowIntent::Start => {
                if self
                    .toplevels
                    .values()
                    .any(|t| !is_launcher_app_id(&t.app_id))
                {
                    // Restart-safe: an existing game or source window means
                    // the launcher stays hidden until asked for.
                    Vec::new()
                } else {
                    self.show_and_activate()
                }
            }
            WindowIntent::MenuOpened | WindowIntent::GameEnded => self.show_and_activate(),
            WindowIntent::ResumeGame => {
                let target = self.game_order.iter().rev().copied().find(|id| {
                    self.toplevels
                        .get(id)
                        .map(|t| !is_launcher_app_id(&t.app_id))
                        .unwrap_or(false)
                });
                target
                    .map(|id| vec![WindowCommand::Activate(id)])
                    .unwrap_or_default()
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

    pub fn view(&self) -> WindowView {
        let launcher_in_front = self.own.is_some() && self.active == self.own;
        let any_game_window = self
            .toplevels
            .values()
            .any(|t| !is_launcher_app_id(&t.app_id));
        let last_game = self.game_order.iter().rev().copied().find(|id| {
            self.toplevels
                .get(id)
                .map(|t| !is_launcher_app_id(&t.app_id))
                .unwrap_or(false)
        });
        WindowView {
            launcher_in_front,
            any_game_window,
            last_game,
        }
    }
}
