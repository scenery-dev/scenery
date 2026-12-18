import Foundation

/// One row of the Archive: name, kind, when it was removed, and the Add back button.
public struct ArchiveRow: Equatable, Identifiable {
    /// The id `scenery local restore-one` takes.
    public let id: String
    public let name: String
    public let kindLabel: String
    /// "2 days ago" (the Removed column).
    public let removedText: String
    /// The removal time in full, for the hover text; empty when it is not known.
    public let removedHelp: String
    /// The `~`-masked backup folder; empty when not known.
    public let backup: String
    /// When it was removed, for sorting; nil when not known.
    public let removedDate: Date?

    public init(id: String, name: String, kindLabel: String, removedText: String, removedHelp: String,
                backup: String = "", removedDate: Date? = nil) {
        self.backup = backup
        self.removedDate = removedDate
        self.id = id
        self.name = name
        self.kindLabel = kindLabel
        self.removedText = removedText
        self.removedHelp = removedHelp
    }
}

public enum ArchivePresenter {
    /// The runner's list as rows, in its order (newest removal first).
    public static func rows(_ report: LocalArchiveReport, now: Date = Date()) -> [ArchiveRow] {
        report.items.map { item in
            ArchiveRow(id: item.id, name: item.name, kindLabel: RowPresenter.kindLabel(item.kind),
                       removedText: removedText(item.removedDate, now: now),
                       removedHelp: item.removedDate.map(absolute) ?? "",
                       backup: item.backup, removedDate: item.removedDate)
        }
    }

    /// "2 days ago"; under a minute (or a time a little ahead of this clock) "Just now".
    static func removedText(_ date: Date?, now: Date) -> String {
        guard let date else { return Copy.text(.archiveRemovedUnknown) }
        if now.timeIntervalSince(date) < 60 { return Copy.text(.archiveRemovedJustNow) }
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        return Copy.format(.archiveRemovedAt, formatter.localizedString(for: date, relativeTo: now))
    }

    private static func absolute(_ date: Date) -> String {
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .short
        return formatter.string(from: date)
    }
}
