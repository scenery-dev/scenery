//! Per-client plans for installing one plugin. A planner reads files and
//! writes nothing; the installers (later tasks) act on the same shapes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use scenery_core::basic_check::CheckResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::plugin::{AlsoRuns, HookPart, McpPart, PluginDescription};
use crate::managed_paths::local::MarketProvenance;

pub mod claude;
#[cfg(test)]
pub(crate) mod proof_fixture;
mod skills_only;

pub use claude::ClaudeNativePlanner;
pub use skills_only::SkillsOnlyPlanner;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientId {
    ClaudeCode,
    Codex,
    Cursor,
    GeminiCli,
    Antigravity,
    VsCode,
    Windsurf,
    Pi,
}

impl ClientId {
    pub const ALL: [ClientId; 8] = [
        ClientId::ClaudeCode,
        ClientId::Codex,
        ClientId::Cursor,
        ClientId::GeminiCli,
        ClientId::Antigravity,
        ClientId::VsCode,
        ClientId::Windsurf,
        ClientId::Pi,
    ];

    /// The folder whose existence means the client is on this Mac. These are
    /// the paths `mcp setup` detection and skill discovery already use.
    pub fn config_dir(self, home: &Path) -> PathBuf {
        match self {
            ClientId::ClaudeCode => home.join(".claude"),
            ClientId::Codex => home.join(".codex"),
            ClientId::Cursor => home.join(".cursor"),
            ClientId::GeminiCli => home.join(".gemini"),
            ClientId::Antigravity => home.join(".gemini").join("config"),
            ClientId::VsCode => {
                if cfg!(target_os = "macos") {
                    home.join("Library")
                        .join("Application Support")
                        .join("Code")
                        .join("User")
                } else {
                    home.join(".config").join("Code").join("User")
                }
            }
            ClientId::Windsurf => home.join(".codeium").join("windsurf"),
            ClientId::Pi => home.join(".pi").join("agent"),
        }
    }

