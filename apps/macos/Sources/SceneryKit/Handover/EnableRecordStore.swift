import Foundation

/// "Enable in progress", written before `scenery daemon install` runs.
/// It survives a quit or crash, so the app can always tell whether the
/// agent on this Mac is one it installed for a sign-in that never finished.
public struct EnableRecord: Codable, Equatable {
    public var schema = 1
    /// A runner (agent plist or full-runner presence) was there before the app started the flow.
    public var agentExisted: Bool

    /// The Enable this record belongs to finished: the Mac signed in. Set at
    /// that point only; a record file without the key reads false.
    public var completed = false

    public init(agentExisted: Bool, completed: Bool = false) {
        self.agentExisted = agentExisted
        self.completed = completed
    }

    enum CodingKeys: String, CodingKey { case schema, agentExisted, completed }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schema = try c.decode(Int.self, forKey: .schema)
        agentExisted = try c.decode(Bool.self, forKey: .agentExisted)
        completed = try c.decodeIfPresent(Bool.self, forKey: .completed) ?? false
    }

    /// The agent is the app's to remove.
    public var appInstalledAgent: Bool { !agentExisted }
}

/// `enable-in-progress.json` in the app's own folder; absent unless an
/// Enable is unfinished. With no folder it is kept in memory only.
public final class EnableRecordStore {
    static let fileName = "enable-in-progress.json"
    private let folder: AppFolder?
    private var memory: EnableRecord?

    public init(folder: AppFolder?) {
        self.folder = folder
    }

    /// Nil when there is none or it cannot be read.
    public func load() -> EnableRecord? {
        guard let folder else { return memory }
        guard let data = try? Data(contentsOf: folder.url.appendingPathComponent(Self.fileName)),
              let record = try? JSONDecoder().decode(EnableRecord.self, from: data), record.schema == 1
        else { return nil }
        return record
    }

    public func save(_ record: EnableRecord) throws {
        guard let folder else {
            memory = record
            return
        }
        _ = try folder.write(try JSONEncoder().encode(record), to: Self.fileName)
    }

    public func clear() throws {
        guard let folder else {
            memory = nil
            return
        }
        try folder.remove(Self.fileName)
    }
}

public enum AppAgentRemoval: Equatable { case removed, nothingToRemove, failed, refused, notTheApps }

/// The one rule for taking the background agent off this Mac, shared by a
/// failed Enable and by Sign out: only an agent the record says the app
/// installed is removed.
public enum AppAgent {
    /// Removes the agent when the record says the app installed it. The
    /// record is cleared unless the removal failed (exit 1, or no answer),
    /// which keeps it for a retry or the next launch. A refusal (exit 2: not
    /// a per-user agent) clears it without claiming anything was removed. No
    /// record: nothing is the app's, nothing is run.
    public static func removeIfAppInstalled(records: EnableRecordStore, client: HandoverClient) async -> AppAgentRemoval {
        guard let record = records.load() else { return .notTheApps }
        return await removeIfAppInstalled(record, records: records, client: client)
    }

    static func removeIfAppInstalled(_ record: EnableRecord, records: EnableRecordStore,
                                     client: HandoverClient) async -> AppAgentRemoval {
        guard record.appInstalledAgent else {
            try? records.clear()
            return .notTheApps
        }
        guard let removal = try? await client.removeAgentAfterFailedSignIn() else { return .failed }
        switch removal.outcome {
        case .failed: return .failed
        case .removed: try? records.clear(); return .removed
        case .nothingToRemove: try? records.clear(); return .nothingToRemove
        case .refused: try? records.clear(); return .refused
        }
    }
}
