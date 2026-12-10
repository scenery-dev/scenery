import Foundation

/// `scenery market <command> --json`, schema 1. Decode with `RunnerJSON.decoder()`.
/// Every `market` command prints the full list of linked repositories.
public struct MarketReport: Codable, Equatable {
    public let schema: Int
    public let command: String
    public let presence: Presence
    public let sources: [MarketSource]
    public let results: [MarketResult]
    /// `market plan` only: what installing the plugin would do in each client.
    public let plan: PluginPlan?
    public init(schema: Int, command: String, presence: Presence, sources: [MarketSource], results: [MarketResult],
                plan: PluginPlan? = nil) {
        self.schema = schema
        self.command = command
        self.presence = presence
        self.sources = sources
        self.results = results
        self.plan = plan
    }
}

/// One linked repository: `id` is `owner/repo`.
public struct MarketSource: Codable, Equatable, Identifiable {
    public let id: String
    public let url: String
    /// The commit the downloaded copy is pinned to.
    public let commit: String
    public let fetchedAt: String
    /// The repository lists more than the catalog holds; `skillsFound` and `pluginsFound` are the real counts.
    public let truncated: Bool
    public let skillsFound: Int
    public let pluginsFound: Int
    public let warnings: [String]
    public let items: [CatalogItem]

    /// `fetchedAt` as a date; nil when it does not parse.
    public var fetchedDate: Date? { RunnerJSON.parseDate(fetchedAt) }

    /// The repository's page on GitHub, for the "View on GitHub" link. Nil unless `url` is a plain
    /// `https://github.com/...` address: the app opens nothing else from a runner report.
    public var webURL: URL? {
        guard let parsed = URLComponents(string: url), parsed.scheme == "https", parsed.host == "github.com",
              parsed.user == nil, parsed.password == nil, parsed.port == nil,
              parsed.path.count > 1 else { return nil }
        return parsed.url
    }
}

/// A skill or plugin in a linked repository. `id` is `market:<owner>/<repo>:<kind>:<path or name>`.
public struct CatalogItem: Codable, Equatable, Identifiable {
    public let id: String
    /// `skill` or `plugin` (kept as the runner's text: an unknown kind is listed nowhere).
    public let kind: String
    public let name: String
    public let description: String?
    public let path: String
    /// The folder name a skill installs as; nil for a plugin and for an invalid name.
    public let installName: String?
    /// Plugins that contain this skill (item ids).
    public let plugins: [String]
    public let contentHash: String?
    public let check: CheckResult
    public let state: CatalogState
    /// Why it cannot be installed (plain text in `CatalogPresenter.reasonText`); unknown values are kept.
    public let reason: String?
    public let sourceKind: String?
    public let external: ExternalSource?
    public let contents: PluginContents?
    /// Skills inside a plugin (item ids).
    public let skills: [String]
    public let mcpServers: [String]
    public let installed: InstalledInfo?
}

public enum CatalogState: String, Codable {
    case available
    case installed
    case updateAvailable = "update_available"
    case nameTaken = "name_taken"
    case notSupported = "not_supported"
    case contentsOnly = "contents_only"
    case unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// Where a plugin or skill that lives in another repository can be found.
public struct ExternalSource: Codable, Equatable {
    public let repo: String?
    public let url: String?
    public let path: String?
    public let sha: String?
}

public struct PluginContents: Codable, Equatable {
    public let commands: Int
    public let agents: Int
    public let skills: Int
    public let hooks: Int
    public let mcpServers: Int
    /// Language servers (absent when there are none).
    public let lspServers: Int

