import Foundation

/// `turnOff` / `turnOn` are the user-facing Disable / Enable (identifiers kept). Disable is offered only for a
/// plugin Claude Code installed itself (the runner cannot remove it); everything Scenery can remove offers Remove.
/// `details` is never in `RowPresentation.actions`; it only heads `moreActions`.
/// `update` and `finishInstall` are for an installed market plugin: its catalog item has a newer
/// version, or an AI client on this Mac could still get it.
public enum RowAction: Equatable {
    case manage, turnOff, turnOn, remove, shareWithTeam, teamsFeature, details, update, finishInstall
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

/// The per-row state control: a button for what can be done, or a label.
public enum StateControl: Equatable {
    case manage
    /// Only a plugin Claude Code installed itself (Scenery can turn it off, not remove it).
    case disable
    case enable
    /// Free mode: a managed skill or a whole plugin Scenery installed. The tool leaves this Mac (after a confirmation).
    case remove
    /// No toggle. The text may be empty (nothing to say); the tone is for the pill, and `symbol`
    /// (an SF Symbol name) leads it when the status has one.
    /// An MCP row's "Teams feature" label stays a clickable upgrade control (`RowAction.teamsFeature`).
    case label(String, ChipTone, symbol: String? = nil)
    /// Teams mode, a held duplicate of the user's published skill: the one-click recommendation.
    case removeDuplicate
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
    public let stateControl: StateControl
    /// For the "..." menu: always `.details` first, then (Teams mode) Turn off, Choose a copy and Open in portal,
    /// then `.shareWithTeam` (when offered), then `.remove` last (when offered and not already the state button).
    public let moreActions: [RowAction]
    /// Teams mode: the sync state of the copy the row shows (the worst copy's, for a merged row).
    public var sync: ItemSync? = nil
    /// Teams mode: the row is held, failed, blocked or rejected, so its gray "Local" chip gets a warning mark.
    public var needsAttentionMark: Bool { TeamsStatePresenter.needsMark(sync) }
    /// The "..." menu: Details, then a plugin's Update and Finish install (each opens the plugin's card), then the rest.
    public var menuActions: [RowAction] {
        let plugin = actions.filter { $0 == .update || $0 == .finishInstall }
        guard let first = moreActions.first, first == .details else { return plugin + moreActions }
        return [first] + plugin + moreActions.dropFirst()
    }
    /// The row is shown with findings (also when the check was incomplete).
    public var flagged: Bool { checkTone == .warning || checkTone == .critical }
    /// Any copy has a check finding (the Fail verdict): the table shows a warning icon by the name.
    public var failing: Bool { if case .fail = verdict { return true } else { return false } }
    /// A failing tool that is turned off reads as disabled: its name is dimmed.
    public var dimmed: Bool { failing && stateControl == .enable }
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
                            teamsMode: Bool = false, syncUnavailable: Bool = false) -> RowPresentation {
        let (checkText, tone) = check(item.check)
        // The runner could not read the state: whatever `sync` an item carries is not meaningful.
        let sync = teamsMode && !syncUnavailable ? item.sync : nil
        var acts = actionsAllowed ? actions(item, managementAllowed: managementAllowed, market: market,
                                            teamsMode: teamsMode, sync: sync) : []
        if unmanageable { acts.removeAll { $0 == .manage } }
        let text = stateText(item, teamsMode: teamsMode, sync: sync)
        let control = stateControl(text: text, actions: acts, sync: knownSync(sync))
        return RowPresentation(
            id: item.id, ids: [item.id], name: item.name, kindLabel: kindLabel(item.kind), path: item.path,
            checkText: checkText, checkTone: tone, stateText: text, actions: acts,
            verdict: CheckVerdict(tone), stateControl: control,
            moreActions: more(acts, control: control), sync: knownSync(sync))
    }

