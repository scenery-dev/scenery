//! Mask local user names in anything the runner uploads.
//!
//! One shared helper for every upload boundary (audit events, discovery
//! batches, drift reports, the runnerless scan). Values kept in `state.db`
//! stay absolute; only the copy that leaves the machine is masked.
//!
//! Pure functions, no I/O beyond reading the home directory.

use crate::crash_redact::collapse_user_paths;
use std::path::Path;

/// True when `c` may follow a home prefix without it being a longer name
/// (`/home/alice2` must not match `/home/alice`).
fn ends_component(next: Option<char>) -> bool {
    matches!(next, None | Some('/') | Some('\\'))
        || next.is_some_and(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'))
}

fn replace_home(text: &str, home: &str) -> String {
    if home.len() <= 1 || !text.contains(home) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(home) {
        let after = &rest[idx + home.len()..];
        out.push_str(&rest[..idx]);
        if ends_component(after.chars().next()) {
            out.push('~');
        } else {
            out.push_str(home);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Replace `home` and any `/Users/<x>`, `/home/<x>`, `C:\Users\<x>` prefix in
/// `text` with `~`. Text without a user path is returned unchanged.
pub fn mask_user_paths_in(text: &str, home: Option<&Path>) -> String {
    let home_str = home.map(|h| h.to_string_lossy().to_string());
    let once = match home_str.as_deref() {
        Some(h) => replace_home(text, h),
        None => text.to_string(),
    };
    collapse_user_paths(&once)
}

/// [`mask_user_paths_in`] with the current user's home directory.
pub fn mask_user_paths(text: &str) -> String {
    mask_user_paths_in(text, crate::home::home_dir().as_deref())
}

/// Mask every string inside `value` (keys are left alone).
pub fn mask_json(value: &mut serde_json::Value) {
    let home = crate::home::home_dir();
    mask_json_in(value, home.as_deref());
}

pub fn mask_json_in(value: &mut serde_json::Value, home: Option<&Path>) {
    match value {
        serde_json::Value::String(s) => {
            let masked = mask_user_paths_in(s, home);
            if masked != *s {
                *s = masked;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                mask_json_in(item, home);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                mask_json_in(v, home);
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

#[cfg(test)]
#[path = "path_mask_tests.rs"]
mod tests;
