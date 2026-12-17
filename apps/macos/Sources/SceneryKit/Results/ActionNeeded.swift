import Foundation

/// The one button an Action needed row offers.
public enum ActionNeededButton: Equatable {
    /// Opens the tool's page (findings, how to fix, Turn on, Remove).
    case details
    /// Free mode: a found skill Scenery has not added (`local manage`).
    case addToScenery
    /// Free mode: a found skill whose copies differ; runs the same manage, which opens the choose-a-copy sheet.
    case chooseCopy
    /// Teams mode: a held duplicate; opens the compare sheet.
    case compare

    public var title: String {
        switch self {
        case .details: return Copy.text(.details)
        case .addToScenery: return Copy.text(.manageEllipsis)
        case .chooseCopy: return Copy.text(.actionChooseCopy)
        case .compare: return Copy.text(.actionCompare)
        }
    }
}

/// One row of Action needed: mark, name, kind, one line saying why, one button.
public struct ActionNeededRow: Equatable, Identifiable {
    public let id: String
    /// Every copy of the tool (the button acts on all of them).
    public let ids: [String]
    public let name: String
    public let kindLabel: String
    public let mark: RowMark
    public let markHelp: String
    /// One short sentence.
    public let reason: String
    /// Nil only for a Teams item the last scan does not list (nothing to open yet).
    public let button: ActionNeededButton?
    /// The typed Status and Check words (the row's own, `RowPresentation.status` and `.check`).
    public let status: StatusWord
    public let check: StatusWord

    public init(id: String, ids: [String], name: String, kindLabel: String, mark: RowMark, markHelp: String,
                reason: String, button: ActionNeededButton?, status: StatusWord = ToolStatus.empty,
                check: StatusWord = CheckWord.make(.none)) {
        self.id = id
        self.ids = ids
        self.name = name
        self.kindLabel = kindLabel
        self.mark = mark
        self.markHelp = markHelp
        self.reason = reason
        self.button = button
        self.status = status
        self.check = check
    }
}

/// What waits for the user, in both modes. ONE definition: the sidebar row's count, the menu bar's number and the
/// Action needed list all come from `rows`.
///
/// - Teams: what `scenery sync attention` lists (`NeedsYou`), plus every tool IT blocked (it is not in All tools), plus
///   every listed tool whose mark is a warning or critical; each tool once.
/// - Free: skills found and not added yet (copies differ, or found since the last Refresh), tools turned off earlier
///   (before the app stopped turning failing tools off), and tools with a check finding.
public enum ActionNeeded {
    /// The tint of the sidebar count's badge: critical when any row is critical, a warning otherwise, none when
    /// nothing needs the user.
    public static func badge(_ rows: [ActionNeededRow]) -> RowMark? {
        if rows.isEmpty { return nil }
        return rows.contains { $0.mark == .critical } ? .critical : .warning
    }

    public static func rows(_ inventory: Inventory, teamsMode: Bool, managementAllowed: Bool,
                            actionsAllowed: Bool = true, unmanageable: Set<String> = [],
                            market: [String: PluginMarketState] = [:], attention: [SyncAttentionItem] = [],
                            conflicted: Set<String> = []) -> [ActionNeededRow] {
        let visible = ResultsSections.visible(inventory)
        let out = teamsMode
            ? teamsRows(visible, full: inventory, actionsAllowed: actionsAllowed, market: market,
                        attention: attention)
            : freeRows(visible, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                       unmanageable: unmanageable, market: market, conflicted: conflicted)
        // Critical first, then warnings, then the rest; the list's own order within each.
        return out.enumerated().sorted { a, b in
            a.element.mark.severity != b.element.mark.severity
                ? a.element.mark.severity > b.element.mark.severity : a.offset < b.offset
        }.map(\.element)
    }

