import Foundation

/// `turnOn` is "Turn on", offered only for a tool turned off earlier (the app never turns anything off any more).
/// Everything Scenery can remove offers Remove. `details` is never in `RowPresentation.actions`; it only heads `moreActions`.
/// `update` and `finishInstall` are for an installed market plugin: its catalog item has a newer
/// version, or an AI client on this Mac could still get it.
public enum RowAction: Equatable {
    case manage, turnOn, remove, teamsFeature, details, update, finishInstall
    /// Teams mode only: open the item's page in the portal, and pick the copy to keep of a held pair
    /// (`chooseCopy` only offers the choice; the model hands the ids to the sheet that makes it).
    case chooseCopy, openInPortal
    /// Teams mode, a held duplicate of a skill: keep the published copy and move this one to the backups
    /// (`sync choose --keep <published>`), compare the copies (`sync compare`), or make this copy's content the
    /// skill's (`sync choose --use`, after a confirmation).
    case removeDuplicate, compareCopy, useCopy
}

/// Teams mode: the copies of one skill held on a name clash, and the synced copy beside them when there is one.
public struct DuplicateCopies: Equatable {
    /// The synced copy at `~/.agents/skills/<name>` (the user's own or a catalog skill); nil for a plain pair.
    public let publishedID: String?
    /// The held copies, sorted.
    public let heldIDs: [String]
    /// Whether the published copy is the user's own skill; nil for a plain pair.
    public let own: Bool?

    /// The copy `sync compare` and `sync choose --use` are run on.
    public var compareID: String? { heldIDs.first }
    /// The runner keeps only the user's own synced copy (`sync choose --keep` refuses a catalog skill's pair).
    public var canRemove: Bool { publishedID != nil && own == true }
    /// One held copy beside a published one: its content can become the skill's.
    public var canUse: Bool { publishedID != nil && heldIDs.count == 1 }
}

public enum VerdictSeverity: Equatable { case warning, critical }

/// A short verdict on the basic check: any finding is a Fail. The sentence lives on the detail page.
public enum CheckVerdict: Equatable {
    /// No findings.
    case none
    case fail(VerdictSeverity)
    case notChecked

    public init(_ tone: CheckTone) {
        switch tone {
        case .neutral: self = .none
        case .warning: self = .fail(.warning)
        case .critical: self = .fail(.critical)
        case .muted: self = .notChecked
        }
    }
}

public enum CheckTone: Equatable { case neutral, warning, critical, muted }

/// One row of the results list, as text and the actions that may be offered.
public struct RowPresentation: Equatable, Identifiable {
    /// The first (sorted) id of `ids`.
    public let id: String
    /// Every inventory item this row stands for: the copies of one tool found in
    /// several clients. Actions on the row apply to all of them.
    public let ids: [String]
    public let name: String
    public let kindLabel: String
    public let path: String
    public let checkText: String
    public let checkTone: CheckTone
    public let stateText: String
    public let actions: [RowAction]
    public let verdict: CheckVerdict
    /// For the row's context menu: `.details` first, then every action the details page offers for the row.
    public let moreActions: [RowAction]
    /// Teams mode: the sync state of the copy the row shows (the worst copy's, for a merged row).
    public var sync: ItemSync? = nil
    /// The one mark at the start of the row (Teams: from the sync state; free: alerts and the Teams lock).
    public var mark: RowMark = .none
    /// The mark's tooltip, with the reason when there is one.
    public var markHelp: String = ""
    /// The Status column's typed word (`ToolStatus`); the mark above stays for the views not moved to it yet.
    public var status: StatusWord = StatusWord(word: "", tone: .none)
    /// The Where column: "Shared", "Claude Code" or "2 places".
    public var whereText: String = ""
    /// What the row is (a skill, plugin or MCP server).
    public var kind: ItemKind = .unknown
    /// The Check column's typed word, from the verdict.
    public var check: StatusWord { CheckWord.make(verdict) }
    /// The row offers Remove (the quiet button at its end).
    public var removable: Bool { actions.contains(.remove) }
    /// The context menu: Details, then a plugin's Update and Finish install (each opens the plugin's card), then the rest,
    /// each action once.
    public var menuActions: [RowAction] {
        guard let first = moreActions.first, first == .details else { return moreActions }
        let plugin = moreActions.filter { $0 == .update || $0 == .finishInstall }
        return [first] + plugin + moreActions.dropFirst().filter { $0 != .update && $0 != .finishInstall }
    }
    /// The row is shown with findings (also when the check was incomplete).
    public var flagged: Bool { checkTone == .warning || checkTone == .critical }
    /// Any copy has a check finding (the Fail verdict): the table shows a warning icon by the name.
    public var failing: Bool { if case .fail = verdict { return true } else { return false } }
}

