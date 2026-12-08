import Foundation

/// An AI client the runner can install a plugin into. A value this app does not know decodes as `unknown`.
public enum ClientID: String, Codable, CaseIterable {
    case claudeCode = "claude-code"
    case codex
    case cursor
    case geminiCli = "gemini-cli"
    case antigravity
    case vsCode = "vs-code"
    case windsurf
    case pi
    case unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }

    /// The name shown to the user.
    public var title: String {
        switch self {
        case .claudeCode: return Copy.text(.clientClaudeCode)
        case .codex: return Copy.text(.clientCodex)
        case .cursor: return Copy.text(.clientCursor)
        case .geminiCli: return Copy.text(.clientGeminiCli)
        case .antigravity: return Copy.text(.clientAntigravity)
        case .vsCode: return Copy.text(.clientVsCode)
        case .windsurf: return Copy.text(.clientWindsurf)
        case .pi: return Copy.text(.clientPi)
        case .unknown: return Copy.text(.clientOther)
        }
    }
}

/// `scenery market plan <plugin> --json`, `plan`: what installing a whole plugin would do in every client.
public struct PluginPlan: Codable, Equatable {
    public let itemId: String
    public let name: String
    public let version: String
    public let repo: String
    public let commit: String
    /// The catalog item's hash (never comparable with the inventory item's `content_hash`).
    public let contentHash: String
    public let check: CheckResult
    public let clients: [ClientPlan]
}

public struct ClientPlan: Codable, Equatable {
    public let client: ClientID
    /// The client is installed on this Mac.
    public let present: Bool
    /// `native`, `parts`, `skills_only` or `none` (kept as the runner's text).
    public let delivery: String
    public let summary: PlanSummary
    public let parts: [PartPlan]
    /// Hooks the plugin would run in this client.
    public let runsHooks: [HookPart]
    /// MCP servers the plugin would start in this client.
    public let startsMcp: [McpPart]
    /// Language servers the plugin would start in this client (empty from a runner that does not say).
    public let startsLsp: [McpPart]
    /// Other things the plugin would run or change (programs, monitors, workflows, output styles, hook
    /// modules, hooks written in a skill): empty from a runner that does not say.
    public let alsoRuns: [AlsoRuns]
    public let blocked: Blocked?
    public let installed: Bool

    public init(client: ClientID, present: Bool, delivery: String, summary: PlanSummary, parts: [PartPlan],
                runsHooks: [HookPart], startsMcp: [McpPart], startsLsp: [McpPart] = [], alsoRuns: [AlsoRuns] = [],
                blocked: Blocked?, installed: Bool) {
        self.client = client
        self.present = present
        self.delivery = delivery
        self.summary = summary
        self.parts = parts
        self.runsHooks = runsHooks
        self.startsMcp = startsMcp
        self.startsLsp = startsLsp
        self.alsoRuns = alsoRuns
        self.blocked = blocked
        self.installed = installed
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        client = try c.decode(ClientID.self, forKey: .client)
        present = try c.decode(Bool.self, forKey: .present)
        delivery = try c.decode(String.self, forKey: .delivery)
        summary = try c.decode(PlanSummary.self, forKey: .summary)
        parts = try c.decode([PartPlan].self, forKey: .parts)
        runsHooks = try c.decode([HookPart].self, forKey: .runsHooks)
        startsMcp = try c.decode([McpPart].self, forKey: .startsMcp)
        startsLsp = try c.decodeIfPresent([McpPart].self, forKey: .startsLsp) ?? []
        alsoRuns = try c.decodeIfPresent([AlsoRuns].self, forKey: .alsoRuns) ?? []
        blocked = try c.decodeIfPresent(Blocked.self, forKey: .blocked)
        installed = try c.decode(Bool.self, forKey: .installed)
    }
}

/// One more thing a plugin runs or changes. `kind` is `frontmatter_hook`, `bin`, `monitor`, `workflow`,
/// `output_style`, `hook_module` or `mcp_bundle`; `detail` says which (a kind this app does not know is
/// shown by its detail alone).
public struct AlsoRuns: Codable, Equatable {
    public let kind: String
    public let detail: String

    public init(kind: String, detail: String) {
        self.kind = kind
        self.detail = detail
    }
}

