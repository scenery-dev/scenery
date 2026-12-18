import Foundation

/// One line of the bell popover: the tool, its one fix button and its Why. The rows are `ActionNeededRow`s, so the
/// button and the action are the Action needed page's own.
public struct BellRow: Equatable, Identifiable {
    public let id: String
    public let row: ActionNeededRow
    /// Free mode draws the Why with its status dot (as the page does); Teams shows plain text.
    public let showsDot: Bool
    public var name: String { row.name }
    public var kindLabel: String { row.kindLabel }
    public var button: ActionNeededButton? { row.button }
    public var why: StatusWord { row.why }
}

/// What the toolbar bell and its popover show. Pure: built from `AppModel.actionNeededRows` (the one source of the
/// sidebar-era count, the menu bar's N and the Action needed page).
public struct ActionNeededBell: Equatable {
    /// The most rows the popover lists; more than this and the last line is "Show all N".
    public static let rowLimit = 5

    /// The badge number: the count, hidden (nil) at 0.
    public let badgeCount: Int?
    /// Up to `rowLimit` rows, in the page's order (name, ascending).
    public let rows: [BellRow]
    /// "Show all N" when more than `rowLimit` wait, else nil.
    public let showAllTitle: String?
    /// The single line shown when nothing waits, else nil.
    public let emptyLine: String?
    /// The count as VoiceOver reads it: "3 waiting", "No action needed".
    public let accessibilityValue: String

    public static var label: String { Copy.text(.bellLabel) }

    public init(_ waiting: [ActionNeededRow], teamsMode: Bool) {
        let total = waiting.count
        // The same order the Action needed page opens in: name, ascending; the presenter's order breaks ties.
        let ordered = waiting.enumerated().sorted { a, b in
            let order = a.element.name.localizedStandardCompare(b.element.name)
            return order == .orderedSame ? a.offset < b.offset : order == .orderedAscending
        }.map(\.element)
        badgeCount = total > 0 ? total : nil
        rows = ordered.prefix(Self.rowLimit).map { BellRow(id: $0.id, row: $0, showsDot: !teamsMode) }
        showAllTitle = total > Self.rowLimit ? Copy.format(.bellShowAll, total) : nil
        emptyLine = total == 0 ? Copy.text(.menuBarNothingNeedsYou) : nil
        accessibilityValue = total == 0 ? Copy.text(.menuBarNothingNeedsYou)
            : total == 1 ? Copy.text(.bellWaitingOne) : Copy.format(.bellWaitingMany, total)
    }
}
