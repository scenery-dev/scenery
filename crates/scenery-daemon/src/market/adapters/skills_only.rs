//! Clients that take a plugin's skills (from the shared `~/.agents/skills`
//! folder) and nothing else yet.

use super::{
    absent_plan, has_record, ClientId, ClientPlan, ClientPlanner, Delivery, PartDelivery, PartKind,
    PartPlan, PlanCtx, SkipReason, Summary,
};
use crate::market::plugin::PluginDescription;

pub struct SkillsOnlyPlanner {
    client: ClientId,
}

impl SkillsOnlyPlanner {
    pub fn new(client: ClientId) -> Self {
        Self { client }
    }

    /// Why this client gets no commands, agents, hooks or MCP servers: not
    /// built yet (Codex, Cursor, Gemini CLI) or the client has no such thing.
    fn parts_reason(&self) -> SkipReason {
        match self.client {
            ClientId::Codex | ClientId::Cursor | ClientId::GeminiCli => SkipReason::NotYet,
            _ => SkipReason::NoClientSupport,
        }
    }

    /// Delivery of the skills here has not been confirmed on a real client.
    fn unconfirmed(&self) -> bool {
        !matches!(
            self.client,
            ClientId::Codex | ClientId::GeminiCli | ClientId::Cursor
        )
    }
}

impl ClientPlanner for SkillsOnlyPlanner {
    fn client(&self) -> ClientId {
        self.client
    }

    fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan {
        if !self.client.is_present(ctx.home) {
            return absent_plan(self.client, desc);
        }
        let skipped = |kind, name: &str, reason| PartPlan {
            kind,
            name: name.to_string(),
            delivery: PartDelivery::Skipped,
            reason: Some(reason),
            note: None,
            losses: Vec::new(),
            path: None,
            key: None,
        };
        let later = self.parts_reason();
        let mut parts = Vec::new();
        let mut delivered = 0;
        for s in &desc.skills {
            if ctx.shared_taken.contains(&s.name) {
                parts.push(skipped(
                    PartKind::Skill,
                    &s.name,
                    SkipReason::InstalledAlone,
                ));
            } else {
                delivered += 1;
                parts.push(PartPlan {
                    kind: PartKind::Skill,
                    name: s.name.clone(),
                    delivery: PartDelivery::SharedFolder,
                    reason: None,
                    note: self.unconfirmed().then(|| "unconfirmed".to_string()),
                    losses: Vec::new(),
                    path: None,
                    key: None,
                });
            }
        }
        parts.extend(
            desc.commands
                .iter()
                .map(|n| skipped(PartKind::Command, n, later)),
        );
        parts.extend(
            desc.agents
                .iter()
                .map(|n| skipped(PartKind::Agent, n, later)),
        );
        parts.extend(
            desc.hooks
                .iter()
                .map(|h| skipped(PartKind::Hook, &h.event, later)),
        );
        parts.extend(
            desc.mcp_servers
                .iter()
                .map(|m| skipped(PartKind::McpServer, &m.name, later)),
        );
        parts.extend(
            desc.lsp_servers
                .iter()
                .map(|m| skipped(PartKind::LspServer, &m.name, SkipReason::NoClientSupport)),
        );
        let installed = has_record(ctx, self.client);
        let summary = if installed {
            Summary::Installed
        } else if delivered > 0 {
            Summary::SkillsOnly
        } else {
            Summary::NothingYet
        };
        ClientPlan {
            client: self.client,
            present: true,
            delivery: if delivered > 0 {
                Delivery::SkillsOnly
            } else {
                Delivery::None
            },
            summary,
            parts,
            runs_hooks: Vec::new(),
            starts_mcp: Vec::new(),
            starts_lsp: Vec::new(),
            also_runs: Vec::new(),
            blocked: None,
            installed,
        }
    }
}
