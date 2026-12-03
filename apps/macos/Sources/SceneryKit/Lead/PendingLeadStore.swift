import Foundation

/// A lead waiting to be sent, with how often a later launch has tried it.
public struct PendingLead: Codable, Equatable {
    public let payload: LeadPayload
    public var attempts: Int
    public let firstAttempt: Date

    enum CodingKeys: String, CodingKey {
        case payload, attempts
        case firstAttempt = "first_attempt"
    }
}

/// Leads that were not delivered, kept in the app's own folder
/// (`pending-leads.json`: what the user typed plus the counts). A lead is
/// written before it is sent and removed once it is sent or rejected. A
/// later launch tries it up to 5 times within 14 days, then drops it.
public final class PendingLeadStore {
    static let fileName = "pending-leads.json"
    static let limit = 5
    public static let maxAttempts = 5
    public static let maxAge: TimeInterval = 14 * 86_400
    private let folder: AppFolder
    private let now: () -> Date

    private struct File: Codable {
        var schema = 1
        var leads: [PendingLead]
    }

    public init(folder: AppFolder, now: @escaping () -> Date = Date.init) {
        self.folder = folder
        self.now = now
    }

    private static func decoder() -> JSONDecoder {
        let d = JSONDecoder()
        d.dateDecodingStrategy = .iso8601
        return d
    }

    private static func encoder() -> JSONEncoder {
        let e = JSONEncoder()
        e.dateEncodingStrategy = .iso8601
        return e
    }

    /// Reading creates nothing. A missing or unreadable file is an empty list.
    public func entries() -> [PendingLead] {
        let file = folder.url.appendingPathComponent(Self.fileName)
        guard let data = try? Data(contentsOf: file),
              let parsed = try? Self.decoder().decode(File.self, from: data), parsed.schema == 1
        else { return [] }
        return parsed.leads
    }

    public func all() -> [LeadPayload] { entries().map(\.payload) }

    /// Appends; past 5 the oldest are dropped.
    public func add(_ p: LeadPayload) throws {
        let entry = PendingLead(payload: p, attempts: 0, firstAttempt: now())
        try write(Array((entries() + [entry]).suffix(Self.limit)))
    }

    public func remove(_ p: LeadPayload) throws {
        var list = entries()
        guard let i = list.firstIndex(where: { $0.payload == p }) else { return }
        list.remove(at: i)
        try write(list)
    }

    /// Records one more try before it is made. False (and the lead is
    /// removed) when it is too old or used up its tries; throws when the
    /// attempt cannot be written, in which case the lead must not be sent.
    public func beginAttempt(_ p: LeadPayload) throws -> Bool {
        var list = entries()
        guard let i = list.firstIndex(where: { $0.payload == p }) else { return false }
        if list[i].attempts >= Self.maxAttempts || now().timeIntervalSince(list[i].firstAttempt) > Self.maxAge {
            try remove(p)
            return false
        }
        list[i].attempts += 1
        try write(list)
        return true
    }

    /// After a failed try: drops the lead when its tries are used up.
    public func dropIfExhausted(_ p: LeadPayload) {
        if let e = entries().first(where: { $0.payload == p }), e.attempts >= Self.maxAttempts {
            try? remove(p)
        }
    }

    private func write(_ list: [PendingLead]) throws {
        if list.isEmpty {
            try folder.remove(Self.fileName)
        } else {
            _ = try folder.write(try Self.encoder().encode(File(leads: list)), to: Self.fileName)
        }
    }
}
