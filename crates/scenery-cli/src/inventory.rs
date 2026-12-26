//! `scenery inventory [--json]`: a read-only, local-only listing of this
//! machine's skills, plugins and MCP servers, each with a basic check result.
//! Never bootstraps `AppState`, never touches the keychain, a state dir,
//! client configs or a LaunchAgent, and makes no network call. Works with no
//! runner, in free mode and with the full runner (`state.db`, when present,
//! is opened read-only by the collector).

use crate::install::presence::{self, RunnerPresence};
use anyhow::{Context, Result};
use clap::Args;
use scenery_core::basic_check::CheckStatus;
use scenery_daemon::managed_paths::inventory::{collect_with_sync, Inventory};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

#[derive(Debug, Clone, Args)]
pub struct InventoryArgs {
    /// Print the full inventory as JSON.
    #[arg(long)]
    pub json: bool,
}

/// Injected environment, so tests need no real euid or clock.
pub(crate) struct InventoryEnv {
    pub euid: u32,
    pub home: PathBuf,
    pub now: OffsetDateTime,
}

pub(crate) fn real_euid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }
    // Windows: SYSTEM reads as root, so every "run as root" refusal also
    // refuses SYSTEM.
    #[cfg(not(unix))]
    {
        if scenery_core::platform::is_system_account() {
            0
        } else {
            1
        }
    }
}

pub fn run(args: InventoryArgs) -> Result<i32> {
    let home = scenery_core::home::home_dir().context("could not resolve the home directory")?;
    let env = InventoryEnv {
        euid: real_euid(),
        home,
        now: OffsetDateTime::now_utc(),
    };
    run_to(args, &env, &mut std::io::stdout())
}

