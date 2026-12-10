//! The free-mode skills the hand-over never takes, found for the discovery
//! report: skills installed from a linked GitHub repository (row `managed`
//! with a `market` record) and skills turned off (row `disabled`). They are
//! reported as tracked, never converted. Read-only: nothing here writes.

use super::record::market_of;
use crate::managed_paths::foreign::{TRACK_LINKED_REPO, TRACK_TURNED_OFF};
use rusqlite::Connection;
use scenery_core::local_state;
use std::path::{Path, PathBuf};

/// One free-mode skill to report as tracked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedFreeSkill {
    pub slug: String,
    /// Where its files are now: `~/.agents/skills/<slug>` for a linked-repo
    /// skill, `<data>/disabled/<slug>` (where free mode set it aside) for a
    /// turned-off one.
    pub path: PathBuf,
    /// `linked_repo` or `turned_off`.
    pub reason: &'static str,
    /// `owner/repo` and commit, for a linked-repo skill.
    pub source: Option<(String, String)>,
}

/// The skills to report as tracked. `data_root` is the folder holding
/// `state.db` (`None` for an in-memory database: turned-off skills are then
/// not findable). A missing table or a bad row gives nothing for that row.
pub fn tracked_free_mode_skills(
    conn: &Connection,
    data_root: Option<&Path>,
) -> Vec<TrackedFreeSkill> {
    let Some(agents) = crate::managed_paths::paths::agents_skills_dir() else {
        return Vec::new();
    };
    let Ok(rows) = local_state::list(conn) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| r.kind == "skill") {
        if scenery_core::safe_path::validate_single_component("skill name", &row.slug).is_err() {
            continue;
        }
        match row.state.as_str() {
            "managed" => {
                let Some(m) = market_of(row) else { continue };
                let expected = agents.join(&row.slug);
                if row.canonical_path.as_deref().map(Path::new) != Some(expected.as_path()) {
                    continue;
                }
                out.push(TrackedFreeSkill {
                    slug: row.slug.clone(),
                    path: expected,
                    reason: TRACK_LINKED_REPO,
                    source: Some((m.repo, m.commit)),
                });
            }
            "disabled" => {
                let Some(root) = data_root else { continue };
                out.push(TrackedFreeSkill {
                    slug: row.slug.clone(),
                    path: root.join("disabled").join(&row.slug),
                    reason: TRACK_TURNED_OFF,
                    source: market_of(row).map(|m| (m.repo, m.commit)),
                });
            }
            _ => {}
        }
    }
    out
}
