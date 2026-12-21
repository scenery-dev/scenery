//! The Scenery supervisor for Windows (`scenery-agent.exe`).
//!
//! This crate holds the tray icon's pure model: which state the runner is
//! in, what the menu shows, the words the user sees and the text copied for
//! support. It has no platform code, so it builds and is tested everywhere.

pub mod copy;
pub mod model;
pub mod support;

pub use model::{
    menu_for, needs_attention, state_of, tooltip, Action, Busy, DaemonSeen, MenuItem, Status,
    TrayState,
};
pub use support::{check_dialog_text, support_text, Check, Doctor};
