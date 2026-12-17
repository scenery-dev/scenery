import Foundation

/// One finding from the inventory JSON, as the detail page shows it.
public struct DetailFinding: Equatable {
    public let ruleId: String
    public let severity: Severity
    /// "critical", "high" or "finding" (an unknown severity).
    public let severityLabel: String
    /// The matched rule's description (the runner's `message`).
    public let message: String
    /// The runner's `location` (for example `SKILL.md:5`); empty when it gave none.
    public let location: String
    /// What failed, in plain words.
    public let what: String
    /// Why: the rule that matched and where.
    public let reason: String
    /// How to fix it: the runner's `remediation`, or a generic line when it sent none.
    public let remediation: String

    /// The severity in one word for the page: "Critical", "High" or "Finding".
    public var severityTitle: String {
        switch severity {
        case .critical: return Copy.text(.markCritical)
        case .high: return Copy.text(.findingSeverityHigh)
        default: return Copy.text(.findingSeverityOther)
        }
    }

    /// Where it matched, for the line under what failed: `file:line` and the rule ("SKILL.md:5 · rule.id").
    public var whereLine: String { [location, ruleId].filter { !$0.isEmpty }.joined(separator: " · ") }
}

/// The findings of one client's copy of a tool; `clientLabel` is nil when every copy has the same findings.
public struct DetailFindingGroup: Equatable {
    public let clientLabel: String?
    public let findings: [DetailFinding]
}

/// One place a tool was found: a client and the (`~`-masked) path.
public struct InstalledCopy: Equatable {
    public let id: String
    public let clientLabel: String
    public let path: String
    /// Said plainly under the copy when Scenery does not manage that client's folder; nil otherwise.
    public var note: String? = nil
}

/// Everything the detail page of one tool shows.
public struct DetailPresentation: Equatable, Identifiable {
    public let id: String
    /// Every copy of the tool; actions on the page apply to all of them.
    public let ids: [String]
    public let name: String
    public let kindLabel: String
    public let installedIn: [InstalledCopy]
    public let verdict: CheckVerdict
    public let checkTone: CheckTone
    /// Any copy failed the basic check: the title shows a warning icon.
    public var failing: Bool { if case .fail = verdict { return true } else { return false } }
    /// Highest severity first within a group, the runner's order within a severity.
    public let findingGroups: [DetailFindingGroup]
    public var findings: [DetailFinding] { findingGroups.flatMap(\.findings) }
    /// What to do after reading the findings; empty when the tool did not fail.
    public let nextSteps: String
    /// Why the item was not fully checked, or not checked at all; nil when it was.
    public let notFullyCheckedNote: String?
    /// The basic check's scope disclaimer.
    public let scopeNote: String
    public let actions: [RowAction]
    public let moreActions: [RowAction]
    /// "Installed from owner/repo (0123456)" for a skill installed from the Marketplace; nil otherwise.
    public let sourceLine: String?
    /// An installed market plugin: one line per AI client it is installed in (instead of `installedIn`). Empty otherwise.
    public let clientLines: [ClientLine]
    /// A turned-off plugin with an update or clients waiting: "Turn it on to update." (Update and Finish install are not offered.)
    public let turnOnNote: String?
    /// An installed market plugin's contents (all five counts). Empty otherwise.
    public let parts: [LabelledCount]
    /// The names of the MCP servers the plugin bundles (the inventory has no commands for them).
    public let mcpServers: [String]
    /// What Scenery did for this skill: managed (original backed up), turned off by the check, or waiting for a choice. Nil otherwise.
    public let sceneryNote: String?
    /// Teams mode, a held skill: one line per hold reason saying what clears it. Empty otherwise.
    public var holdLines: [String] = []
    /// Teams mode: why the tool is only local ("Copies differ", "Waiting for IT review"); nil when nothing to add.
    public var stateReason: String? = nil
    /// False in Teams mode when the tool has no mark (no state to show): the page then has no State row.
    public var stateRowVisible = true
    /// The list row's mark and its tooltip, shown by the title too.
    public var mark: RowMark = .none
    public var markHelp: String = ""
    /// The state in words ("On", "Turned off earlier", "Online: managed through the Scenery portal").
    public var stateWords: String = ""
    /// Why the page offers no Remove, when the tool is on this Mac but Scenery cannot remove it; nil otherwise.
    public var removalNote: String? = nil
    /// The names of the skills a plugin bundles (they are not separate tools). Empty otherwise.
    public var skillNames: [String] = []
    /// The state in a few words, for the header ("On", "Waiting for IT review", "Blocked by your company");
    /// empty when there is no state to show.
    public var headline: String = ""
    /// Short lines under the header that explain the state or a missing action (why there is no Remove,
    /// why Turn on comes first). Empty when there is nothing to explain.
    public var notes: [String] = []