public enum RowPresenter {
    /// `actionsAllowed` false offers nothing at all (an outdated runner on this Mac).
    /// `unmanageable` is set for a copy the runner turned down when asked to manage it (a client it
    /// does not manage, a link to elsewhere): it offers no Manage and never pins its row on Manage.
    /// `market` is what the catalog says about installed plugins (`MarketReport.pluginMarketIndex`).
    /// `teamsMode` is set when this Mac is on Scenery Teams (`AppModel.isTeamsMode`): an MCP or
    /// paid-only row then has no Teams-feature lock, label or upgrade action.
    public static func make(_ item: InventoryItem, managementAllowed: Bool, actionsAllowed: Bool = true,
                            unmanageable: Bool = false, market: [String: PluginMarketState] = [:],
                            teamsMode: Bool = false, syncUnavailable: Bool = false,
                            notAddedYet: Bool? = nil, copiesDiffer: Bool = false) -> RowPresentation {
        let (checkText, tone) = check(item.check)
        // The runner could not read the state: whatever `sync` an item carries is not meaningful.
        let sync = teamsMode && !syncUnavailable ? item.sync : nil
        var acts = actionsAllowed ? actions(item, managementAllowed: managementAllowed, market: market,
                                            teamsMode: teamsMode, sync: sync) : []
        if unmanageable { acts.removeAll { $0 == .manage } }
        let text = stateText(item, teamsMode: teamsMode, sync: sync)
        let (mark, help) = mark(item, teamsMode: teamsMode, sync: knownSync(sync), verdict: CheckVerdict(tone))
        // `notAddedYet` and `copiesDiffer` are what the tool's other copies say; a lone copy answers for itself.
        let addable = notAddedYet ?? ResultsSections.isNotAddedYet(
            item, managementAllowed: managementAllowed, unmanageable: unmanageable ? [item.id] : [])
        let status = teamsMode ? ToolStatus.teams(sync, item: item, removedPendingUndo: false)
            : ToolStatus.free(item, notAddedYet: addable, copiesDiffer: copiesDiffer, removedPendingUndo: false)
        return RowPresentation(
            id: item.id, ids: [item.id], name: item.name, kindLabel: kindLabel(item.kind), path: item.revealPath,
            checkText: checkText, checkTone: tone, stateText: text, actions: acts,
            verdict: CheckVerdict(tone),
            moreActions: more(acts), sync: knownSync(sync), mark: mark, markHelp: help,
            status: status, whereText: ToolStatus.whereText(copies: [item]), kind: item.kind)
    }

