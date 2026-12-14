import Foundation

/// `scenery local <command> --json`, schema 1. Decode with `RunnerJSON.decoder()`.
public struct LocalReport: Codable, Equatable {
    public let schema: Int
    public let command: String
    public let presence: Presence
    public let results: [LocalItemResult]
    /// `restore` and `sync choose`: `~`-masked folders Scenery's copy went to because the
    /// original path holds something else.
    public let setAside: [String]?
    /// `restore` only (always present there: null or a path): whether
    /// Scenery's data folder was kept. `.absent` for the other commands.
    public var dataKept: DataKept = .absent
    /// `sync choose --use` only: the skill is the user's own (the change becomes a new private version) or a
    /// catalog skill (`false`: a private branch). Nil for every other command.
    public let own: Bool?

    public init(schema: Int, command: String, presence: Presence, results: [LocalItemResult],
                setAside: [String]?, dataKept: DataKept = .absent, own: Bool? = nil) {
        self.schema = schema
        self.command = command
        self.presence = presence
        self.results = results
        self.setAside = setAside
        self.dataKept = dataKept
        self.own = own
    }

    private enum CodingKeys: String, CodingKey {
        case schema, command, presence, results, setAside, own
    }

    private struct DynamicKey: CodingKey {
        var stringValue: String
        var intValue: Int? { nil }
        init?(stringValue: String) { self.stringValue = stringValue }
        init?(intValue: Int) { nil }
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schema = try c.decode(Int.self, forKey: .schema)
        command = try c.decode(String.self, forKey: .command)
        presence = try c.decode(Presence.self, forKey: .presence)
        results = try c.decode([LocalItemResult].self, forKey: .results)
        setAside = try c.decodeIfPresent([String].self, forKey: .setAside)
        own = try c.decodeIfPresent(Bool.self, forKey: .own)
        // Key absent (today's runner), present and null, or a path.
        let d = try decoder.container(keyedBy: DynamicKey.self)
        if let key = DynamicKey(stringValue: "dataKept"), d.contains(key) {
            if let path = try? d.decode(String.self, forKey: key) {
                dataKept = .kept(path)
            } else {
                dataKept = .removed
            }
        }
    }
}

public enum DataKept: Equatable {
    /// The runner did not say.
    case absent
    /// `data_kept: null`: Scenery's data folder was removed.
    case removed
    /// `data_kept: "<path>"`: Scenery kept its data there.
    case kept(String)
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
    /// `sync choose`: the copy the user kept, and the other one put aside.
    /// `enable` can also answer `refused` when IT removed the skill.
    case kept
    case setAside = "set_aside"
    /// `sync choose --use`: the held copy whose content the skill now has, and the synced copy it replaced.
    case used, replaced
    /// `restore-one`: something now holds the tool's name or path; nothing was changed.
    case nameTaken = "name_taken"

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