    /// The line under the name: the kind, the state, and that it failed the basic check when it did.
    public var subtitle: String {
        let kind = kindLabel.prefix(1).uppercased() + kindLabel.dropFirst()
        return ([kind, headline] + (failing ? [Copy.text(.failedCheckLabel)] : []))
            .filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

public enum DetailPresenter {
    public static func make(_ item: InventoryItem, managementAllowed: Bool, actionsAllowed: Bool = true,
                            market: [String: PluginMarketState] = [:], teamsMode: Bool = false,
                            syncUnavailable: Bool = false) -> DetailPresentation {
        make(copies: [item], managementAllowed: managementAllowed, actionsAllowed: actionsAllowed, market: market,
             teamsMode: teamsMode, syncUnavailable: syncUnavailable)!
    }

    /// The page of one tool from all its copies (non-empty; nil when empty).
    public static func make(copies items: [InventoryItem], managementAllowed: Bool, actionsAllowed: Bool = true,
                            unmanageable: Set<String> = [], market: [String: PluginMarketState] = [:],
                            teamsMode: Bool = false, syncUnavailable: Bool = false) -> DetailPresentation? {
        let items = items.sorted { $0.id < $1.id }
        guard let first = items.first else { return nil }
        let perCopy = items.map {
            RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                              unmanageable: unmanageable.contains($0.id), market: market,
                              teamsMode: teamsMode, syncUnavailable: syncUnavailable)
        }
        let row = RowPresenter.merge(perCopy)
        let teamsState = teamsMode && !syncUnavailable
        let duplicate = teamsState
            ? RowPresenter.duplicate(row.ids, rows: Dictionary(perCopy.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a }))
            : nil
        let plugin = items.first { RowPresenter.isSharedPlugin($0) }
        let installed = plugin?.clients?.isEmpty == false ? [] : items.map {
            InstalledCopy(id: $0.id, clientLabel: ResultsSections.clientTitle($0.client), path: displayPath($0),
                          note: unmanageable.contains($0.id) ? Copy.text(.detailNotManagedClient) : nil)
        }
        let groups = findingGroups(items)
        var note: String?
        let statuses = items.map(\.check)
        if statuses.contains(where: { $0.status == .incomplete }) {
            let skipped = statuses.filter { $0.status == .incomplete }.map(\.filesSkipped).reduce(0, +)
            let total = statuses.filter { $0.status == .incomplete }.map { $0.filesChecked + $0.filesSkipped }.reduce(0, +)
            note = skipped > 0 ? Copy.format(.detailSkippedFiles, skipped, total) : Copy.text(.checkIncomplete)
        } else if statuses.contains(where: { $0.status == .notChecked || $0.status == .unknown }) {
            note = Copy.text(.detailNotChecked)
        }
        let failing: Bool = { if case .fail = row.verdict { return true } else { return false } }()
        let blocked = teamsState && items.contains { $0.sync?.state == .blocked }
        let head = headline(items, row: row, teamsMode: teamsState, blocked: blocked, duplicate: duplicate != nil)
        let scenery = sceneryNote(items, failing: failing, offersManage: row.actions.contains(.manage))
        let removal = removalNote(items, row: row, teamsMode: teamsMode)
        let turnOn: String? = plugin.flatMap { p in
            guard RowPresenter.isOffAnywhere(p), let s = p.source.flatMap({ market[$0.itemId] }),
                  s.updateAvailable || !s.missingClients.isEmpty else { return nil }
            return Copy.text(.pluginTurnOnNote)
        }
        var notes: [String] = []
        if blocked { notes.append(Copy.text(.detailBlockedWhere)) }
        if head == Copy.text(.detailHeadCopiesDiffer) {
            notes.append(Copy.text(.actionWhyCopyDiffers))
        } else if scenery == Copy.text(.detailNoteNeedsChoice) {
            notes.append(Copy.text(.detailNoteNeedsChoice))
        }
        if !teamsState, row.actions.contains(.teamsFeature) { notes.append(Copy.text(.detailTeamsFeatureNote)) }
        if let removal { notes.append(removal) }
        if let restart = claudePluginRestartNote(items, row: row) { notes.append(restart) }
        if let turnOn { notes.append(turnOn) }
        return DetailPresentation(
            id: row.id, ids: row.ids, name: first.name, kindLabel: row.kindLabel, installedIn: installed,
            verdict: row.verdict, checkTone: row.checkTone, findingGroups: groups,
            nextSteps: failing ? Copy.text(.detailNextSteps) : "",
            notFullyCheckedNote: note, scopeNote: teamsMode ? "" : Copy.text(.basicCheckScope),
            actions: row.actions, moreActions: row.moreActions,
            sourceLine: sourceLine(items),
            clientLines: plugin?.clients.map(PluginCardPresenter.installedLines) ?? [],
            turnOnNote: turnOn,
            parts: plugin?.parts.map(partCounts) ?? [], mcpServers: plugin?.parts?.mcpServers ?? [],
            sceneryNote: scenery,
            holdLines: duplicate.map { duplicateLines($0, items) } ?? (teamsState ? TeamsStatePresenter.holdLines(items) : []),
            stateReason: duplicate.map { Copy.text($0.publishedID == nil ? .duplicateReasonPair : .duplicateReasonPublished) }
                ?? (teamsState && !items.contains { $0.sync?.state == .blocked } ? TeamsStatePresenter.reason(row.sync) : nil),
            stateRowVisible: !(teamsMode && row.mark == .none),
            mark: row.mark, markHelp: row.markHelp,
            stateWords: stateWords(items, row: row, teamsMode: teamsState),
            removalNote: removal,
            skillNames: plugin?.parts?.skills ?? [],
            headline: head,
            notes: notes)
    }

