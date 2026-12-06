import Foundation

/// `scenery inventory --json`, schema 1. Decode with `RunnerJSON.decoder()`.
public struct Inventory: Codable, Equatable {
    public let schema: Int
    public let runnerVersion: String
    public let scannedAt: String
    public let items: [InventoryItem]

    /// `scannedAt` as a date: ISO 8601 with fractional seconds (any number of
    /// digits), or without them. Nil when it does not parse.
    public var scannedDate: Date? { RunnerJSON.parseDate(scannedAt) }

    public init(schema: Int, runnerVersion: String, scannedAt: String, items: [InventoryItem]) {
        self.schema = schema
        self.runnerVersion = runnerVersion
        self.scannedAt = scannedAt
        self.items = items
    }
}

public struct InventoryItem: Codable, Equatable, Identifiable {
    public let id: String
    public let kind: ItemKind
    public let client: String
    public let name: String
    /// `~`-masked.
    public let path: String
    public let contentHash: String?
    public let state: ItemState
    /// Plugins only; nil when the client does not say.
    public let enabled: Bool?
    public let marketplace: String?
    public let `protected`: Bool
    public let paidOnly: Bool
    public let check: CheckResult
    /// A skill installed from a linked repository (the Marketplace); nil otherwise.
    public let source: InventorySource?
    /// A whole plugin installed from a repository (client `shared`): where it is installed. Nil for any other item.
    public let clients: [InventoryClient]?
    /// The same plugin's contents. Nil for any other item.
    public let parts: PluginParts?

    public init(id: String, kind: ItemKind, client: String, name: String, path: String,
                contentHash: String?, state: ItemState, enabled: Bool?, marketplace: String?,
                protected: Bool, paidOnly: Bool, check: CheckResult, source: InventorySource? = nil,
                clients: [InventoryClient]? = nil, parts: PluginParts? = nil) {
        self.id = id
        self.kind = kind
        self.client = client
        self.name = name
        self.path = path
        self.contentHash = contentHash
        self.state = state
        self.enabled = enabled
        self.marketplace = marketplace
        self.protected = protected
        self.paidOnly = paidOnly
        self.check = check
        self.source = source
        self.clients = clients
        self.parts = parts
    }
}

public enum ItemKind: String, Codable {
    case skill, plugin, mcp, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// `disabled` is a skill or plugin Scenery turned off. `synced` is a skill
/// handed over to Scenery sync: the daemon manages it, the app offers no action.
public enum ItemState: String, Codable {
    case unmanaged, managed, disabled, synced, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public struct CheckResult: Codable, Equatable {
    public let rulesetVersion: String
    public let status: CheckStatus
    public let worst: Severity?
    public let findings: [Finding]
    public let filesChecked: Int
    public let filesSkipped: Int

    public init(rulesetVersion: String, status: CheckStatus, worst: Severity?, findings: [Finding],
                filesChecked: Int, filesSkipped: Int) {
        self.rulesetVersion = rulesetVersion
        self.status = status
        self.worst = worst
        self.findings = findings
        self.filesChecked = filesChecked
        self.filesSkipped = filesSkipped
    }
}

public enum CheckStatus: String, Codable {
    case noKnownIndicators = "no_known_indicators"
    case findings
    case incomplete
    case notChecked = "not_checked"
    case unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public enum Severity: String, Codable {
    case high, critical, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public struct Finding: Codable, Equatable {
    public let ruleId: String
    public let severity: Severity
    public let message: String
    public let location: String
    /// Plain-language steps to fix it. Added after schema 1 shipped: nil from an older runner.
    public let remediation: String?

    public init(ruleId: String, severity: Severity, message: String, location: String, remediation: String? = nil) {
        self.ruleId = ruleId
        self.severity = severity
        self.message = message
        self.location = location
        self.remediation = remediation
    }
}

/// Decodes a string enum, mapping a value this app does not know to
/// `unknown` instead of failing the whole payload.
func decodeOrUnknown<T: RawRepresentable>(_ decoder: Decoder, _ unknown: T) throws -> T
where T.RawValue == String {
    let raw = try decoder.singleValueContainer().decode(String.self)
    return T(rawValue: raw) ?? unknown
}
