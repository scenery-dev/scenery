import Foundation

/// The last market report, kept in `market-list.json` so the catalog shows
/// at launch without running a command. Written only after a market command.
public final class MarketStore {
    static let fileName = "market-list.json"
    private let folder: AppFolder

    public init(folder: AppFolder) {
        self.folder = folder
    }

    /// Nil when the file is missing, unreadable, or not schema 1.
    public func load() -> MarketReport? {
        let file = folder.url.appendingPathComponent(Self.fileName)
        guard let data = try? Data(contentsOf: file),
              let report = try? RunnerJSON.decoder().decode(MarketReport.self, from: data), report.schema == 1
        else { return nil }
        return report
    }

    public func save(_ report: MarketReport) throws {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        _ = try folder.write(try encoder.encode(report), to: Self.fileName)
    }

    public func delete() throws {
        try folder.remove(Self.fileName)
    }
}
