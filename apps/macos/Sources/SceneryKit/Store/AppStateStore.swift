import Foundation

/// The app's own small state (`app-state.json`). Absent until first saved.
/// Written only after a user action (never at launch).
public struct AppState: Codable, Equatable {
    public var schema = 1
    /// Failing tools the user chose to turn on: item id -> content hash at that time
    /// (empty when the runner gave none). A Refresh leaves such a tool on until its content changes.
    public var acceptedFailing: [String: String] = [:]

    public init(schema: Int = 1, acceptedFailing: [String: String] = [:]) {
        self.schema = schema
        self.acceptedFailing = acceptedFailing
    }

    private enum CodingKeys: String, CodingKey { case schema, acceptedFailing }

    /// Tolerant: a file from an older app (with keys this app no longer uses) still decodes.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schema = try c.decodeIfPresent(Int.self, forKey: .schema) ?? 1
        acceptedFailing = try c.decodeIfPresent([String: String].self, forKey: .acceptedFailing) ?? [:]
    }
}

public final class AppStateStore {
    static let fileName = "app-state.json"
    private let folder: AppFolder

    public init(folder: AppFolder) {
        self.folder = folder
    }

    /// The defaults when the file is missing or unreadable.
    public func load() -> AppState {
        let file = folder.url.appendingPathComponent(Self.fileName)
        guard let data = try? Data(contentsOf: file),
              let state = try? JSONDecoder().decode(AppState.self, from: data), state.schema == 1
        else { return AppState() }
        return state
    }

    public func save(_ state: AppState) throws {
        _ = try folder.write(try JSONEncoder().encode(state), to: Self.fileName)
    }

    public func delete() throws {
        try folder.remove(Self.fileName)
    }
}
