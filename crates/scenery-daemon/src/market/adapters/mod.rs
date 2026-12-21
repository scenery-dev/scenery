//! Per-client plans for installing one plugin. A planner reads files and
//! writes nothing; the installers (later tasks) act on the same shapes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use scenery_core::basic_check::CheckResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::plugin::{AlsoRuns, FilePart, HookPart, McpPart, PluginDescription};
use crate::managed_paths::local::MarketProvenance;

pub mod claude;
pub mod codex;
pub mod config_parts;
pub mod cursor;
pub mod gemini;
pub mod parts;
#[cfg(test)]
pub(crate) mod proof_fixture;
mod skills_only;
pub mod translate;

pub use claude::ClaudeNativePlanner;
pub use parts::{PartsClient, PartsPlanner};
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
    /// An entry in the client's config file (MCP server, hook).
    Config,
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
    /// A file or folder of that name is already there; Scenery never replaces it.
    NameTaken,
    InvalidName,
    /// A command whose source already holds Gemini's `!{` or `@{` (the note
    /// names which): written, it would run a shell or embed a file the
    /// author never meant.
    GeminiSyntax,
    /// A command or agent whose tools the client has no equivalent for.
    NoMappedTools,
    /// The source file could not be read (missing, a link, too big, not text).
    Unreadable,
    /// The client's config file cannot be edited safely (the note says why).
    ConfigUnusable,
    /// A client setting turns the feature off or already covers it.
    ClientSettings,
    /// A variable the client cannot give the entry (the note names it).
    Variables,
    /// The plugin ships no hook file in this client's format.
    NoHookFile,
    /// The plugin's own file for this client says it has none here.
    NotForThisClient,
    /// A relative path in a command that would not resolve from the client.
    RelativePath,
}

/// Something a translation could not carry over. `code` is a fixed word.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Loss {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct PartPlan {
    pub kind: PartKind,
    pub name: String,
    pub delivery: PartDelivery,
    pub reason: Option<SkipReason>,
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub losses: Vec<Loss>,
    /// `~`-masked target of a translated part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The server's name in this client (config parts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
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
    /// The plugin tree (snapshot folder or staging) the translations read.
    /// `None`: they cannot be read, so translated parts are skipped unreadable.
    pub source: Option<&'a Path>,
    /// The real path of Scenery's copy of the plugin (what `${CLAUDE_PLUGIN_ROOT}`
    /// points at in config entries). `None`: `/plugin-store/...`, for callers
    /// that do not care.
    pub store_root: Option<&'a Path>,
    /// `(config file, entry name)` that records of OTHER market plugins own
    /// (turned-off entries included): a name taken by another Scenery plugin.
    pub other_config: &'a [(PathBuf, String)],
}

/// Pure: reads files, writes nothing.
pub trait ClientPlanner {
    fn client(&self) -> ClientId;
    fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan;
}

#[cfg(test)]
thread_local! {
    /// Test-only: extra parts clients (by client), registered per test thread.
    pub(crate) static TEST_PARTS: std::cell::RefCell<Vec<(ClientId, &'static dyn PartsClient)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Claude Code natively, the others by what they can take.
pub fn planners() -> Vec<Box<dyn ClientPlanner>> {
    #[allow(unused_mut)]
    let mut v: Vec<Box<dyn ClientPlanner>> = vec![
        Box::new(ClaudeNativePlanner),
        Box::new(PartsPlanner(&codex::CODEX)),
        Box::new(PartsPlanner(&cursor::CURSOR)),
        Box::new(PartsPlanner(&gemini::GEMINI)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Antigravity)),
        Box::new(SkillsOnlyPlanner::new(ClientId::VsCode)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Windsurf)),
        Box::new(SkillsOnlyPlanner::new(ClientId::Pi)),
    ];
    #[cfg(test)]
    TEST_PARTS.with(|t| {
        for (c, spec) in t.borrow().iter() {
            if let Some(ix) = ClientId::ALL.iter().position(|a| a == c) {
                v[ix] = Box::new(PartsPlanner(*spec));
            }
        }
    });
    v
}

/// The parts engine's spec for `client`, for a client whose plan says
/// `Delivery::Parts`.
pub fn parts_client(client: ClientId) -> Option<&'static dyn PartsClient> {
    #[cfg(test)]
    if let Some(spec) = TEST_PARTS.with(|t| {
        t.borrow()
            .iter()
            .find(|(c, _)| *c == client)
            .map(|(_, spec)| *spec)
    }) {
        return Some(spec);
    }
    match client {
        ClientId::Codex => Some(&codex::CODEX),
        ClientId::Cursor => Some(&cursor::CURSOR),
        ClientId::GeminiCli => Some(&gemini::GEMINI),
        _ => None,
    }
}

