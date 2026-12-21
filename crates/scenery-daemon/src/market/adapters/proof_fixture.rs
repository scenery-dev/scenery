//! The repo the Claude Code proof installs (and Task 4's tests reuse): two
//! plugins, one in its own folder, one narrowed from the repo root.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use crate::market::catalog::build_catalog;
use crate::market::input::RepoRef;
use crate::market::plugin::{describe, PluginDescription};
use crate::market::store::StoredSource;

pub const OWNER: &str = "scenery-proof";
pub const REPO: &str = "proof-repo";
/// `marketplace_name("scenery-proof/proof-repo")` (a test pins it).
pub const MARKETPLACE: &str = "scn-scenery-proof-proof-repo-25d097a313b3";

fn put(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// Build the proof repo in `snapshot` (an existing, empty folder).
pub fn write(snapshot: &Path) {
    put(
        snapshot,
        ".claude-plugin/marketplace.json",
        r#"{"name":"proof-repo","owner":{"name":"Scenery proof"},"plugins":[
  {"name":"scn-proof","source":"./plugins/scn-proof","description":"Proof plugin with every part"},
  {"name":"scn-proof-root","source":"./","strict":false,"description":"Proof plugin taken from the repo root","skills":["./skills/root-skill"]}]}"#,
    );
    let p = "plugins/scn-proof";
    put(
        snapshot,
        &format!("{p}/.claude-plugin/plugin.json"),
        r#"{"name":"scn-proof","version":"1.0.0","description":"Proof plugin with every part"}"#,
    );
    put(
        snapshot,
        &format!("{p}/skills/proof-skill/SKILL.md"),
        "---\nname: proof-skill\ndescription: A proof skill.\n---\n\nSay proof.\n",
    );
    put(
        snapshot,
        &format!("{p}/commands/proof-cmd.md"),
        "---\ndescription: A proof command\nallowed-tools: Read, Grep\n---\n\nSay proof to $ARGUMENTS.\n",
    );
    put(
        snapshot,
        &format!("{p}/agents/proof-agent.md"),
        "---\nname: proof-agent\ndescription: A proof agent\ntools: Read, Grep\n---\n\nYou are a proof agent.\n",
    );
    put(
        snapshot,
        &format!("{p}/hooks/hooks.json"),
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"\"${CLAUDE_PLUGIN_ROOT}/hooks/start.sh\""}]}],"PreToolUse":[{"matcher":"Read|Bash","hooks":[{"type":"command","command":"\"${CLAUDE_PLUGIN_ROOT}/hooks/check.sh\""}]}]}}"#,
    );
    put(
        snapshot,
        &format!("{p}/.mcp.json"),
        r#"{"mcpServers":{"proof-mcp":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/srv.js"],"env":{"TOKEN":"${TOKEN}"}}}}"#,
    );
    put(
        snapshot,
        "skills/root-skill/SKILL.md",
        "---\nname: root-skill\ndescription: A listed root skill.\n---\n\nSay root.\n",
    );
    put(
        snapshot,
        "skills/not-listed/SKILL.md",
        "---\nname: not-listed\ndescription: A skill the root plugin does not list.\n---\n\nSay no.\n",
    );
}

/// The catalog of `snapshot` as repo `owner/repo`.
pub fn source_in(snapshot: &Path, owner: &str, repo: &str) -> StoredSource {
    let (o, r) = (owner, repo);
    let repo = RepoRef {
        owner: o.into(),
        repo: r.into(),
    };
    let c = build_catalog(&repo, snapshot, &[]);
    StoredSource {
        id: format!("{o}/{r}"),
        url: format!("https://github.com/{o}/{r}"),
        commit: "proofcommit".into(),
        fetched_at: "t".into(),
        truncated: false,
        skills_found: c.skills_found,
        plugins_found: c.plugins_found,
        warnings: c.warnings,
        items: c.items,
    }
}

/// The description of plugin `name`, always through `describe`.
pub fn describe_plugin(snapshot: &Path, name: &str) -> PluginDescription {
    describe_plugin_in(snapshot, OWNER, REPO, name)
}

/// The description of plugin `name` of repo `owner/repo`.
pub fn describe_plugin_in(
    snapshot: &Path,
    owner: &str,
    repo: &str,
    name: &str,
) -> PluginDescription {
    let s = source_in(snapshot, owner, repo);
    let item = s
        .items
        .iter()
        .find(|i| i.kind == "plugin" && i.name == name)
        .unwrap();
    describe(snapshot, &s, item).unwrap()
}