    /// The row's mark and its tooltip. Teams mode reads the sync state (none when it is not known); free mode
    /// shows only alerts (a finding, a tool turned off earlier) and the Teams lock.
    private static func mark(_ item: InventoryItem, teamsMode: Bool, sync: ItemSync?,
                             verdict: CheckVerdict) -> (RowMark, String) {
        // A protected item has no Scenery state to show; only a finding, when the app lists it (`isListed`).
        if item.protected {
            guard ResultsSections.isListed(item), case .fail = verdict else { return (.none, "") }
            let mark = RowMark.free(verdict: verdict, turnedOffEarlier: false, teamsFeature: false)
            return (mark, RowMark.help(mark, reason: DetailPresenter.detailFindings(item.check).first?.message))
        }
        if teamsMode {
            let mark = RowMark.teams(sync)
            return (mark, RowMark.help(mark, reason: TeamsStatePresenter.reason(sync)))
        }
        let off = item.state == .disabled
        let mark = RowMark.free(verdict: verdict, turnedOffEarlier: off,
                                teamsFeature: isTeamsFeature(item, teamsMode: teamsMode))
        var reason: String?
        if case .fail = verdict { reason = DetailPresenter.detailFindings(item.check).first?.message }
        if reason == nil, off { reason = Copy.text(.detailStateTurnedOffEarlier) }
        return (mark, mark.isAlert ? RowMark.help(mark, reason: reason) : mark.help)
    }

    /// The item's sync state in Teams mode, when it has a known one.
    private static func knownSync(_ sync: ItemSync?) -> ItemSync? {
        TeamsStatePresenter.label(sync) != nil ? sync : nil
    }

    /// The copies of one tool to choose between, from `ids` (per-copy rows in `rows`): every copy held on a
    /// name clash plus the user's own synced copy beside them. Empty unless at least one copy is held and every
    /// copy is one of the two.
    public static func chooseCopyIDs(_ ids: [String], rows: [String: RowPresentation]) -> [String] {
        let found = ids.compactMap { rows[$0] }
        let held = found.filter { $0.actions.contains(.chooseCopy) }
        guard let name = held.first?.name else { return [] }
        let isOwnSynced = { (r: RowPresentation) in r.sync?.state == .synced && r.sync?.own == true }
        let pair = found.filter { $0.name == name && ($0.actions.contains(.chooseCopy) || isOwnSynced($0)) }
        guard pair.count == found.filter({ $0.name == name }).count, pair.count >= 2 else { return [] }
        return pair.map(\.id)
    }

    /// The duplicate among the copies `ids` (per-copy rows in `rows`): at least one copy held on a name clash
    /// (`slug_collision`), every other copy of that name held the same way or the one synced copy (the runner
    /// keeps that one at `~/.agents/skills`). Nil otherwise (a copy in any other state, two synced copies, a single copy).
    public static func duplicate(_ ids: [String], rows: [String: RowPresentation]) -> DuplicateCopies? {
        let found = ids.compactMap { rows[$0] }
        let isHeld = { (r: RowPresentation) in r.sync?.state == .held && r.sync?.reason == "slug_collision" }
        guard let name = found.first(where: isHeld)?.name else { return nil }
        let copies = found.filter { $0.name == name }
        let held = copies.filter(isHeld)
        let synced = copies.filter { $0.sync?.state == .synced }
        guard copies.count >= 2, held.count + synced.count == copies.count, synced.count <= 1 else { return nil }
        return DuplicateCopies(publishedID: synced.first?.id, heldIDs: held.map(\.id).sorted(),
                               own: synced.first?.sync?.own)
    }

    /// The context menu: Details, then every action the details page offers for the row (the same list).
    private static func more(_ acts: [RowAction]) -> [RowAction] {
        [.details] + acts
    }

