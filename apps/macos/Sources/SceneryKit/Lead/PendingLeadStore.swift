import Foundation

/// Leads that could not be sent, kept in the app's own folder
/// (`pending-leads.json`) and tried once more on the next launch.
public final class PendingLeadStore {
    static let fileName = "pending-leads.json"
    static let limit = 5
    private let folder: AppFolder

    private struct File: Codable {
        var schema = 1
        var leads: [LeadPayload]
    }

    public init(folder: AppFolder) {
        self.folder = folder
    }

    /// Reading creates nothing. A missing or unreadable file is an empty list.
    public func all() -> [LeadPayload] {
        let file = folder.url.appendingPathComponent(Self.fileName)
        guard let data = try? Data(contentsOf: file),
              let parsed = try? JSONDecoder().decode(File.self, from: data), parsed.schema == 1
        else { return [] }
        return parsed.leads
    }

    /// Appends; past 5 the oldest are dropped.
    public func add(_ p: LeadPayload) throws {
        try write(Array((all() + [p]).suffix(Self.limit)))
    }

    public func remove(_ p: LeadPayload) throws {
        var leads = all()
        guard let i = leads.firstIndex(of: p) else { return }
        leads.remove(at: i)
        try write(leads)
    }

    private func write(_ leads: [LeadPayload]) throws {
        if leads.isEmpty {
            try folder.remove(Self.fileName)
        } else {
            _ = try folder.write(try JSONEncoder().encode(File(leads: leads)), to: Self.fileName)
        }
    }
}
