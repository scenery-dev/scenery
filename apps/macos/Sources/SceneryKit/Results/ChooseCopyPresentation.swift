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
        /// The user's own copy that Scenery keeps in sync (the other copies are held strays).
        public let synced: Bool
        /// The basic check's word for this copy ("No findings", "Critical"...).
        public let check: StatusWord

        public init(id: String, client: String, path: String, modified: Date?, synced: Bool = false,
                    check: StatusWord = CheckWord.make(.none)) {
            self.check = check
            self.id = id
            self.client = client
            self.path = path
            self.modified = modified
            self.synced = synced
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
                Candidate(id: $0.id, client: ResultsSections.clientTitle($0.client), path: $0.path, modified: modified($0),
                          synced: $0.sync?.state == .synced && $0.sync?.own == true,
                          check: CheckWord.make(RowPresenter.make($0, managementAllowed: true).verdict))
            })
    }

    /// The folder on this Mac for a `~`-masked path.
    static func expand(_ path: String, home: URL) -> URL {
        path.hasPrefix("~/") ? home.appendingPathComponent(String(path.dropFirst(2))) : URL(fileURLWithPath: path)
    }

    /// Where Show in Finder goes for a `~`-masked (or absolute) path: the item itself when it is there, else the
    /// nearest folder above it that is (the item was moved or removed), else nothing (it says so in words).
    /// Finder's own call does nothing for a path that does not exist, so every Show in Finder goes through this.
    public enum RevealPlace: Equatable {
        case item(URL)
        case nearestFolder(URL)
        case gone
    }

    public static func revealPlace(_ path: String, home: URL,
                                   exists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) }) -> RevealPlace {
        let url = expand(path, home: home).standardizedFileURL
        if exists(url.path) { return .item(url) }
        var parent = url.deletingLastPathComponent()
        while parent.path != "/", !parent.path.isEmpty {
            if exists(parent.path) { return .nearestFolder(URL(fileURLWithPath: parent.path, isDirectory: true)) }
            parent = parent.deletingLastPathComponent()
        }
        return .gone
    }

    /// One copy is the user's own synced copy: only it can be kept (the runner refuses a stray).
    public var isMixed: Bool { copies.contains { $0.synced } }

    /// Whether this copy offers "Keep this one".
    public func canKeep(_ copy: Candidate) -> Bool { !isMixed || copy.synced }

    /// More than one copy would be set aside (three or more differ).
    public var hasSeveralOthers: Bool { copies.count > 2 }

    /// Read-only, for display: the newest modification date among the regular files in the copy's tree, hidden files and folders left out. A copy that
    /// is a link reports its target's files; links inside the tree are not followed; the walk stops after `limit`
    /// entries and uses the newest seen so far. Nil when nothing readable is there.
    public static func diskModified(_ url: URL, limit: Int = 2_000) -> Date? {
        let keys: [URLResourceKey] = [.isRegularFileKey, .isSymbolicLinkKey, .contentModificationDateKey]
        let root = url.resolvingSymlinksInPath()
        func date(_ u: URL) -> Date? {
            guard let v = try? u.resourceValues(forKeys: Set(keys)), v.isSymbolicLink != true, v.isRegularFile == true
            else { return nil }
            return v.contentModificationDate
        }
        if let own = date(root) { return own }
        guard let walker = FileManager.default.enumerator(
            at: root, includingPropertiesForKeys: keys, options: [.skipsHiddenFiles], errorHandler: { _, _ in true })
        else { return nil }
        var newest: Date?
        var seen = 0
        for case let entry as URL in walker {
            // Scenery's sidecar, `.DS_Store` and `.git` are not the user's edits: skip any name starting with a dot
            // (`.skipsHiddenFiles` also honours the hidden flag, the name check does not depend on it).
            if entry.lastPathComponent.hasPrefix(".") {
                walker.skipDescendants()
                continue
            }
            seen += 1
            if seen > limit { break }
            if let d = date(entry), newest.map({ d > $0 }) ?? true { newest = d }
        }
        return newest
    }
}