    /// One row for the copies of one tool (same kind and name, in any clients).
    /// State: Manage when any copy the runner can manage is unmanaged, else Enable when Scenery turned
    /// a copy off, else Remove. Remove and Share are offered when any copy offers them.
    /// The mark: Teams rows keep the worst sync state's; free rows the worst copy's.
    /// The check shown is the worst of the copies. `rows` must not be empty.
    public static func merge(_ rows: [RowPresentation]) -> RowPresentation {
        let rows = rows.sorted { $0.id < $1.id }
        guard let first = rows.first, rows.count > 1 else { return rows[0] }
        let all = rows.flatMap(\.actions)
        let primary: RowAction? = [RowAction.manage, .turnOn, .teamsFeature].first { all.contains($0) }
        var acts: [RowAction] = []
        var isDuplicate = false
        if let primary { acts.append(primary) }
        // Enable must stay reachable for a tool Scenery turned off, even beside a copy that offers Manage.
        if primary == .manage, all.contains(.turnOn) { acts.append(.turnOn) }
        // Teams mode: the Teams links ride along.
        if rows.contains(where: { $0.actions.contains(.openInPortal) }) {
            // A duplicate: beside the user's published copy the recommendation is Remove duplicate; a plain pair
            // keeps Choose a copy. Compare works for both; Use this copy instead needs a published copy.
            if let dup = duplicate(rows.map(\.id), rows: Dictionary(rows.map { ($0.id, $0) },
                                                                    uniquingKeysWith: { a, _ in a })) {
                if dup.canRemove { acts.append(.removeDuplicate) } else if dup.publishedID == nil { acts.append(.chooseCopy) }
                acts.append(.compareCopy)
                if dup.canUse { acts.append(.useCopy) }
                // A Remove beside it (for the published copy) misleads; Remove duplicate is the choice there.
                isDuplicate = true
            }
            acts.append(.openInPortal)
        }
        if all.contains(.remove), !isDuplicate { acts.append(.remove) }
        // The state text of a copy that offers the primary action, else the first copy's.
        var source = primary.flatMap { p in rows.first { $0.actions.contains(p) } } ?? first
        // Teams mode: the state shown is the worst copy's, but a row that offers Enable keeps it.
        let worstSync = rows.reduce(nil as RowPresentation?) { best, r in
            TeamsStatePresenter.rank(r.sync) > TeamsStatePresenter.rank(best?.sync) ? r : best
        }
        if let worstSync, worstSync.sync != nil { source = worstSync }
        func rank(_ v: CheckVerdict) -> Int {
            switch v {
            case .fail(.critical): return 4
            case .fail(.warning): return 3
            case .notChecked: return 2
            case .none: return 1
            }
        }
        let worst = rows.reduce(first) { rank($1.verdict) > rank($0.verdict) ? $1 : $0 }
        // Teams: the worst sync state's mark (today's rule); free: the worst copy's mark.
        let markRow = source.sync != nil ? source : rows.reduce(first) { $1.mark.severity > $0.mark.severity ? $1 : $0 }
        return RowPresentation(
            id: first.id, ids: rows.map(\.id), name: first.name, kindLabel: first.kindLabel, path: first.path,
            checkText: worst.checkText, checkTone: worst.checkTone, stateText: source.stateText, actions: acts,
            verdict: worst.verdict,
            moreActions: more(acts), sync: source.sync, mark: markRow.mark, markHelp: markRow.markHelp,
            status: rows.map(\.status).max { ToolStatus.rank($0) < ToolStatus.rank($1) } ?? first.status,
            whereText: Copy.format(.wherePlaces, rows.count), kind: first.kind)
    }

    static func kindLabel(_ kind: ItemKind) -> String {
        switch kind {
        case .skill: return Copy.text(.kindSkill)
        case .plugin: return Copy.text(.kindPlugin)
        case .mcp: return Copy.text(.kindMcp)
        case .unknown: return Copy.text(.kindUnknown)
        }
    }

    static func check(_ check: CheckResult) -> (String, CheckTone) {
        // Any finding is a Fail, whatever the status string says.
        if !check.findings.isEmpty {
            return findingsText(check, notFullyChecked: [.incomplete, .notChecked, .unknown].contains(check.status))
        }
        switch check.status {
        case .noKnownIndicators:
            return (Copy.text(.checkNoIndicators), .neutral)
        case .findings:
            return findingsText(check, notFullyChecked: false)
        case .incomplete:
            // The runner says incomplete whenever a file was skipped, even
            // when other files had findings: those must still show.
            if check.findings.isEmpty { return (Copy.text(.checkIncomplete), .muted) }
            return findingsText(check, notFullyChecked: true)
        case .notChecked, .unknown:
            return (Copy.text(.checkNotChecked), .muted)
        }
    }

