import Foundation

/// `scenery local <command> --json`, schema 1. Decode with `RunnerJSON.decoder()`.
public struct LocalReport: Codable, Equatable {
    public let schema: Int
    public let command: String
    public let presence: Presence
    public let results: [LocalItemResult]
    /// `restore` only: `~`-masked folders Scenery's copy went to because the
    /// original path holds something else.
    public let setAside: [String]?

    public init(schema: Int, command: String, presence: Presence, results: [LocalItemResult], setAside: [String]?) {
        self.schema = schema
        self.command = command
        self.presence = presence
        self.results = results
        self.setAside = setAside
    }
}

public enum Presence: String, Codable {
    case none
    case freeMode = "free_mode"
    case fullRunner = "full_runner"
    case unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public struct LocalItemResult: Codable, Equatable {
    public let id: String
    public let result: LocalOutcome
    public let message: String
    /// Source ids to choose between, for `conflict`.
    public let candidates: [String]

    public init(id: String, result: LocalOutcome, message: String, candidates: [String]) {
        self.id = id
        self.result = result
        self.message = message
        self.candidates = candidates
    }
}

public enum LocalOutcome: String, Codable {
    case managed, disabled, enabled, removed, off, on, restored, changed, conflict, refused, protected
    case paidOnly = "paid_only"
    case unsupported
    case notFound = "not_found"
    case failed, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// The one way the app reads runner JSON.
enum RunnerJSON {
    static func decoder() -> JSONDecoder {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }

    /// ISO 8601 in UTC with or without fractional seconds. The fraction is
    /// split off by hand because `ISO8601DateFormatter` on older macOS
    /// rejects more than three digits.
    static func parseDate(_ text: String) -> Date? {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        guard let dot = text.firstIndex(of: ".") else { return formatter.date(from: text) }
        let digitsEnd = text[text.index(after: dot)...].firstIndex { !$0.isASCII || !$0.isNumber } ?? text.endIndex
        let digits = text[text.index(after: dot)..<digitsEnd]
        guard !digits.isEmpty, let fraction = Double("0." + digits),
              let whole = formatter.date(from: String(text[..<dot]) + String(text[digitsEnd...]))
        else { return nil }
        return whole.addingTimeInterval(fraction)
    }
}