    /// Is the client on this Mac? Antigravity also counts its older
    /// `~/.gemini/antigravity` folder.
    pub fn is_present(self, home: &Path) -> bool {
        self.config_dir(home).exists()
            || (self == ClientId::Antigravity && home.join(".gemini").join("antigravity").exists())
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Native,
    Parts,
    SkillsOnly,
    None,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Summary {
    Everything,
    SomeParts,
    SkillsOnly,
    NothingYet,
    NotOnThisMac,
    Blocked,
    Installed,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Skill,
    Command,
    Agent,
    Hook,
    McpServer,
    LspServer,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum PartDelivery {
    Native,
    SharedFolder,
    Translated,
    Skipped,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    NotYet,
    InstalledAlone,
    NoClientSupport,
    ClientAbsent,
    Blocked,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct PartPlan {
    pub kind: PartKind,
    pub name: String,
    pub delivery: PartDelivery,
    pub reason: Option<SkipReason>,
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Blocked {
    /// installed_by_claude_code | name_in_use | settings_unusable
    pub reason: String,
    pub message: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ClientPlan {
    pub client: ClientId,
    pub present: bool,
    pub delivery: Delivery,
    pub summary: Summary,
    pub parts: Vec<PartPlan>,
    pub runs_hooks: Vec<HookPart>,
    pub starts_mcp: Vec<McpPart>,
    /// Language servers Claude Code starts (native Claude Code only).
    pub starts_lsp: Vec<McpPart>,
    /// Other code the plugin runs or settings it changes (native Claude Code
    /// only): `bin/` programs, monitors, workflows, output styles, hook
    /// modules, MCP bundles, frontmatter hooks.
    pub also_runs: Vec<AlsoRuns>,
    pub blocked: Option<Blocked>,
    pub installed: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct PluginPlan {
    pub item_id: String,
    pub name: String,
    pub version: String,
    pub repo: String,
    pub commit: String,
    pub content_hash: String,
    pub check: CheckResult,
    /// In `ClientId::ALL` order.
    pub clients: Vec<ClientPlan>,
}

pub struct PlanCtx<'a> {
    pub home: &'a Path,
    /// Skill names installed alone.
    pub shared_taken: &'a BTreeSet<String>,
    /// Marketplace names Scenery created (its records own them).
    pub owned_marketplaces: &'a BTreeSet<String>,
    pub installed: Option<&'a MarketPluginRecord>,
}

/// Pure: reads files, writes nothing.
pub trait ClientPlanner {
    fn client(&self) -> ClientId;
    fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan;
}

/// Claude Code natively, the others by what they can take.
pub fn planners() -> Vec<Box<dyn ClientPlanner>> {
    vec![
        Box::new(ClaudeNativePlanner),
        Box::new(SkillsOnlyPlanner::new(ClientId::Codex)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Cursor)),
        Box::new(SkillsOnlyPlanner::new(ClientId::GeminiCli)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Antigravity)),
        Box::new(SkillsOnlyPlanner::new(ClientId::VsCode)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Windsurf)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Pi)),
    ]
}

pub fn plan_plugin(
    desc: &PluginDescription,
    content_hash: &str,
    check: CheckResult,
    ctx: &PlanCtx,
) -> PluginPlan {
    PluginPlan {
        item_id: desc.item_id.clone(),
        name: desc.name.clone(),
        version: desc.version.clone(),
        repo: desc.repo.clone(),
        commit: desc.commit.clone(),
        content_hash: content_hash.to_string(),
        check,
        clients: planners().iter().map(|p| p.plan(desc, ctx)).collect(),
    }
}

pub(crate) fn has_record(ctx: &PlanCtx, client: ClientId) -> bool {
    ctx.installed
        .is_some_and(|r| r.clients.iter().any(|c| c.client == client))
}

/// Every part of the plugin as a plan entry with one delivery (skills
/// excluded when `skills` is false).
pub(crate) fn all_parts(
    desc: &PluginDescription,
    delivery: PartDelivery,
    reason: Option<SkipReason>,
) -> Vec<PartPlan> {
    let mk = |kind, name: &str| PartPlan {
        kind,
        name: name.to_string(),
        delivery,
        reason,
        note: None,
    };
    let mut v = Vec::new();
    v.extend(desc.skills.iter().map(|s| mk(PartKind::Skill, &s.name)));
    v.extend(desc.commands.iter().map(|n| mk(PartKind::Command, n)));
    v.extend(desc.agents.iter().map(|n| mk(PartKind::Agent, n)));
    v.extend(desc.hooks.iter().map(|h| mk(PartKind::Hook, &h.event)));
    v.extend(
        desc.mcp_servers
            .iter()
            .map(|m| mk(PartKind::McpServer, &m.name)),
    );
    v.extend(
        desc.lsp_servers
            .iter()
            .map(|m| mk(PartKind::LspServer, &m.name)),
    );
    v
}

pub(crate) fn absent_plan(client: ClientId, desc: &PluginDescription) -> ClientPlan {
    ClientPlan {
        client,
        present: false,
        delivery: Delivery::None,
        summary: Summary::NotOnThisMac,
        parts: all_parts(desc, PartDelivery::Skipped, Some(SkipReason::ClientAbsent)),
        runs_hooks: Vec::new(),
        starts_mcp: Vec::new(),
        starts_lsp: Vec::new(),
        also_runs: Vec::new(),
        blocked: None,
        installed: false,
    }
}

/// What a client keeps on disk for a plugin install: a file written, a
/// config edit made. Shared by every installer.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WrittenPath {
    /// Absolute.
    pub path: String,
    /// "file" | "dir"
    pub kind: String,
    /// sha256, or the tree hash at write time.
    pub hash: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    InsertMember {
        path: Vec<String>,
        value: Value,
        created_parents: usize,
    },
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ConfigEdit {
    /// Absolute.
    pub file: String,
    pub created_file: bool,
    pub op: EditOp,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct NativeInstall {
    pub marketplace: String,
    /// `<name>@<marketplace>`
    pub key: String,
    pub version: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ClientRecord {
    pub client: ClientId,
    pub delivery: Delivery,
    /// "installed" | "partial"
    pub status: String,
    pub enabled: bool,
    pub files: Vec<WrittenPath>,
    pub edits: Vec<ConfigEdit>,
    pub skipped: Vec<PartPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeInstall>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MarketPluginRecord {
    /// `content_hash` is the plugin hash.
    pub provenance: MarketProvenance,
    pub name: String,
    pub version: String,
    pub marketplace: String,
    /// Slugs.
    pub shared_skills: Vec<String>,
    pub clients: Vec<ClientRecord>,
    /// What a command still in flight is placing. Recovery undoes exactly
    /// this (everything, for a fresh install whose row is still `pending`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adding: Option<Adding>,
    /// What the plugin holds, as the inventory lists it (names and counts
    /// only, never a command line or an environment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<PluginParts>,
    /// The fingerprint of every live tree the plugin is loaded from (Claude
    /// Code's cache and each part skill folder) as of the last install or
    /// update: what the inventory compares to tell an edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_fingerprint: Option<String>,
}

/// The parts of a plugin by name.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct PluginParts {
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
    /// Hook events.
    pub hooks: usize,
    pub mcp_servers: Vec<String>,
    /// Language servers; omitted when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lsp_servers: Vec<String>,
}

impl PluginParts {
    pub fn of(desc: &PluginDescription) -> Self {
        Self {
            skills: desc.skills.iter().map(|s| s.name.clone()).collect(),
            commands: desc.commands.clone(),
            agents: desc.agents.clone(),
            hooks: desc.hooks.len(),
            mcp_servers: desc.mcp_servers.iter().map(|m| m.name.clone()).collect(),
            lsp_servers: desc.lsp_servers.iter().map(|m| m.name.clone()).collect(),
        }
    }
}

/// The clients and shared skills one install is placing right now.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct Adding {
    pub clients: Vec<ClientId>,
    /// Slugs.
    pub skills: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct MarketplaceRecord {
    pub name: String,
    pub repo: String,
    pub dir: String,
    pub files: Vec<WrittenPath>,
    pub edits: Vec<ConfigEdit>,
}

/// What Scenery itself created in one home, kept once per home (not per
/// plugin) so the fact survives removal of the item that first created it:
/// when an item is removed, a folder, file or JSON parent goes only if it is
/// in the ledger AND it is now empty. Paths are absolute strings.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Eq, Debug)]
pub struct CreatedLedger {
    /// Folders Scenery made.
    pub dirs: BTreeSet<String>,
    /// Files that did not exist; deleted once they are `{}` again.
    pub files: BTreeSet<String>,
    /// Files that were blank: their original bytes, written back once the
    /// file is `{}` again.
    pub blanks: BTreeMap<String, Vec<u8>>,
    /// `(file, path)` of JSON objects Scenery made inside a file.
    pub members: BTreeSet<(String, Vec<String>)>,
    /// Registry files where Scenery added `"version"`.
    pub seeded_version: BTreeSet<String>,
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod plan_tests;
