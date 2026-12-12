import Foundation

/// What the "Choose the copy to keep" sheet shows: the copies of one tool that differ.
/// (`Candidate` is the brief's per-copy `Copy`; `Copy` is already the app's text catalogue.)
public struct ChooseCopyPresentation: Equatable {
    public struct Candidate: Equatable {
        public let id: String
        /// The client's display name, as the detail page's "Installed in" list shows it.
        public let client: String
        /// `~`-masked, as the scan reports it.
        public let path: String
        /// The folder's modification date, read from disk for display only; nil when unreadable.
        public let modified: Date?

        public init(id: String, client: String, path: String, modified: Date?) {
            self.id = id
            self.client = client
            self.path = path
            self.modified = modified
        }
    }

    public let name: String
    public let copies: [Candidate]

    public init(name: String, copies: [Candidate]) {
        self.name = name
        self.copies = copies
    }

    /// The copies of `ids` that are in the scan, sorted by id; nil when fewer than two remain.
    public static func make(ids: [String], items: [InventoryItem], modified: (InventoryItem) -> Date?) -> ChooseCopyPresentation? {
        let byId = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let found = Set(ids).sorted().compactMap { byId[$0] }
        guard found.count >= 2, let first = found.first else { return nil }
        return ChooseCopyPresentation(
            name: first.name,
            copies: found.map {
                Candidate(id: $0.id, client: ResultsSections.clientTitle($0.client), path: $0.path, modified: modified($0))
            })
    }

    /// The folder on this Mac for a `~`-masked path.
    static func expand(_ path: String, home: URL) -> URL {
        path.hasPrefix("~/") ? home.appendingPathComponent(String(path.dropFirst(2))) : URL(fileURLWithPath: path)
    }

    /// Read-only: the modification date of the folder, nil when it cannot be read.
    public static func diskModified(_ url: URL) -> Date? {
        (try? FileManager.default.attributesOfItem(atPath: url.path))?[.modificationDate] as? Date
    }
}
