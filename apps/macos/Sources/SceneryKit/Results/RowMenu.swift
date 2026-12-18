import Foundation

public enum RowMenuAction: Equatable {
    case open, showInFinder, row(RowAction), addBack, install, undo
    /// A line between groups; its entry has no title.
    case separator
}

public struct RowMenuEntry: Equatable {
    public let action: RowMenuAction
    public let title: String
    public let enabled: Bool
    public let destructive: Bool
    public let disabledReason: String?

    public init(_ action: RowMenuAction, _ title: String, enabled: Bool = true, destructive: Bool = false,
                disabledReason: String? = nil) {
        self.action = action
        self.title = title
        self.enabled = enabled
        self.destructive = destructive
        self.disabledReason = disabledReason
    }

    public static let separator = RowMenuEntry(.separator, "")
}

/// What a row's menu (right-click, "..." and the Tool menu) offers for one row or a selection, and what the
/// Delete key does. Pure.
public enum RowMenu {
    /// The row's own fixes, in menu order. Share with team and the Teams lock are not offered here.
    private static let fixes: [RowAction] = [.turnOn, .manage, .chooseCopy, .compareCopy, .useCopy, .removeDuplicate,
                                             .update, .finishInstall]

    static func title(_ action: RowAction) -> String {
        switch action {
        case .turnOn: return Copy.text(.turnOnEllipsis)
        case .manage: return Copy.text(.manageEllipsis)
        case .chooseCopy: return Copy.text(.chooseCopy)
        case .compareCopy: return Copy.text(.compareCopy)
        case .useCopy: return Copy.text(.useCopy)
        case .removeDuplicate: return Copy.text(.removeDuplicateEllipsis)
        case .update: return Copy.text(.catalogUpdateEllipsis)
        case .finishInstall: return Copy.text(.pluginFinishInstall)
        case .openInPortal: return Copy.text(.rowMenuOpenInPortal)
        default: return ""
        }
    }

    /// `removeAsks` says a confirmation follows Remove (the model knows: Teams, the Marketplace, a mix); it
    /// defaults to Teams mode.
    public static func entries(for rows: [RowPresentation], teamsMode: Bool, removeAsks: Bool? = nil) -> [RowMenuEntry] {
        guard !rows.isEmpty else { return [] }
        let asks = removeAsks ?? teamsMode
        let ellipsis = asks ? "\u{2026}" : ""
        let shared = rows.dropFirst().reduce(Set(rows[0].actions)) { $0.intersection($1.actions) }
        var groups: [[RowMenuEntry]] = [[
            RowMenuEntry(.open, Copy.text(.rowMenuOpen)),
            RowMenuEntry(.showInFinder, Copy.text(.showInFinder), enabled: rows.contains { !$0.path.isEmpty }),
        ]]
        var middle = fixes.filter(shared.contains).map { RowMenuEntry(.row($0), title($0)) }
        if shared.contains(.openInPortal) { middle.append(RowMenuEntry(.row(.openInPortal), title(.openInPortal))) }
        groups.append(middle)
        if rows.count == 1, let row = rows.first {
            if row.actions.contains(.remove) {
                groups.append([RowMenuEntry(.row(.remove), Copy.text(.remove) + ellipsis, destructive: true)])
            } else {
                groups.append([RowMenuEntry(.row(.remove), Copy.text(.remove), enabled: false, destructive: true,
                                            disabledReason: notRemovableReason(row))])
            }
        } else {
            let n = rows.filter { $0.actions.contains(.remove) }.count
            if n > 0 {
                let text = n == 1 ? Copy.text(.rowMenuRemoveOne) : Copy.format(.rowMenuRemoveMany, n)
                groups.append([RowMenuEntry(.row(.remove), text + ellipsis, destructive: true)])
            }
        }
        var out: [RowMenuEntry] = []
        for group in groups where !group.isEmpty {
            if !out.isEmpty { out.append(.separator) }
            out.append(contentsOf: group)
        }
        return out
    }

    /// An Archive row's menu: Add back and the backup folder (dimmed when the row names none), or (after Add back)
    /// Undo.
    public static func archiveEntries(canUndo: Bool, hasBackup: Bool = true) -> [RowMenuEntry] {
        if canUndo { return [RowMenuEntry(.undo, Copy.text(.undo))] }
        return [RowMenuEntry(.addBack, Copy.text(.archiveAddBack)),
                RowMenuEntry(.showInFinder, Copy.text(.showBackupInFinder), enabled: hasBackup)]
    }

    /// The Archive menu for a whole selection (right-click, "...", the Tool menu): Add back over the tools still in
    /// the Archive (named with their count when several) and the backup folder, or Undo when only tools added back
    /// are selected. Remove is never offered here.
    public static func archiveSelectionEntries(archived: Int, addedBack: Int, withBackup: Int) -> [RowMenuEntry] {
        guard archived > 0 else { return addedBack > 0 ? [RowMenuEntry(.undo, Copy.text(.undo))] : [] }
        let title = archived == 1 ? Copy.text(.archiveAddBack) : Copy.format(.archiveAddBackMany, archived)
        return [RowMenuEntry(.addBack, title),
                RowMenuEntry(.showInFinder, Copy.text(.showBackupInFinder), enabled: withBackup > 0)]
    }

    /// A tool removed with Undo still offered: its menu is Undo.
    public static func removedEntries(canUndo: Bool) -> [RowMenuEntry] {
        [RowMenuEntry(.undo, Copy.text(.undo), enabled: canUndo)]
    }

    private static func notRemovableReason(_ row: RowPresentation) -> String {
        Copy.text(row.kind == .plugin ? .detailNotRemovableClaudePlugin : .detailNotRemovableClient)
    }

    /// What Delete (or Command-Delete) removes from the selected rows: the removable ones, with how many tools.
    /// Nil when none can be removed (the table beeps).
    public static func deleteKeyAction(for rows: [RowPresentation], teamsMode: Bool) -> (ids: [String], count: Int)? {
        let removable = rows.filter { $0.actions.contains(.remove) }
        guard !removable.isEmpty else { return nil }
        return (removable.flatMap(\.ids), removable.count)
    }
}
