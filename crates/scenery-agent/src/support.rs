//! The "Run a check" dialog text and the "Copy for support" text, as pure
//! functions of `scenery doctor --json`.

use serde::Deserialize;

use crate::copy;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Check {
    pub id: String,
    pub status: String,
    pub detail: String,
}

/// The fields of `scenery doctor --json` the tray reads. Unknown fields are
/// ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Doctor {
    pub runner_version: String,
    pub registry: Option<String>,
    pub checks: Vec<Check>,
}

/// One line per failed check, then one per warning, each its `detail`;
/// "Everything looks fine." when there are none.
pub fn check_dialog_text(d: &Doctor) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for wanted in ["fail", "warn"] {
        for check in &d.checks {
            if check.status == wanted {
                lines.push(check.detail.as_str());
            }
        }
    }
    if lines.is_empty() {
        return copy::CHECK_ALL_OK.to_string();
    }
    lines.join("\n")
}

/// The runner version, the server, then every check. Nothing else is added:
/// the runner owns what a check's `detail` may contain, and it carries no
/// token.
pub fn support_text(d: &Doctor) -> String {
    let server = d.registry.as_deref().unwrap_or("not set");
    let mut lines = vec![
        format!("Scenery {}", d.runner_version),
        format!("Server: {server}"),
    ];
    for check in &d.checks {
        lines.push(format!("[{}] {}: {}", check.status, check.id, check.detail));
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "support_tests.rs"]
mod support_tests;
