//! The Scenery supervisor for Windows (`scenery-agent.exe`).
//!
//! This crate holds the tray icon's pure model and controller: which state
//! the runner is in, what the menu shows, the words the user sees, the text
//! copied for support, and what each event leads to. It has no platform
//! code, so it builds and is tested everywhere.

mod child;
pub mod controller;
pub mod copy;
pub mod model;
pub mod runner;
pub mod support;

pub use controller::{Controller, Effect, Event};
pub use model::{
    menu_for, needs_attention, state_of, tooltip, Action, Busy, DaemonSeen, MenuItem, Status,
    TrayState,
};
pub use support::{check_dialog_text, support_text, Check, Doctor};