public enum PlanSummary: String, Codable {
    case everything
    case someParts = "some_parts"
    case skillsOnly = "skills_only"
    case nothingYet = "nothing_yet"
    case notOnThisMac = "not_on_this_mac"
    case blocked, installed, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// One part of a plugin in one client. `kind` is `skill`, `command`, `agent`, `hook`, `mcp_server` or `lsp_server`;
/// `delivery` is `native`, `skipped` or what the runner says; `reason` is why a part is skipped
/// (`not_yet`, `installed_alone`, `no_client_support`, `client_absent`, `blocked`); `note` may be `unconfirmed`.
/// Values this app does not know are kept as text.
public struct PartPlan: Codable, Equatable {
    public let kind: String
    public let name: String
    public let delivery: String
    public let reason: String?
    public let note: String?
    /// What a translation does not carry over (empty from a part that was not translated).
    public let losses: [Loss]
    /// Where a translated part was (or would be) written, `~`-masked; also set on a part skipped as `name_taken`.
    public let path: String?
    /// The entry name written into a client's config file for an MCP server (nil for anything else, and from
    /// a runner that does not say).
    public let key: String?

    public init(kind: String, name: String, delivery: String, reason: String?, note: String?,
                losses: [Loss] = [], path: String? = nil, key: String? = nil) {
        self.kind = kind
        self.name = name
        self.delivery = delivery
        self.reason = reason
        self.note = note
        self.losses = losses
        self.path = path
        self.key = key
    }

    /// The runner's inventory lists a skipped part with only `kind`, `name` and `reason`.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decode(String.self, forKey: .kind)
        name = try c.decode(String.self, forKey: .name)
        delivery = try c.decodeIfPresent(String.self, forKey: .delivery) ?? "skipped"
        reason = try c.decodeIfPresent(String.self, forKey: .reason)
        note = try c.decodeIfPresent(String.self, forKey: .note)
        losses = try c.decodeIfPresent([Loss].self, forKey: .losses) ?? []
        path = try c.decodeIfPresent(String.self, forKey: .path)
        key = try c.decodeIfPresent(String.self, forKey: .key)
    }

    var isSkipped: Bool { delivery == "skipped" }
    var isTranslated: Bool { delivery == "translated" }
}

/// One thing a translated command or agent loses. `code` is the runner's fixed word; a code this app does not
/// know is still shown (`Copy.lossUnknown`), never hidden.
public struct Loss: Codable, Equatable {
    public let code: String
    public let detail: String?

    public init(code: String, detail: String? = nil) {
        self.code = code
        self.detail = detail
    }

    /// Lenient: a loss whose detail is not text (a number, a list) keeps it as text, a missing code reads as
    /// `unknown`, and a bare string is a code. One odd loss never fails the whole report.
    public init(from decoder: Decoder) throws {
        if let c = try? decoder.container(keyedBy: CodingKeys.self) {
            code = (try? c.decodeIfPresent(String.self, forKey: .code)) ?? "unknown"
            if let s = try? c.decodeIfPresent(String.self, forKey: .detail) { detail = s }
            else if let n = try? c.decodeIfPresent(Int.self, forKey: .detail) { detail = String(n) }
            else if let d = try? c.decodeIfPresent(Double.self, forKey: .detail) { detail = String(d) }
            else if let b = try? c.decodeIfPresent(Bool.self, forKey: .detail) { detail = String(b) }
            else if let l = try? c.decodeIfPresent([String].self, forKey: .detail) { detail = l.joined(separator: ", ") }
            else { detail = nil }
        } else if let s = try? decoder.singleValueContainer().decode(String.self) {
            code = s
            detail = nil
        } else {
            code = "unknown"
            detail = nil
        }
    }
}

public struct HookPart: Codable, Equatable {
    public let event: String
    public let commands: [String]

    public init(event: String, commands: [String]) {
        self.event = event
        self.commands = commands
    }
}

public struct McpPart: Codable, Equatable {
    public let name: String
    public let command: String

    public init(name: String, command: String) {
        self.name = name
        self.command = command
    }
}

public struct Blocked: Codable, Equatable {
    public let reason: String
    public let message: String

    public init(reason: String, message: String) {
        self.reason = reason
        self.message = message
    }
}