pub(crate) fn run_to(
    args: InventoryArgs,
    env: &InventoryEnv,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if env.euid == 0 {
        eprintln!(
            "scenery inventory: refusing to run as root. Run it as the user whose \
             machine you want to inspect, not with sudo."
        );
        return Ok(2);
    }
    // Resolved only to learn whether state.db exists; nothing is created.
    let root = scenery_core::state::AppState::resolve_root_dir().ok();
    let state_db = root
        .as_ref()
        .map(|r| r.join("state.db").into_std_path_buf())
        .filter(|p| p.is_file());
    // A full runner (the same answer `status --json` gives) also reports each
    // item's sync state; free mode and no runner print exactly what they did.
    let full_runner = root.as_ref().is_some_and(|r| {
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        presence::detect_in_immutable(
            r.as_std_path(),
            &env.home,
            Path::new(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
            xdg.as_deref(),
        ) == RunnerPresence::FullRunner
    });
    let inv = match collect_with_sync(&env.home, state_db.as_deref(), env.now, full_runner) {
        Ok(inv) => inv,
        Err(e) => {
            eprintln!("scenery inventory: {e:#}");
            return Ok(1);
        }
    };
    if args.json {
        let text = serde_json::to_string_pretty(&inv)?;
        writeln!(out, "{text}")?;
    } else {
        write!(out, "{}", summary(&inv))?;
    }
    Ok(0)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Plain-text summary: counts per client, then items with findings, then how
/// many items could not be fully checked.
pub(crate) fn summary(inv: &Inventory) -> String {
    let mut counts: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    for it in &inv.items {
        let c = counts.entry(it.client.as_str()).or_default();
        match it.kind.as_str() {
            "skill" => c[0] += 1,
            "plugin" => c[1] += 1,
            _ => c[2] += 1,
        }
    }
    let mut s = String::new();
    for (client, [skills, plugins, mcp]) in &counts {
        s.push_str(&format!(
            "{client}: {}, {}, {}\n",
            plural(*skills, "skill", "skills"),
            plural(*plugins, "plugin", "plugins"),
            plural(*mcp, "MCP server", "MCP servers"),
        ));
    }
    if counts.is_empty() {
        s.push_str("No skills, plugins or MCP servers found.\n");
    }
    let mut first = true;
    for it in &inv.items {
        // The message shown is the first finding at the severity printed.
        let Some(worst) = &it.check.worst else {
            continue;
        };
        let Some(f) = it.check.findings.iter().find(|f| &f.severity == worst) else {
            continue;
        };
        if first {
            s.push('\n');
            first = false;
        }
        s.push_str(&format!(
            "{}  {}  {}  {}: {}\n",
            it.client,
            it.kind,
            it.name,
            worst.as_str(),
            f.message
        ));
    }
    let unchecked = inv
        .items
        .iter()
        .filter(|i| {
            matches!(
                i.check.status,
                CheckStatus::Incomplete | CheckStatus::NotChecked
            )
        })
        .count();
    if unchecked > 0 {
        s.push_str(&format!(
            "\n{} not fully checked.\n",
            plural(unchecked, "item was", "items were")
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use scenery_core::basic_check::{CheckResult, CheckSeverity, Finding};
    use scenery_daemon::managed_paths::inventory::InventoryItem;

    fn env(euid: u32) -> InventoryEnv {
        InventoryEnv {
            euid,
            home: std::env::temp_dir().join("scenery-inventory-no-such-home"),
            now: OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn refuses_as_root_and_prints_nothing() {
        let mut out = Vec::new();
        let code = run_to(InventoryArgs { json: true }, &env(0), &mut out).unwrap();
        assert_eq!(code, 2);
        assert!(out.is_empty());
    }

    #[test]
    fn summary_of_empty_inventory_avoids_forbidden_words() {
        let inv = Inventory {
            schema: 1,
            runner_version: "x".into(),
            scanned_at: "t".into(),
            items: vec![],
            sync_unavailable: false,
        };
        let s = summary(&inv).to_lowercase();
        assert!(!s.contains("clean") && !s.contains("safe"));
    }

    fn item(name: &str, status: CheckStatus, findings: Vec<Finding>) -> InventoryItem {
        let worst = findings.iter().map(|f| f.severity.clone()).max();
        InventoryItem {
            id: format!("skill:shared:{name}"),
            kind: "skill".into(),
            client: "shared".into(),
            name: name.into(),
            path: format!("~/.agents/skills/{name}"),
            content_hash: None,
            state: "unmanaged".into(),
            enabled: None,
            marketplace: None,
            protected: false,
            paid_only: false,
            check: CheckResult {
                ruleset_version: "1".into(),
                status,
                worst,
                findings,
                files_checked: 1,
                files_skipped: 0,
            },
            source: None,
            clients: Vec::new(),
            parts: None,
            sync: None,
            removable: None,
            stored_path: None,
            portal_id: None,
        }
    }

    fn finding(sev: CheckSeverity, msg: &str, loc: &str) -> Finding {
        Finding {
            rule_id: "r".into(),
            severity: sev,
            message: msg.into(),
            location: loc.into(),
            remediation: "fix it".into(),
        }
    }

    fn inv(items: Vec<InventoryItem>) -> Inventory {
        Inventory {
            schema: 1,
            runner_version: "x".into(),
            scanned_at: "t".into(),
            items,
            sync_unavailable: false,
        }
    }

    #[test]
    fn summary_pairs_the_worst_severity_with_its_own_message() {
        let it = item(
            "s",
            CheckStatus::Findings,
            vec![
                finding(CheckSeverity::High, "high message", "a.md:1"),
                finding(CheckSeverity::Critical, "critical message", "b.sh:1"),
            ],
        );
        let s = summary(&inv(vec![it]));
        assert!(s.contains("critical: critical message"), "{s}");
        assert!(!s.contains("high message"), "{s}");
    }

    #[test]
    fn summary_counts_items_not_fully_checked() {
        let items = vec![
            item("a", CheckStatus::Incomplete, vec![]),
            item("b", CheckStatus::NotChecked, vec![]),
            item("c", CheckStatus::NoKnownIndicators, vec![]),
        ];
        let s = summary(&inv(items));
        assert!(s.contains("2 items were not fully checked."), "{s}");
        let one = summary(&inv(vec![item("a", CheckStatus::Incomplete, vec![])]));
        assert!(one.contains("1 item was not fully checked."), "{one}");
    }
}
