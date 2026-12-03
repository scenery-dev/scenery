import Foundation

/// "Enable in progress", written before `scenery daemon install` runs.
/// It survives a quit or crash, so the app can always tell whether the
/// agent on this Mac is one it installed for a sign-in that never finished.
public struct EnableRecord: Codable, Equatable {
    public var schema = 1
    /// A runner (agent plist or full-runner presence) was there before the app started the flow.
    public var agentExisted: Bool

    public init(agentExisted: Bool) {
        self.agentExisted = agentExisted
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
