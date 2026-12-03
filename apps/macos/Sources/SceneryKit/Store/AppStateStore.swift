import Foundation

/// The app's own small state (`app-state.json`). Absent until first saved.
public struct AppState: Codable, Equatable {
    public var schema = 1
    public var questionAnswered = false

    public init(schema: Int = 1, questionAnswered: Bool = false) {
        self.schema = schema
        self.questionAnswered = questionAnswered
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
