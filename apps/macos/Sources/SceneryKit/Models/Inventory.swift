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
}

public enum ItemKind: String, Codable {
    case skill, plugin, mcp, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public enum ItemState: String, Codable {
    case unmanaged, managed, disabled, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public struct CheckResult: Codable, Equatable {
    public let rulesetVersion: String
    public let status: CheckStatus
    public let worst: Severity?
    public let findings: [Finding]
    public let filesChecked: Int
    public let filesSkipped: Int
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
}

/// Decodes a string enum, mapping a value this app does not know to
/// `unknown` instead of failing the whole payload.
func decodeOrUnknown<T: RawRepresentable>(_ decoder: Decoder, _ unknown: T) throws -> T
where T.RawValue == String {
    let raw = try decoder.singleValueContainer().decode(String.self)
    return T(rawValue: raw) ?? unknown
}
