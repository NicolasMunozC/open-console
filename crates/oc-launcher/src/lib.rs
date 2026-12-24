//! Open Console launcher logic (no window toolkit).

pub mod client;
pub mod flow;
pub mod image;
pub mod pad;
pub mod runtime;
pub mod state;
mod wayland;
pub mod windows;
pub mod wire;

pub use flow::{ApiRequest, Effect, Flow, FlowEvent};
pub use runtime::{Launcher, LauncherConfig, PadSettings, WindowSettings};
pub use state::*;
pub use windows::{WindowCommand, WindowIntent, WindowView};