pub fn plan_plugin(
    desc: &PluginDescription,
    content_hash: &str,
    check: CheckResult,
    ctx: &PlanCtx,
) -> PluginPlan {
    // A record under this plugin's names that another repo (or another
    // catalog item) made is never this plugin's: every client is blocked.
    let foreign = ctx.installed.filter(|r| !same_source(r, desc));
    let clients = match foreign {
        Some(r) => planners()
            .iter()
            .map(|p| {
                let mut c = p.plan(
                    desc,
                    &PlanCtx {
                        installed: None,
                        ..*ctx
                    },
                );
                if c.present {
                    c.delivery = Delivery::None;
                    c.summary = Summary::Blocked;
                    c.parts = all_parts(desc, PartDelivery::Skipped, Some(SkipReason::Blocked));
                    c.runs_hooks = Vec::new();
                    c.starts_mcp = Vec::new();
                    c.starts_lsp = Vec::new();
                    c.also_runs = Vec::new();
                    c.installed = false;
                    c.blocked = Some(Blocked {
                        reason: "name_in_use".into(),
                        message: names_held_message(desc, &r.provenance.repo),
                    });
                }
                c
            })
            .collect(),
        None => planners().iter().map(|p| p.plan(desc, ctx)).collect(),
    };
    PluginPlan {
        item_id: desc.item_id.clone(),
        name: desc.name.clone(),
        version: desc.version.clone(),
        repo: desc.repo.clone(),
        commit: desc.commit.clone(),
        content_hash: content_hash.to_string(),
        check,
        clients,
    }
}

/// Whether `rec` was installed from `desc`'s repo and catalog item.
pub fn same_source(rec: &MarketPluginRecord, desc: &PluginDescription) -> bool {
    rec.provenance.repo == desc.repo && rec.provenance.item_id == desc.item_id
}

/// What a command says when another repo's record holds this plugin's names.
pub fn names_held_message(desc: &PluginDescription, other_repo: &str) -> String {
    format!(
        "Scenery already installed a plugin under the name {} from {other_repo}, a different repository. Nothing was changed.",
        desc.name
    )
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
        losses: Vec::new(),
        path: None,
        key: None,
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
    /// `command:<name>` | `agent:<name>` for a translated part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Only in a record saved while an update is in flight: the hash the new
    /// content will have. Recovery (`remove_parts`) treats a file that equals
    /// `hash` OR `next_hash` as Scenery's own and deletes it; a file that
    /// equals neither is the user's and is set aside. The final record of an
    /// update never carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_hash: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    InsertMember {
        path: Vec<String>,
        value: Value,
        created_parents: usize,
    },
    /// An element appended to the array at `path` (hooks).
    AppendElement { path: Vec<String>, value: Value },
    /// An appended, marked TOML block: its exact `text` and the tables in it.
    TomlBlock {
        text: String,
        tables: Vec<(Vec<String>, Value)>,
    },
}

/// The sentence the engines end a stuck-state message with; the orchestrator
/// adds its own only when this one is not already in the message.
pub const CLEAN_UP: &str = "The next plugin command takes the plugin out of these clients";

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ConfigEdit {
    /// Absolute.
    pub file: String,
    pub created_file: bool,
    pub op: EditOp,
    /// `mcp:<key>` | `hook:<event>` for a part of a plugin (config parts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// False for an edit recorded before it was written (recovery).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub written: bool,
    /// True while the plugin is off: the entry is out of the file.
    #[serde(default, skip_serializing_if = "is_false")]
    pub off: bool,
    /// Only in a record saved while an update is in flight: what the edit
    /// becomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<EditOp>,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct NativeInstall {
    pub marketplace: String,
    /// `<name>@<marketplace>`
    pub key: String,
    pub version: String,
}

/// A translated file moved out of the client while the plugin is off.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Parked {
    /// Where the file is kept now (absolute).
    pub at: String,
    /// What Scenery wrote; `file.path` is where it goes back.
    pub file: WrittenPath,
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
    /// Parts delivered to this client (skills in the shared folder and
    /// translated commands and agents; parts delivery).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<PartPlan>,
    /// The plugin's name (parts delivery; names the kept copy of an edited file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Translated files taken out of the client while the plugin is turned off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked: Vec<Parked>,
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
    /// Scenery's own copy of the plugin tree (the source of `${CLAUDE_PLUGIN_ROOT}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<WrittenPath>,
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
