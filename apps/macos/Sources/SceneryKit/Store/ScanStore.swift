import Foundation

public struct SavedScan: Equatable {
    public let snapshot: InventorySnapshot
    public let fileURL: URL

    public init(snapshot: InventorySnapshot, fileURL: URL) {
        self.snapshot = snapshot
        self.fileURL = fileURL
    }
}

/// The last scan, kept as the runner's own bytes in `last-inventory.json`
/// (later passed back to `scenery local manage --from`).
public final class ScanStore {
    static let fileName = "last-inventory.json"
    private let folder: AppFolder

    public init(folder: AppFolder) {
        self.folder = folder
    }

    public var fileURL: URL { folder.url.appendingPathComponent(Self.fileName) }

    /// Nil when the file is missing, unreadable, or not schema 1.
    public func load() -> SavedScan? {
        guard let raw = try? Data(contentsOf: fileURL),
              let inventory = try? RunnerJSON.decoder().decode(Inventory.self, from: raw),
              inventory.schema == 1
        else { return nil }
        return SavedScan(snapshot: InventorySnapshot(inventory: inventory, raw: raw), fileURL: fileURL)
    }

    public func save(_ snapshot: InventorySnapshot) throws -> SavedScan {
        let file = try folder.write(snapshot.raw, to: Self.fileName)
        return SavedScan(snapshot: snapshot, fileURL: file)
    }

    public func delete() throws {
        try folder.remove(Self.fileName)
    }
}