    /// The header's state in a few words. Teams: blocked, a duplicate, the sync reason, else the mark's word
    /// (Online, Local only, Syncing). Free: turned off earlier, not added yet, copies differ, the Teams lock, or On.
    private static func headline(_ items: [InventoryItem], row: RowPresentation, teamsMode: Bool, blocked: Bool,
                                 duplicate: Bool) -> String {
        if teamsMode {
            if blocked { return Copy.text(.detailHeadBlocked) }
            if duplicate { return Copy.text(.detailHeadDuplicate) }
            if let reason = TeamsStatePresenter.reason(row.sync) { return reason }
            return row.mark.label
        }
        if items.contains(where: { $0.state == .disabled }) { return Copy.text(.detailStateTurnedOffEarlier) }
        if row.actions.contains(.manage) {
            if !items.contains(where: { $0.state == .managed }) { return Copy.text(.detailHeadNotAdded) }
            return row.mark == .warning ? Copy.text(.detailHeadCopiesDiffer) : Copy.text(.detailStateOn)
        }
        if row.actions.contains(.teamsFeature) { return Copy.text(.markTeamsFeature) }
        return Copy.text(.detailStateOn)
    }

    /// The state in words: Teams from the mark (blocked says so); free mode "On", "Turned off earlier", found and
    /// not added yet, or the Teams lock.
    private static func stateWords(_ items: [InventoryItem], row: RowPresentation, teamsMode: Bool) -> String {
        if teamsMode {
            if items.contains(where: { $0.sync?.state == .blocked }) { return Copy.text(.detailBlockedNote) }
            return row.mark.help
        }
        if items.contains(where: { $0.state == .disabled }) { return Copy.text(.detailStateTurnedOffEarlier) }
        if row.actions.contains(.manage) {
            if !items.contains(where: { $0.state == .managed }) { return Copy.text(.markFoundHelp) }
            return row.mark == .warning ? Copy.text(.actionWhyCopyDiffers) : Copy.text(.detailStateOn)
        }
        if row.actions.contains(.teamsFeature) { return Copy.text(.markTeamsFeatureHelp) }
        return Copy.text(.detailStateOn)
    }

    /// A plugin Claude Code installed itself that Scenery cannot remove here (Teams mode, a full runner that is not
    /// signed in, or one the runner's checks refuse: a project install, files outside Claude Code's plugin cache)
    /// says so. (A copy in a client folder Scenery does not manage says
    /// so under that copy.)
    private static func removalNote(_ items: [InventoryItem], row: RowPresentation, teamsMode: Bool) -> String? {
        guard !row.actions.contains(.remove) else { return nil }
        if items.contains(where: { $0.kind == .plugin && $0.client == "claude-code"
            && ($0.state != .disabled || $0.removable == false) }) {
            return Copy.text(.detailNotRemovableClaudePlugin)
        }
        // Teams: an MCP server or plugin the user's own client holds, which Scenery did not install.
        if teamsMode, items.contains(where: { ($0.kind == .mcp || $0.kind == .plugin) && $0.client != "shared" }) {
            return Copy.text(.detailNotRemovableNotInstalled)
        }
        return nil
    }

    /// Free mode, a plugin Claude Code installed itself that can be removed here: Claude Code notices the change
    /// only after it restarts.
    private static func claudePluginRestartNote(_ items: [InventoryItem], row: RowPresentation) -> String? {
        guard row.actions.contains(.remove),
              items.contains(where: { $0.kind == .plugin && $0.client == "claude-code" && $0.source == nil })
        else { return nil }
        return Copy.text(.detailClaudePluginRestart)
    }

