import Foundation

/// `scenery local archive --json`, schema 1: the tools removed from this Mac that can be added back (their backup
/// is still there), newest removal first. Read-only; exit 0, or 1 when the runner's data cannot be read.
public struct LocalArchiveReport: Codable, Equatable {
    public let schema: Int
    public let command: String
    public let presence: Presence
    public let items: [ArchivedTool]

    public init(schema: Int = 1, command: String = "archive", presence: Presence, items: [ArchivedTool]) {
        self.schema = schema
        self.command = command
        self.presence = presence
        self.items = items
    }
}

/// One removed tool in the Archive.
public struct ArchivedTool: Codable, Equatable, Identifiable {
    /// The id `scenery local restore-one` takes.
    public let id: String
    public let kind: ItemKind
    public let name: String
    /// RFC 3339; nil when the runner does not know.
    public let removedAt: String?
    /// The `~`-masked backup folder.
    public let backup: String

    public init(id: String, kind: ItemKind, name: String, removedAt: String?, backup: String) {
        self.id = id
        self.kind = kind
        self.name = name
        self.removedAt = removedAt
        self.backup = backup
    }

    public var removedDate: Date? { removedAt.flatMap(RunnerJSON.parseDate) }
}
