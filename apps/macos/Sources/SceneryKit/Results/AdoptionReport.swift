import Foundation

/// A tool named in the adoption report: its name and every copy's id (the first opens its detail page).
public struct ReportTool: Equatable, Identifiable {
    public let ids: [String]
    public let name: String
    public var id: String { ids.first ?? name }

    public init(ids: [String], name: String) {
        self.ids = ids
        self.name = name
    }
}

/// What the last automatic run did, for the card at the top of the results.
public struct AdoptionReport: Equatable {
    /// Skills Scenery now manages because of this run.
    public var adopted: [ReportTool]
    /// Tools turned off because they failed the basic check.
    public var turnedOff: [ReportTool]
    /// Differing copies the run left alone for the user to choose between.
    public var needsChoice: [ReportTool]
    /// `~`-masked folder that holds the backups of the originals (nil when none was named).
    public var backupFolder: String?
    /// MCP servers found on this Mac (listed only). Set when the report is shown.
    public var mcpCount: Int

    public init(adopted: [ReportTool], turnedOff: [ReportTool], needsChoice: [ReportTool],
                backupFolder: String?, mcpCount: Int) {
        self.adopted = adopted
        self.turnedOff = turnedOff
        self.needsChoice = needsChoice
        self.backupFolder = backupFolder
        self.mcpCount = mcpCount
    }

    public var isEmpty: Bool { adopted.isEmpty && turnedOff.isEmpty && needsChoice.isEmpty }
}

public enum BackupLocation {
    /// The runner's manage messages name where each original went
    /// (`... backed up at ~/Library/Application Support/Scenery/restore-backups/<ts>/adopted/<name>.`).
    /// This is the folder all of those share, `~`-masked; nil when no message names one.
    public static func commonFolder(of messages: [String]) -> String? {
        let parents = messages.compactMap(path).map { parent(of: $0) }
        guard var common = parents.first.map({ $0.split(separator: "/", omittingEmptySubsequences: false).map(String.init) })
        else { return nil }
        for p in parents.dropFirst() {
            let parts = p.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
            var n = 0
            while n < common.count, n < parts.count, common[n] == parts[n] { n += 1 }
            common = Array(common[..<n])
        }
        let joined = common.joined(separator: "/")
        return joined.contains("restore-backups") ? joined : nil
    }

    /// The backup path in one message: from its `~/` (or `/`) start through the end of the
    /// word after `restore-backups/`, without the sentence's full stop.
    static func path(_ message: String) -> String? {
        guard let marker = message.range(of: "restore-backups/") else { return nil }
        let head = message[..<marker.lowerBound]
        guard let start = head.range(of: "~/", options: .backwards)?.lowerBound
            ?? head.range(of: " /", options: .backwards).map({ message.index(after: $0.lowerBound) })
        else { return nil }
        let tail = message[marker.upperBound...]
        let end = tail.firstIndex { $0 == " " || $0 == "\n" } ?? tail.endIndex
        var text = String(message[start..<end])
        while text.hasSuffix(".") || text.hasSuffix(",") { text.removeLast() }
        return text
    }

    private static func parent(of path: String) -> String {
        guard let slash = path.lastIndex(of: "/") else { return path }
        return String(path[..<slash])
    }
}