    /// A duplicate's page names the copy that is not in use and what fixes it.
    private static func duplicateLines(_ dup: DuplicateCopies, _ items: [InventoryItem]) -> [String] {
        let paths = { (ids: [String]) in
            ids.compactMap { id in items.first { $0.id == id }.map(displayPath) }.joined(separator: Copy.text(.listAnd))
        }
        guard dup.publishedID != nil else { return [Copy.format(.duplicateFixPair, paths(items.map(\.id)))] }
        return [Copy.format(dup.canRemove ? .duplicateFixPublished : .duplicateFixCatalog, paths(dup.heldIDs))]
    }

    /// Commands, Agents, Skills, Hooks, MCP servers, then Language servers when there are any: the catalog
    /// page's order.
    private static func partCounts(_ p: PluginParts) -> [LabelledCount] {
        var out = [LabelledCount(label: Copy.text(.pluginPartsCommands), count: p.commands.count),
                   LabelledCount(label: Copy.text(.pluginPartsAgents), count: p.agents.count),
                   LabelledCount(label: Copy.text(.pluginPartKindSkills), count: p.skills.count),
                   LabelledCount(label: Copy.text(.pluginPartsHooks), count: p.hooks),
                   LabelledCount(label: Copy.text(.pluginPartsMcp), count: p.mcpServers.count)]
        if !p.lspServers.isEmpty {
            out.append(LabelledCount(label: Copy.text(.pluginPartsLsp), count: p.lspServers.count))
        }
        return out
    }

    /// The models carry no per-item backup path, so the note says only that the original is backed up
    /// (the folder is on the Settings page). A skill installed from a repository has no original to back up.
    private static func sceneryNote(_ items: [InventoryItem], failing: Bool, offersManage: Bool) -> String? {
        let skills = items.filter { $0.kind == .skill }
        guard !skills.isEmpty else { return nil }
        if skills.allSatisfy({ $0.state == .managed && $0.source == nil }) { return Copy.text(.detailNoteManaged) }
        if offersManage, skills.contains(where: { $0.state == .unmanaged }) { return Copy.text(.detailNoteNeedsChoice) }
        return nil
    }

    private static func sourceLine(_ items: [InventoryItem]) -> String? {
        guard let source = items.compactMap(\.source).first else { return nil }
        return Copy.format(.detailInstalledFrom, source.repo, String(source.commit.prefix(7)))
    }

    private static func rank(_ s: Severity) -> Int { s == .critical ? 2 : (s == .high ? 1 : 0) }

    /// A check's findings, highest severity first, as the detail page shows them (also the Marketplace's).
    public static func detailFindings(_ check: CheckResult) -> [DetailFinding] {
        check.findings.enumerated()
            .sorted { rank($0.element.severity) != rank($1.element.severity)
                ? rank($0.element.severity) > rank($1.element.severity) : $0.offset < $1.offset }
            .map { present($0.element) }
    }

    private static func present(_ f: Finding) -> DetailFinding {
        let label = f.severity == .unknown ? Copy.text(.checkFinding) : f.severity.rawValue
        let reason = f.location.isEmpty
            ? Copy.format(.findingReasonNoLocation, f.ruleId)
            : Copy.format(.findingReason, f.ruleId, f.location)
        let fix = f.remediation?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return DetailFinding(
            ruleId: f.ruleId, severity: f.severity, severityLabel: label, message: f.message, location: f.location,
            what: Copy.format(.findingWhat, f.message.prefix(1).uppercased() + f.message.dropFirst()), reason: reason,
            remediation: fix.isEmpty ? Copy.text(.findingRemediationFallback) : fix)
    }

    /// Per client copy only when the copies' findings differ.
    /// The file an item lives in. The runner names an MCP server as `file#entry`; the page shows the file only.
    static func displayPath(_ item: InventoryItem) -> String {
        guard item.kind == .mcp, let hash = item.path.lastIndex(of: "#") else { return item.path }
        return String(item.path[..<hash])
    }

    private static func findingGroups(_ items: [InventoryItem]) -> [DetailFindingGroup] {
        let perCopy = items.map { ($0, detailFindings($0.check)) }
        let withFindings = perCopy.filter { !$0.1.isEmpty }
        guard let firstSet = withFindings.first?.1 else { return [] }
        func key(_ fs: [DetailFinding]) -> [String] { fs.map { $0.ruleId + "|" + $0.location } }
        let same = withFindings.count == items.count && withFindings.allSatisfy { key($0.1) == key(firstSet) }
        if same { return [DetailFindingGroup(clientLabel: nil, findings: firstSet)] }
        return withFindings.map {
            DetailFindingGroup(clientLabel: ResultsSections.clientTitle($0.0.client), findings: $0.1)
        }
    }
}