    static func findingsText(_ check: CheckResult, notFullyChecked: Bool) -> (String, CheckTone) {
        func rank(_ s: Severity) -> Int { s == .critical ? 2 : (s == .high ? 1 : 0) }
        // Highest severity first; the sort is stable.
        let sorted = check.findings.enumerated()
            .sorted { rank($0.element.severity) != rank($1.element.severity)
                ? rank($0.element.severity) > rank($1.element.severity) : $0.offset < $1.offset }
            .map(\.element)
        var worst = sorted.first?.severity ?? check.worst ?? .unknown
        if let w = check.worst, rank(w) > rank(worst) { worst = w }
        let label = worst == .unknown ? Copy.text(.checkFinding) : worst.rawValue
        var text = "⚑ " + label
        if let first = sorted.first { text += ": " + first.message }
        if sorted.count > 1 { text += Copy.format(.checkMore, sorted.count - 1) }
        if notFullyChecked { text += " · " + Copy.text(.checkIncompleteSuffix) }
        return (text, worst == .critical ? .critical : .warning)
    }

    /// A paid feature the free app only advertises. On Teams the user already has it: no lock.
    private static func isTeamsFeature(_ item: InventoryItem, teamsMode: Bool) -> Bool {
        !teamsMode && (item.kind == .mcp || item.paidOnly)
    }

    private static func stateText(_ item: InventoryItem, teamsMode: Bool, sync: ItemSync?) -> String {
        if item.protected { return Copy.text(.stateProtected) }
        if isTeamsFeature(item, teamsMode: teamsMode) { return Copy.text(.stateTeamsFeature) }
        // Teams mode: the state is the sync state, or nothing (no sync state, or the runner could not read it).
        if teamsMode {
            // A plugin the user turned off says so; a plugin that is on keeps the sync chip.
            if item.kind == .plugin, item.enabled == false {
                return Copy.text(item.state == .disabled ? .stateOff : .stateOffInClient)
            }
            return TeamsStatePresenter.label(sync) ?? ""
        }
        switch item.kind {
        case .skill:
            switch item.state {
            case .managed: return Copy.text(.stateManaged)
            case .disabled: return Copy.text(.stateOff)
            case .synced: return Copy.text(.stateSynced)
            case .unmanaged, .unknown: return ""
            }
        case .plugin:
            var parts: [String] = []
            if let enabled = item.enabled {
                if enabled { parts.append(Copy.text(.stateOn)) }
                else if item.state == .disabled { parts.append(Copy.text(.stateOff)) }
                else { parts.append(Copy.text(.stateOffInClient)) }
            }
            // A market plugin is installed by Scenery in every client: never "listed only".
            if item.client != "claude-code" && !isSharedPlugin(item) { parts.append(Copy.text(.stateListedOnly)) }
            return parts.joined(separator: " · ")
        case .mcp, .unknown:
            return ""
        }
    }

    /// A market plugin that is turned off, wholly or in any one client (judged from the item's own data).
    static func isOffAnywhere(_ item: InventoryItem) -> Bool {
        item.state == .disabled || item.clients?.contains { !$0.enabled } == true
    }

    /// A whole plugin Scenery installed from a repository: one row for every client.
    static func isSharedPlugin(_ item: InventoryItem) -> Bool { item.kind == .plugin && item.client == "shared" }

