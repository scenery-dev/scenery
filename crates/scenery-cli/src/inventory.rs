//! `scenery inventory [--json]`: a read-only, local-only listing of this
//! machine's skills, plugins and MCP servers, each with a basic check result.
//! Never bootstraps `AppState`, never touches the keychain, a state dir,
//! client configs or a LaunchAgent, and makes no network call. Works with no
//! runner, in free mode and with the full runner (`state.db`, when present,
//! is opened read-only by the collector).

use anyhow::{Context, Result};
use clap::Args;
use scenery_core::basic_check::CheckStatus;
use scenery_daemon::managed_paths::inventory::{collect, Inventory};
use std::collections::BTreeMap;
use std::path::PathBuf;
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

fn real_euid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        1
    }
}

pub fn run(args: InventoryArgs) -> Result<i32> {
    let home = dirs::home_dir().context("could not resolve the home directory")?;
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
    let state_db = scenery_core::state::AppState::resolve_root_dir()
        .ok()
        .map(|r| r.join("state.db").into_std_path_buf())
        .filter(|p| p.is_file());
    let inv = match collect(&env.home, state_db.as_deref(), env.now) {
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
        let (Some(worst), Some(f)) = (&it.check.worst, it.check.findings.first()) else {
            continue;
        };
        if first {
            s.push('\n');
            first = false;
        }
        let worst = serde_json::to_value(worst)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        s.push_str(&format!(
            "{}  {}  {}  {worst}: {}\n",
            it.client, it.kind, it.name, f.message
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
        };
        let s = summary(&inv).to_lowercase();
        assert!(!s.contains("clean") && !s.contains("safe"));
    }
}
