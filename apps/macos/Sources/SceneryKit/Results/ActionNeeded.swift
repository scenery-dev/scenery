import Foundation

/// The one button an Action needed row offers: the fix itself, or the tool's page when there is no direct fix.
public enum ActionNeededButton: Equatable {
    /// Opens the tool's page (Teams: a hold with no direct fix).
    case details
    /// Free mode: a tool with a check finding; opens its page scrolled to the basic check.
    case reviewFinding
    /// Free mode: a found skill Scenery has not added (`local manage`).
    case addToScenery
    /// A skill whose copies differ; opens the choose-a-copy sheet.
    case chooseCopy
    /// Teams mode: a held duplicate; opens the compare sheet.
    case compare
    /// Teams mode: a hold with no fix on this Mac, and the tool has a page in the portal.
    case openInPortal

    /// Whether the button still works while a command runs: opening a page runs nothing.
    public var worksWhileBusy: Bool { self == .details || self == .reviewFinding || self == .openInPortal }

    public var title: String {
        switch self {
        case .details: return Copy.text(.details)
        case .reviewFinding: return Copy.text(.actionReviewFinding)
        case .addToScenery: return Copy.text(.manageEllipsis)
        case .chooseCopy: return Copy.text(.actionChooseCopy)
        case .compare: return Copy.text(.actionCompare)
        case .openInPortal: return Copy.text(.rowMenuOpenInPortal)
        }
    }
}

/// One row of Action needed: name, kind, one typed Why, one button.
public struct ActionNeededRow: Equatable, Identifiable {
    public let id: String
    /// Every copy of the tool (the button acts on all of them).
    public let ids: [String]
    public let name: String
    public let kindLabel: String
    /// Nil only for a Teams item the last scan does not list (nothing to open yet).
    public let button: ActionNeededButton?
    /// Why it waits: a typed word, never a sentence with a full stop. Always the one the button fixes.
    public let why: StatusWord
    /// The typed Status and Check words (the row's own, `RowPresentation.status` and `.check`).
    public let status: StatusWord
    public let check: StatusWord
    /// Free mode: the copies differ and none is added yet, so Add to Scenery opens the choose-a-copy sheet. True
    /// also when a finding is the row's Why.
    public let copiesDiffer: Bool

    public init(id: String, ids: [String], name: String, kindLabel: String, button: ActionNeededButton?,
                why: StatusWord, status: StatusWord, check: StatusWord, copiesDiffer: Bool = false) {
        self.id = id
        self.ids = ids
        self.name = name
        self.kindLabel = kindLabel
        self.button = button
        self.why = why
        self.status = status
        self.check = check
        self.copiesDiffer = copiesDiffer
    }
}