    /// The item's sync state in Teams mode, when it has a known one.
    private static func knownSync(_ sync: ItemSync?) -> ItemSync? {
        TeamsStatePresenter.chip(sync) != nil ? sync : nil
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

    /// Teams mode is told by `.openInPortal`: every Teams row with a known sync state offers it. There the state
    /// shows as a label, so Turn off and Remove live in this menu (Turn on is the state button, as in free mode).
    /// Remove is left out when it is already the state button.
    private static func more(_ acts: [RowAction], control: StateControl) -> [RowAction] {
        let teams = acts.contains(.openInPortal)
        let teamsMenu: Set<RowAction> = [.turnOff, .chooseCopy, .compareCopy, .useCopy, .openInPortal]
        return [.details] + (teams ? acts.filter { teamsMenu.contains($0) } : [])
            + acts.filter { $0 == .shareWithTeam }
            + (control == .remove ? [] : acts.filter { $0 == .remove })
    }

    /// One row for the copies of one tool (same kind and name, in any clients).
    /// State: Manage when any copy the runner can manage is unmanaged, else Enable when Scenery turned
    /// a copy off, else Disable (a plugin Claude Code installed), else Remove. Remove and Share are offered when any
    /// copy offers them.
    /// The check shown is the worst of the copies. `rows` must not be empty.
    public static func merge(_ rows: [RowPresentation]) -> RowPresentation {
        let rows = rows.sorted { $0.id < $1.id }
        guard let first = rows.first, rows.count > 1 else { return rows[0] }
        let all = rows.flatMap(\.actions)
        let primary: RowAction? = [RowAction.manage, .turnOn, .turnOff, .teamsFeature].first { all.contains($0) }
        var acts: [RowAction] = []
        var isDuplicate = false
        if let primary { acts.append(primary) }
        // Enable must stay reachable for a tool Scenery turned off, even beside a copy that offers Manage.
        if primary == .manage, all.contains(.turnOn) { acts.append(.turnOn) }
        // Teams mode: a state label stands in for the state button, so Turn off stays reachable for any copy
        // that offers it, and the two Teams links ride along.
        if rows.contains(where: { $0.actions.contains(.openInPortal) }) {
            if all.contains(.turnOff), !acts.contains(.turnOff) { acts.append(.turnOff) }
            // A duplicate: beside the user's published copy the recommendation is Remove duplicate; a plain pair
            // keeps Choose a copy. Compare works for both; Use this copy instead needs a published copy.
            if let dup = duplicate(rows.map(\.id), rows: Dictionary(rows.map { ($0.id, $0) },
                                                                    uniquingKeysWith: { a, _ in a })) {
                if dup.canRemove { acts.append(.removeDuplicate) } else if dup.publishedID == nil { acts.append(.chooseCopy) }
                acts.append(.compareCopy)
                if dup.canUse { acts.append(.useCopy) }
                // The row reads Disabled for the duplicate: a Disable or Remove beside it (for the published copy)
                // misleads; Remove duplicate is the choice there.
                acts.removeAll { $0 == .turnOff }
                isDuplicate = true
            }
            acts.append(.openInPortal)
        }
        if all.contains(.remove), !isDuplicate { acts.append(.remove) }
        if all.contains(.shareWithTeam) { acts.append(.shareWithTeam) }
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
        let control = stateControl(text: source.stateText, actions: acts, sync: source.sync)
        return RowPresentation(
            id: first.id, ids: rows.map(\.id), name: first.name, kindLabel: first.kindLabel, path: first.path,
            checkText: worst.checkText, checkTone: worst.checkTone, stateText: source.stateText, actions: acts,
            verdict: worst.verdict, stateControl: control,
            moreActions: more(acts, control: control), sync: source.sync)
    }

    private static func stateControl(text: String, actions: [RowAction], sync: ItemSync? = nil) -> StateControl {
        if actions.contains(.removeDuplicate) { return .removeDuplicate }
        if actions.contains(.manage) { return .manage }
        if actions.contains(.turnOn) { return .enable }
        // Teams mode: a row with a known sync state shows it (Task 9 adds the actions).
        // A plugin the user turned off reads "Off" (gray) in place of the sync chip.
        if sync != nil, [Copy.text(.stateOff), Copy.text(.stateOffInClient)].contains(text) { return .label(text, .gray) }
        if let chip = TeamsStatePresenter.chip(sync) { return .label(chip.text, chip.tone, symbol: chip.symbol) }
        if actions.contains(.turnOff) { return .disable }
        if actions.contains(.remove) { return .remove }
        if actions.contains(.teamsFeature) { return .label(text, ChipTone(for: RowChipState.teamsFeature)) }
        let managed = [Copy.text(.stateManaged), Copy.text(.stateSynced)]
        return .label(text, ChipTone(for: managed.contains(text) ? RowChipState.managed : RowChipState.off))
    }

    private static func kindLabel(_ kind: ItemKind) -> String {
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
            return TeamsStatePresenter.chip(sync)?.text ?? ""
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
        guard teamsMode, !item.protected, let sync, TeamsStatePresenter.chip(sync) != nil else { return base }
        var acts = base
        // The runner's rule, read from the item's own sync state: an own, synced skill can be removed from this
        // Mac (it can be added again from the portal); a turned-off one (own is false meanwhile) can be turned on.
        if item.kind == .skill {
            acts.removeAll { $0 == .turnOn || $0 == .turnOff || $0 == .remove }
            if sync.state == .turnedOff { acts.append(.turnOn) }
            if sync.state == .synced && sync.own { acts.append(.remove) }
            if sync.state == .held && sync.reason == "slug_collision" { acts.append(.chooseCopy) }
        }
        // Nothing to open for an item the server has never heard of.
        if !(sync.state == .notSent && sync.skillId == nil) { acts.append(.openInPortal) }
        return acts
    }

    private static func baseActions(_ item: InventoryItem, managementAllowed: Bool,
                                    market: [String: PluginMarketState], teamsMode: Bool) -> [RowAction] {
        if item.protected { return [] }
        if isTeamsFeature(item, teamsMode: teamsMode) { return [.teamsFeature] }
        switch item.kind {
        case .skill:
            // Under a full runner only Enable (the runner's `enable`) is
            // left here: Manage, Remove and Share belong to sync (Teams mode adds Remove for an own skill).
            guard managementAllowed else { return item.state == .disabled ? [.turnOn] : [] }
            switch item.state {
            case .unmanaged: return [.manage]
            case .managed: return [.remove, .shareWithTeam]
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
            // Turn on only undoes a Turn off by Scenery; a plugin switched off
            // in the client's own settings is the user's choice and is left as is.
            if item.state == .disabled { return [.turnOn] }
            return item.enabled == false ? [] : [.turnOff]
        case .mcp, .unknown:
            return []
        }
    }
}