/// What an install, update or uninstall did in one client. `result` is `installed`, `partial`, `skipped`,
/// `failed` or `removed`; a client that gets nothing is `skipped` with reason `nothing_yet` (or `client_absent`).
public struct ClientResult: Codable, Equatable {
    public let client: ClientID
    public let result: String
    public let reason: String?
    public let message: String
    public let skipped: [PartPlan]
    /// Everything the client got, shared-folder skills included (absent from older runners and clients with none).
    public let delivered: [PartPlan]

    public init(client: ClientID, result: String, reason: String?, message: String, skipped: [PartPlan],
                delivered: [PartPlan] = []) {
        self.client = client
        self.result = result
        self.reason = reason
        self.message = message
        self.skipped = skipped
        self.delivered = delivered
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        client = try c.decode(ClientID.self, forKey: .client)
        result = try c.decode(String.self, forKey: .result)
        reason = try c.decodeIfPresent(String.self, forKey: .reason)
        message = try c.decode(String.self, forKey: .message)
        skipped = try c.decodeIfPresent([PartPlan].self, forKey: .skipped) ?? []
        delivered = try c.decodeIfPresent([PartPlan].self, forKey: .delivered) ?? []
    }
}

/// One client in an installed plugin's inventory item. A client that got nothing is not listed.
public struct InventoryClient: Codable, Equatable {
    public let client: ClientID
    public let result: String
    public let enabled: Bool
    public let path: String?
    public let skipped: [PartPlan]
    public let delivered: [PartPlan]

    public init(client: ClientID, result: String, enabled: Bool, path: String?, skipped: [PartPlan],
                delivered: [PartPlan] = []) {
        self.client = client
        self.result = result
        self.enabled = enabled
        self.path = path
        self.skipped = skipped
        self.delivered = delivered
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        client = try c.decode(ClientID.self, forKey: .client)
        result = try c.decode(String.self, forKey: .result)
        enabled = try c.decode(Bool.self, forKey: .enabled)
        path = try c.decodeIfPresent(String.self, forKey: .path)
        skipped = try c.decodeIfPresent([PartPlan].self, forKey: .skipped) ?? []
        delivered = try c.decodeIfPresent([PartPlan].self, forKey: .delivered) ?? []
    }
}

/// What an installed plugin contains.
public struct PluginParts: Codable, Equatable {
    public let skills: [String]
    public let commands: [String]
    public let agents: [String]
    public let hooks: Int
    public let mcpServers: [String]
    /// Language servers (absent when there are none).
    public let lspServers: [String]

    public init(skills: [String], commands: [String], agents: [String], hooks: Int, mcpServers: [String],
                lspServers: [String] = []) {
        self.skills = skills
        self.commands = commands
        self.agents = agents
        self.hooks = hooks
        self.mcpServers = mcpServers
        self.lspServers = lspServers
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        skills = try c.decode([String].self, forKey: .skills)
        commands = try c.decode([String].self, forKey: .commands)
        agents = try c.decode([String].self, forKey: .agents)
        hooks = try c.decode(Int.self, forKey: .hooks)
        mcpServers = try c.decode([String].self, forKey: .mcpServers)
        lspServers = try c.decodeIfPresent([String].self, forKey: .lspServers) ?? []
    }
}

/// What the catalog says about an installed plugin; the only source of "update available" and "finish install".
public struct PluginMarketState: Equatable {
    public let updateAvailable: Bool
    public let missingClients: [ClientID]

    public init(updateAvailable: Bool, missingClients: [ClientID]) {
        self.updateAvailable = updateAvailable
        self.missingClients = missingClients
    }
}

extension MarketReport {
    /// Catalog item id -> state, for every installed plugin. Built from the catalog item alone: its
    /// `content_hash` is never compared with the inventory's (they are different fingerprints).
    public var pluginMarketIndex: [String: PluginMarketState] {
        var out: [String: PluginMarketState] = [:]
        for item in sources.flatMap(\.items) where item.kind == "plugin" {
            guard let installed = item.installed else { continue }
            out[item.id] = PluginMarketState(updateAvailable: item.state == .updateAvailable,
                                             missingClients: installed.missingClients)
        }
        return out
    }
}