    private static func actions(_ item: InventoryItem, managementAllowed: Bool,
                                market: [String: PluginMarketState], teamsMode: Bool, sync: ItemSync?) -> [RowAction] {
        let base = baseActions(item, managementAllowed: managementAllowed, market: market, teamsMode: teamsMode)
        // `sync` is nil when the runner could not read its state: nothing that depends on it is offered then.
        guard teamsMode, !item.protected, let sync, TeamsStatePresenter.label(sync) != nil else { return base }
        var acts = base
        // The runner's rule, read from the item's own sync state: a synced skill (the user's own or a catalog
        // skill) and a synced MCP server IT enabled for this device can be removed from this Mac, as the portal's
        // per-device uninstall would (they can be added again from the portal); a turned-off skill (own is false
        // meanwhile) can be turned on. A blocked tool is already out of the clients.
        if item.kind == .skill {
            acts.removeAll { $0 == .turnOn || $0 == .remove }
            if sync.state == .turnedOff { acts.append(.turnOn) }
            if sync.state == .synced { acts.append(.remove) }
            if sync.state == .held && sync.reason == "slug_collision" { acts.append(.chooseCopy) }
        }
        if item.kind == .mcp, sync.state == .synced { acts.append(.remove) }
        // A catalog plugin (`plugin:shared:<slug>@scenery`) is removed whole, with what came with it. The runner
        // refuses any other Teams plugin, so those show no Remove.
        if item.kind == .plugin, item.id.hasPrefix("plugin:shared:"), item.id.hasSuffix("@scenery"),
           sync.state == .synced { acts.append(.remove) }
        // Nothing to open for an item the server has never heard of.
        if !(sync.state == .notSent && sync.skillId == nil) { acts.append(.openInPortal) }
        return acts
    }

    private static func baseActions(_ item: InventoryItem, managementAllowed: Bool,
                                    market: [String: PluginMarketState], teamsMode: Bool) -> [RowAction] {
        // Protected items are read-only, also when listed for a finding (`ResultsSections.isListed`).
        if item.protected { return [] }
        if isTeamsFeature(item, teamsMode: teamsMode) { return [.teamsFeature] }
        switch item.kind {
        case .skill:
            // Under a full runner only Enable (the runner's `enable`) is
            // left here: Manage, Remove and Share belong to sync (Teams mode adds Remove for an own skill).
            guard managementAllowed else { return item.state == .disabled ? [.turnOn] : [] }
            switch item.state {
            case .unmanaged: return [.manage]
            case .managed: return [.remove]
            case .disabled: return [.turnOn, .remove]
            case .synced, .unknown: return []
            }
        case .plugin:
            if isSharedPlugin(item) {
                // Scenery installs and removes market plugins itself: with a full runner the row is read-only.
                guard managementAllowed else { return [] }
                // Acts on the whole plugin, in every client. Bundled MCP servers and hooks are never separate.
                var acts: [RowAction]
                switch item.state {
                case .managed: acts = [.remove]
                case .disabled: acts = [.turnOn, .remove]
                case .unmanaged, .synced, .unknown: return []
                }
                // The runner refuses Update and Finish install while the plugin is off in any client.
                if !isOffAnywhere(item), let state = item.source.flatMap({ market[$0.itemId] }) {
                    if state.updateAvailable { acts.append(.update) }
                    if !state.missingClients.isEmpty { acts.append(.finishInstall) }
                }
                return acts
            }
            guard item.client == "claude-code" else { return [] }
            // Turn on only undoes a Turn off by Scenery earlier; a plugin switched off
            // in the client's own settings is the user's choice and is left as is. In free mode a plugin Claude Code
            // installed itself can be removed: the runner keeps it in the Archive first, so Remove runs at once and
            // Undo adds it back. Only when the runner says it would act on it (`removable`: user scope, files in
            // Claude Code's plugin cache, readable config), since this Remove runs at once with no sheet. Under a
            // full runner (Teams) the runner removes only plugins Scenery installed.
            let turnOn: [RowAction] = item.state == .disabled ? [.turnOn] : []
            guard managementAllowed, !teamsMode, item.removable == true else { return turnOn }
            return turnOn + [.remove]
        case .mcp, .unknown:
            return []
        }
    }
}