/// What waits for the user, in both modes. ONE definition: the sidebar row's count, the menu bar's number and the
/// Action needed list all come from `rows`. Only what is stuck until this person acts; Turned off, Revoked and
/// Rejected are statuses in All tools, not rows.
///
/// - Teams: the tools whose Status is Held (held by Scenery, or refused by the security check), each once.
/// - Free: a tool with a check finding, skills whose copies differ, skills found and not added yet.
public enum ActionNeeded {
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
        // Critical first, then the rest; the list's own order within each.
        func rank(_ row: ActionNeededRow) -> Int { row.why.tone == .bad ? 1 : 0 }
        return out.enumerated().sorted { a, b in
            rank(a.element) != rank(b.element) ? rank(a.element) > rank(b.element) : a.offset < b.offset
        }.map(\.element)
    }

    /// The order the Action needed page lists its rows in when it opens (its default sort: name, ascending), and
    /// so the order of the toolbar bell's popover. `rows` order breaks ties. The page's own column sort is applied on
    /// top of this.
    public static func pageOrder(_ rows: [ActionNeededRow]) -> [ActionNeededRow] {
        rows.enumerated().sorted { a, b in
            let order = a.element.name.localizedStandardCompare(b.element.name)
            return order == .orderedSame ? a.offset < b.offset : order == .orderedAscending
        }.map(\.element)
    }

    /// Teams: what waits on the user is a tool whose Status is Held (any hold, or a sync the security check refused).
    /// A revoked, rejected, turned-off or syncing tool is in All tools with its word, not here.
    private static func teamsRows(_ visible: Inventory, full: Inventory, actionsAllowed: Bool, market: [String: PluginMarketState],
                                  attention: [SyncAttentionItem]) -> [ActionNeededRow] {
        let held = Copy.text(.statusHeldWord)
        let all = Set(full.items.map(\.id))
        var keys = NeedsYou.toolKeys(attention, in: full)
        // Every tool whose own status is Held, attention or not: the list agrees with All tools.
        let shown = visible.items.filter { !ResultsSections.isSwitchedOffByUser($0) }
        let shownInventory = Inventory(schema: visible.schema, runnerVersion: visible.runnerVersion,
                                       scannedAt: visible.scannedAt, items: shown, syncUnavailable: visible.syncUnavailable)
        let shownByID = Dictionary(shown.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        for row in ResultsSections.rows(shownInventory, managementAllowed: false, actionsAllowed: actionsAllowed,
                                        market: market, teamsMode: true) where row.status.word == held {
            keys.formUnion(row.ids.compactMap { shownByID[$0] }.map(ResultsSections.toolKey))
        }
        let items = visible.items.filter { keys.contains(ResultsSections.toolKey($0)) }
        let subset = Inventory(schema: visible.schema, runnerVersion: visible.runnerVersion, scannedAt: visible.scannedAt,
                               items: items, syncUnavailable: visible.syncUnavailable)
        let attentionByID = Dictionary(attention.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        var out: [ActionNeededRow] = []
        for row in ResultsSections.rows(subset, managementAllowed: false, actionsAllowed: actionsAllowed,
                                        market: market, teamsMode: true) {
            // The attention item's own state and reason win (it is the runner's source of truth).
            let listed = row.ids.compactMap { attentionByID[$0] }.first
            let sync = listed.map { ItemSync(state: $0.state, reason: $0.reason, own: false) } ?? row.sync
            let status = listed != nil ? ToolStatus.teams(sync) : row.status
            guard status.word == held else { continue }
            let why = teamsWhy(sync)
            // The button is the fix itself, and it always matches the Why: Choose a copy only for copies that differ.
            let button: ActionNeededButton
            if why.word == copiesDiffer, row.actions.contains(.chooseCopy) {
                button = .chooseCopy
            } else if row.actions.contains(.compareCopy) {
                button = .compare
            } else if row.actions.contains(.openInPortal) {
                // No fix on this Mac: the portal is where it is sorted out.
                button = .openInPortal
            } else {
                button = .details
            }
            out.append(ActionNeededRow(id: row.id, ids: row.ids, name: row.name, kindLabel: row.kindLabel,
                                       button: button, why: why, status: status, check: row.check))
        }
        // An attention item the scan does not list yet still counts; there is no page to open for it.
        let listedKeys = Set(items.map(ResultsSections.toolKey))
        var seen = Set<String>()
        for item in attention {
            let key = [item.kind.rawValue, item.name, ""].joined(separator: "\u{1F}")
            // An item the scan has is handled above; a protected one the app does not list is left out (as in `NeedsYou`).
            guard !all.contains(item.id), !listedKeys.contains(key), seen.insert(key).inserted else { continue }
            let sync = ItemSync(state: item.state, reason: item.reason, own: false)
            let status = ToolStatus.teams(sync)
            guard status.word == held else { continue }
            out.append(ActionNeededRow(
                id: item.id, ids: [item.id], name: item.name, kindLabel: kindLabel(item.kind), button: nil,
                why: teamsWhy(sync), status: status, check: CheckWord.make(.notChecked)))
        }
        return out
    }

    private static var copiesDiffer: String { raised(Copy.text(.holdWhyCopiesDiffer)) }

    /// Why a Teams tool is held, as one cue word group (no full stop).
    static func teamsWhy(_ sync: ItemSync?) -> StatusWord {
        let reason = sync?.reason ?? ""
        let words: String
        switch reason {
        case "slug_collision": words = Copy.text(.holdWhyCopiesDiffer)
        case "duplicate_slug": words = Copy.text(.holdWhyDuplicate)
        case "secrets_detected": words = Copy.text(.holdWhySecret)
        case "contains_symlink", "pack_refused": words = Copy.text(.holdWhyLink)
        case "scan_rejected": words = Copy.text(.actionWhyRefusedByCheck)
        case "unreadable": words = Copy.text(.holdWhyUnreadable)
        case _ where reason.hasPrefix("suspicious"): words = Copy.text(.holdWhySuspicious)
        default: words = Copy.text(.holdWhyOther)
        }
        return StatusWord(word: raised(words), tone: .cue)
    }

    private static func raised(_ words: String) -> String { words.prefix(1).uppercased() + words.dropFirst() }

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
            // one is a copy that differs, not "not added yet".
            let managed = items.filter { $0.kind == .skill && $0.state == .managed && !$0.protected }
            let managedBeside = !managed.isEmpty
            if managedBeside {
                notAdded = ResultsSections.differingCopies(items, managed: managed, managementAllowed: managementAllowed,
                                                           unmanageable: unmanageable)
            }
            let waiting = !notAdded.isEmpty && row.actions.contains(.manage)
            let hashes = Set(items.filter { $0.kind == .skill }.compactMap(\.contentHash))
            let differ = waiting && (managedBeside || hashes.count > 1 || items.contains { conflicted.contains($0.id) })
            func make(_ why: StatusWord, _ button: ActionNeededButton) -> ActionNeededRow {
                ActionNeededRow(id: row.id, ids: row.ids, name: row.name, kindLabel: row.kindLabel, button: button,
                                why: why, status: row.status, check: row.check, copiesDiffer: differ)
            }
            // A tool with a check finding: the finding is the reason, reviewing it is the fix.
            if case .fail(let severity) = row.verdict {
                let word = CheckWord.make(row.verdict).word
                let message = items.lazy.compactMap { DetailPresenter.detailFindings($0.check).first?.message }.first
                let text = message.map { Copy.format(.actionWhyFinding, word, trimmedSentence($0)) } ?? word
                out.append(make(StatusWord(word: text, tone: severity == .critical ? .bad : .cue), .reviewFinding))
            } else if differ {
                out.append(make(StatusWord(word: copiesDiffer, tone: .cue), .chooseCopy))
            } else if waiting {
                out.append(make(StatusWord(word: Copy.text(.statusNotAddedWord), tone: .cue), .addToScenery))
            }
        }
        return out
    }

    /// A finding message after "Critical finding: ": first letter lowered, no full stop of its own.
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