    private static func teamsRows(_ visible: Inventory, full: Inventory, actionsAllowed: Bool, market: [String: PluginMarketState],
                                  attention: [SyncAttentionItem]) -> [ActionNeededRow] {
        let blocked = visible.syncUnavailable ? [] : visible.items.filter { $0.sync?.state == .blocked }
        let all = Set(full.items.map(\.id))
        var keys = NeedsYou.toolKeys(attention, in: full)
        keys.formUnion(blocked.map(ResultsSections.toolKey))
        // Every tool whose mark is an alert: the list agrees with the marks. A plugin the user switched off in their
        // client is their choice and never waits here.
        let shown = visible.items.filter { !ResultsSections.isSwitchedOffByUser($0) }
        let shownInventory = Inventory(schema: visible.schema, runnerVersion: visible.runnerVersion,
                                       scannedAt: visible.scannedAt, items: shown, syncUnavailable: visible.syncUnavailable)
        let shownByID = Dictionary(shown.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        for row in ResultsSections.rows(shownInventory, managementAllowed: false, actionsAllowed: actionsAllowed,
                                        market: market, teamsMode: true) where row.mark.isAlert {
            keys.formUnion(row.ids.compactMap { shownByID[$0] }.map(ResultsSections.toolKey))
        }
        // A Scenery-installed plugin switched off in Claude Code is not an alert by its sync state alone.
        keys.formUnion(visible.items.filter(ResultsSections.isSwitchedOffSceneryPlugin).map(ResultsSections.toolKey))
        let items = visible.items.filter { keys.contains(ResultsSections.toolKey($0)) }
        let subset = Inventory(schema: visible.schema, runnerVersion: visible.runnerVersion, scannedAt: visible.scannedAt,
                               items: items, syncUnavailable: visible.syncUnavailable)
        let byID = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let attentionByID = Dictionary(attention.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        var out: [ActionNeededRow] = []
        for row in ResultsSections.rows(subset, managementAllowed: false, actionsAllowed: actionsAllowed,
                                        market: market, teamsMode: true) {
            let isBlocked = row.ids.contains { byID[$0]?.sync?.state == .blocked }
            // The attention item's own state and reason win (it is the runner's source of truth).
            let listed = row.ids.compactMap { attentionByID[$0] }.first
            let sync = listed.map { ItemSync(state: $0.state, reason: $0.reason, own: false) } ?? row.sync
            var mark = isBlocked ? RowMark.critical : RowMark.teams(sync)
            if !mark.isAlert { mark = .warning }
            let switchedOff = !isBlocked && listed == nil && row.ids.compactMap { byID[$0] }
                .contains(where: ResultsSections.isSwitchedOffSceneryPlugin)
            var words = isBlocked ? Copy.text(.actionWhyBlocked) : sentence(TeamsStatePresenter.reason(sync))
            if switchedOff { words = Copy.text(.actionWhySwitchedOff) }
            out.append(ActionNeededRow(
                id: row.id, ids: row.ids, name: row.name, kindLabel: row.kindLabel, mark: mark,
                markHelp: RowMark.help(mark, reason: isBlocked ? Copy.text(.syncReasonBlocked) : TeamsStatePresenter.reason(sync)),
                reason: words, button: row.actions.contains(.compareCopy) ? .compare : .details,
                status: listed != nil ? ToolStatus.teams(sync) : row.status, check: row.check))
        }
        // An attention item the scan does not list yet still counts; there is no page to open for it.
        let listedKeys = Set(items.map(ResultsSections.toolKey))
        var seen = Set<String>()
        for item in attention {
            let key = [item.kind.rawValue, item.name, ""].joined(separator: "\u{1F}")
            // A protected item is never listed (`NeedsYou` leaves it out too).
            guard !all.contains(item.id), !listedKeys.contains(key), seen.insert(key).inserted else { continue }
            let sync = ItemSync(state: item.state, reason: item.reason, own: false)
            var mark = RowMark.teams(sync)
            if !mark.isAlert { mark = .warning }
            out.append(ActionNeededRow(
                id: item.id, ids: [item.id], name: item.name, kindLabel: kindLabel(item.kind), mark: mark,
                markHelp: RowMark.help(mark, reason: TeamsStatePresenter.reason(sync)),
                reason: item.state == .blocked ? Copy.text(.actionWhyBlocked) : sentence(TeamsStatePresenter.reason(sync)),
                button: nil, status: ToolStatus.teams(sync), check: CheckWord.make(.notChecked)))
        }
        return out
    }

    private static func freeRows(_ visible: Inventory, managementAllowed: Bool, actionsAllowed: Bool,
                                 unmanageable: Set<String>, market: [String: PluginMarketState],
                                 conflicted: Set<String>) -> [ActionNeededRow] {
        let byID = Dictionary(visible.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        var out: [ActionNeededRow] = []
        for row in ResultsSections.rows(visible, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                                        unmanageable: unmanageable, market: market, teamsMode: false) {
            let items = row.ids.compactMap { byID[$0] }
            // A plugin switched off in the client is the user's choice: not listed anywhere while it is off.
            if items.allSatisfy(ResultsSections.isSwitchedOffByUser) { continue }
            var notAdded = items.filter {
                ResultsSections.isNotAddedYet($0, managementAllowed: managementAllowed, unmanageable: unmanageable)
            }
            // A skill Scenery already manages: an unmanaged copy with the same content is no problem; a different
            // one is a warning, not "not added yet".
            let managed = items.filter { $0.kind == .skill && $0.state == .managed && !$0.protected }
            let copyDiffers = !managed.isEmpty
            if copyDiffers {
                notAdded = ResultsSections.differingCopies(items, managed: managed, managementAllowed: managementAllowed,
                                                           unmanageable: unmanageable)
            }
            func make(_ mark: RowMark, _ help: String, _ reason: String, _ button: ActionNeededButton) -> ActionNeededRow {
                ActionNeededRow(id: row.id, ids: row.ids, name: row.name, kindLabel: row.kindLabel, mark: mark,
                                markHelp: help, reason: reason, button: button, status: row.status, check: row.check)
            }
            if copyDiffers, !notAdded.isEmpty, row.actions.contains(.manage) {
                let help = RowMark.help(.warning, reason: Copy.text(.actionWhyCopyDiffers))
                out.append(make(row.mark.isAlert ? row.mark : .warning, row.mark.isAlert ? row.markHelp : help,
                                row.failing ? findingReason(items) : Copy.text(.actionWhyCopyDiffers), .chooseCopy))
            } else if !notAdded.isEmpty, row.actions.contains(.manage) {
                let hashes = Set(items.filter { $0.kind == .skill }.compactMap(\.contentHash))
                let differ = hashes.count > 1 || items.contains { conflicted.contains($0.id) }
                let mark = row.mark.isAlert ? row.mark : .local
                // A finding is named; a plain not-added skill says it was found.
                out.append(make(mark, row.mark.isAlert ? row.markHelp : Copy.text(.markFoundHelp),
                                row.failing ? findingReason(items) : Copy.text(.actionWhyFound),
                                differ ? .chooseCopy : .addToScenery))
            } else if items.contains(where: { $0.state == .disabled }) {
                out.append(make(row.mark.isAlert ? row.mark : .warning, row.markHelp,
                                Copy.text(.actionWhyTurnedOffEarlier), .details))
            } else if items.contains(where: ResultsSections.isSwitchedOffSceneryPlugin) {
                out.append(make(row.mark.isAlert ? row.mark : .warning, row.markHelp,
                                Copy.text(.actionWhySwitchedOff), .details))
            } else if row.failing {
                out.append(make(row.mark, row.markHelp, findingReason(items), .details))
            }
        }
        return out
    }

    /// "Failed the check: <first finding>." for a tool whose mark is an alert because of a finding.
    private static func findingReason(_ items: [InventoryItem]) -> String {
        let message = items.lazy.compactMap { DetailPresenter.detailFindings($0.check).first?.message }.first
        return message.map { Copy.format(.actionWhyFinding, trimmedSentence($0)) } ?? Copy.text(.actionWhyFindingPlain)
    }

    /// A reason word group as a sentence: first letter raised, a full stop at the end.
    static func sentence(_ words: String?) -> String {
        guard let words, !words.isEmpty else { return Copy.text(.actionWhyOther) }
        let raised = words.prefix(1).uppercased() + words.dropFirst()
        return raised.hasSuffix(".") ? raised : raised + "."
    }

    /// A finding message inside "Failed the check: … ." : first letter lowered, no full stop of its own.
    static func trimmedSentence(_ message: String) -> String {
        var text = message.trimmingCharacters(in: .whitespacesAndNewlines)
        while text.hasSuffix(".") { text.removeLast() }
        guard let first = text.first else { return text }
        // Keep an acronym ("SSH ...") as it is.
        let second = text.dropFirst().first
        if first.isUppercase, second.map({ $0.isUppercase }) != true { return first.lowercased() + text.dropFirst() }
        return text
    }

    private static func kindLabel(_ kind: ItemKind) -> String {
        switch kind {
        case .skill: return Copy.text(.kindSkill)
        case .plugin: return Copy.text(.kindPlugin)
        case .mcp: return Copy.text(.kindMcp)
        case .unknown: return Copy.text(.kindUnknown)
        }
    }
}
