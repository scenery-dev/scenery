import Foundation

/// `scenery market <command> --json`, schema 1. Decode with `RunnerJSON.decoder()`.
/// Every `market` command prints the full list of linked repositories.
public struct MarketReport: Codable, Equatable {
    public let schema: Int
    public let command: String
    public let presence: Presence
    public let sources: [MarketSource]
    public let results: [MarketResult]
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
}

/// What is installed from this item on this Mac.
public struct InstalledInfo: Codable, Equatable {
    /// The id of the installed skill in `scenery inventory`.
    public let inventoryId: String
    public let commit: String
    public let contentHash: String
    public let acceptedFindings: Bool
    public let state: String
}

public struct MarketResult: Codable, Equatable {
    /// `owner/repo` for add, refresh and remove; a catalog item id for install, update and uninstall.
    public let id: String
    public let result: MarketOutcome
    public let message: String
    public let inventoryId: String?
    public let contentHash: String?
    public let findings: [Finding]
}

public enum MarketOutcome: String, Codable {
    case added, refreshed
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