    public init(commands: Int, agents: Int, skills: Int, hooks: Int, mcpServers: Int, lspServers: Int = 0) {
        self.commands = commands
        self.agents = agents
        self.skills = skills
        self.hooks = hooks
        self.mcpServers = mcpServers
        self.lspServers = lspServers
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        commands = try c.decode(Int.self, forKey: .commands)
        agents = try c.decode(Int.self, forKey: .agents)
        skills = try c.decode(Int.self, forKey: .skills)
        hooks = try c.decode(Int.self, forKey: .hooks)
        mcpServers = try c.decode(Int.self, forKey: .mcpServers)
        lspServers = try c.decodeIfPresent(Int.self, forKey: .lspServers) ?? 0
    }
}

/// What is installed from this item on this Mac.
public struct InstalledInfo: Codable, Equatable {
    /// The id of the installed skill in `scenery inventory`.
    public let inventoryId: String
    public let commit: String
    public let contentHash: String
    public let acceptedFindings: Bool
    public let state: String
    /// Plugins only: AI clients on this Mac that could still get the plugin. Absent from an older runner.
    public let missingClients: [ClientID]
    /// Skills only: the catalog id of the plugin this skill was installed with. Such a skill is updated and
    /// removed with the plugin, never alone. Absent for a skill installed alone.
    public let partOf: String?

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        inventoryId = try c.decode(String.self, forKey: .inventoryId)
        commit = try c.decode(String.self, forKey: .commit)
        contentHash = try c.decode(String.self, forKey: .contentHash)
        acceptedFindings = try c.decode(Bool.self, forKey: .acceptedFindings)
        state = try c.decode(String.self, forKey: .state)
        missingClients = try c.decodeIfPresent([ClientID].self, forKey: .missingClients) ?? []
        partOf = try c.decodeIfPresent(String.self, forKey: .partOf)
    }

    public init(inventoryId: String, commit: String, contentHash: String, acceptedFindings: Bool, state: String,
                missingClients: [ClientID] = [], partOf: String? = nil) {
        self.inventoryId = inventoryId
        self.commit = commit
        self.contentHash = contentHash
        self.acceptedFindings = acceptedFindings
        self.state = state
        self.missingClients = missingClients
        self.partOf = partOf
    }
}

public struct MarketResult: Codable, Equatable {
    /// `owner/repo` for add, refresh and remove; a catalog item id for install, update and uninstall.
    public let id: String
    public let result: MarketOutcome
    public let message: String
    public let inventoryId: String?
    public let contentHash: String?
    public let findings: [Finding]
    /// A whole-plugin install, update or uninstall: one result per AI client. Empty for a skill.
    public let clients: [ClientResult]

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        result = try c.decode(MarketOutcome.self, forKey: .result)
        message = try c.decode(String.self, forKey: .message)
        inventoryId = try c.decodeIfPresent(String.self, forKey: .inventoryId)
        contentHash = try c.decodeIfPresent(String.self, forKey: .contentHash)
        findings = try c.decode([Finding].self, forKey: .findings)
        clients = try c.decodeIfPresent([ClientResult].self, forKey: .clients) ?? []
    }

    public init(id: String, result: MarketOutcome, message: String, inventoryId: String?, contentHash: String?,
                findings: [Finding], clients: [ClientResult] = []) {
        self.id = id
        self.result = result
        self.message = message
        self.inventoryId = inventoryId
        self.contentHash = contentHash
        self.findings = findings
        self.clients = clients
    }
}

public enum MarketOutcome: String, Codable {
    case added, refreshed, planned
    case upToDate = "up_to_date"
    case removed, installed, updated, uninstalled
    case hasFindings = "has_findings"
    case nameTaken = "name_taken"
    case changed
    case notSupported = "not_supported"
    case notFound = "not_found"
    case repoNotFound = "repo_not_found"
    case rateLimited = "rate_limited"
    case refused, failed, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// Where an installed skill came from (`InventoryItem.source`).
public struct InventorySource: Codable, Equatable {
    public let origin: String
    public let repo: String
    public let commit: String
    public let itemId: String
    /// Installed with the basic check's findings accepted (`--accept-findings`).
    public let acceptedFindings: Bool?
    /// Set while that acceptance still applies: the item's `content_hash` then.
    public let acceptedContentHash: String?

    public init(origin: String, repo: String, commit: String, itemId: String,
                acceptedFindings: Bool? = nil, acceptedContentHash: String? = nil) {
        self.origin = origin
        self.repo = repo
        self.commit = commit
        self.itemId = itemId
        self.acceptedFindings = acceptedFindings
        self.acceptedContentHash = acceptedContentHash
    }
}

/// A `market` report and its exit code: 0 done, 1 something failed, 2 refused, 3 findings or name taken.
public struct MarketCommandResult: Equatable {
    public let report: MarketReport
    public let exitCode: Int32

    public init(report: MarketReport, exitCode: Int32) {
        self.report = report
        self.exitCode = exitCode
    }
}
