//! Repo marketplace (free mode): linked GitHub repos, their catalogs and
//! skill installs. See `docs/superpowers/plans/2026-12-06-repo-marketplace-phase1.md`.

pub mod adapters;
pub mod catalog;
pub mod fetch;
pub mod input;
pub mod plugin;
pub mod store;

use scenery_core::basic_check::Finding;
use serde::Serialize;

/// What happened to one source or item. The JSON names are the contract of
/// `scenery market --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketOutcome {
    Added,
    Refreshed,
    UpToDate,
    Removed,
    Installed,
    Updated,
    Uninstalled,
    HasFindings,
    NameTaken,
    Changed,
    Planned,
    NotSupported,
    NotFound,
    RepoNotFound,
    RateLimited,
    Refused,
    Failed,
}

/// One result line per source or item the caller asked about.
#[derive(Debug, Clone, Serialize)]
pub struct MarketResult {
    /// The source id (`owner/repo`) or the item id.
    pub id: String,
    pub result: MarketOutcome,
    pub message: String,
    pub inventory_id: Option<String>,
    pub content_hash: Option<String>,
    pub findings: Vec<Finding>,
    /// Per-client outcomes of a plugin command.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clients: Vec<ClientResult>,
}

/// What one command did for one AI client.
#[derive(Debug, Clone, Serialize)]
pub struct ClientResult {
    pub client: adapters::ClientId,
    /// installed | partial | skipped | failed | removed | off | on | up_to_date
    pub result: String,
    pub reason: Option<String>,
    pub message: String,
    pub skipped: Vec<adapters::PartPlan>,
    /// What the client was given (parts delivery only): skills in the shared
    /// folder and translated commands and agents, with what each lost.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<adapters::PartPlan>,
}

impl MarketResult {
    pub fn new(id: &str, result: MarketOutcome, message: impl Into<String>) -> Self {
        Self {
            id: id.to_string(),
            result,
            message: message.into(),
            inventory_id: None,
            content_hash: None,
            findings: Vec::new(),
            clients: Vec::new(),
        }
    }
}
