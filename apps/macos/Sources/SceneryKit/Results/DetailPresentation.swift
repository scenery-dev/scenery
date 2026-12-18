import AppKit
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

extension DetailFinding {
    /// The finding's title: the rule's description as a sentence, no full stop.
    public var title: String { message.prefix(1).uppercased() + message.dropFirst() }
    /// The severity as a typed status: Critical is red, anything else amber.
    public var severityWord: StatusWord {
        StatusWord(word: severityTitle, tone: severity == .critical ? .bad : .cue)
    }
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

    /// What the tool is (the meta row's symbol and word).
    public var kind: ItemKind = .unknown
    /// The typed Status word of the merged copies (`ToolStatus`), and the Where word ("Shared", "2 places").
    public var status: StatusWord = ToolStatus.empty
    public var whereText: String = ""
    /// "Dec 2, 2026": the date of the whole scan; nil when the scan has no readable date or in Teams mode.
    public var scannedText: String? = nil
    /// Teams mode with a readable sync state: the page lays out the Teams way.
    public var teamsState = false
    /// Free mode, a skill with copies that differ and none taken over: the fix is Choose a copy.
    public var copiesDiffer = false
    /// Every copy's (`~`-masked) path, for Show in Finder.
    public var paths: [String] = []
    /// Teams Held: the one plain sentence under "Why it's held"; nil otherwise.
    public var heldReason: String? = nil
    /// Teams Held: the reason in two words ("Copies differ"), for the Why fact.
    public var whyWord: String = ""
    /// Teams Revoked: the one-liner that replaces the sections; nil otherwise.
    public var revokedLine: String? = nil
    /// Free mode: the muted line under the Basic check; nil in Teams mode.
    public var checkNote: String? = nil
    /// Free mode, a Claude Code plugin that can be removed: Claude Code notices it after a restart.
    public var restartNote: String? = nil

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
                            teamsMode: Bool = false, syncUnavailable: Bool = false,
                            scannedAt: Date? = nil) -> DetailPresentation? {
        let items = items.sorted { $0.id < $1.id }
        guard let first = items.first else { return nil }
        // Free mode: what the copies say about each other, as the list's row does, so the Status word agrees.
        let (notAdded, differ) = teamsMode ? ([], false)
            : ResultsSections.addableCopies(items, managementAllowed: managementAllowed, unmanageable: unmanageable)
        let perCopy = items.map {
            RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                              unmanageable: unmanageable.contains($0.id), market: market,
                              teamsMode: teamsMode, syncUnavailable: syncUnavailable,
                              notAddedYet: notAdded.contains($0.id), copiesDiffer: differ)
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
        var page = DetailPresentation(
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
        page.kind = row.kind
        page.status = row.status
        page.whereText = row.whereText
        page.teamsState = teamsState
        page.copiesDiffer = !teamsMode && differ && !notAdded.isEmpty
        page.paths = items.map(displayPath).filter { !$0.isEmpty }
        page.scannedText = teamsMode ? nil : scannedAt.map(scannedText)
        page.checkNote = teamsMode ? nil : Copy.text(.detailCheckNote)
        page.restartNote = claudePluginRestartNote(items, row: row)
        if teamsState {
            if row.status.word == Copy.text(.statusHeldWord) {
                page.whyWord = ActionNeeded.teamsWhy(row.sync).word
                let sentence = duplicate?.publishedID != nil || row.sync?.reason != "slug_collision"
                    ? page.holdLines.first : Copy.text(.detailHeldCopiesDiffer)
                // A hold with no line of its own still says why, in the status table's word.
                page.heldReason = sentence ?? page.whyWord
            }
            if row.status.word == Copy.text(.statusRevokedWord) {
                page.revokedLine = Copy.format(.detailRevokedLine, row.kind == .mcp ? row.kindLabel : row.kindLabel.lowercased())
            }
        }
        return page
    }

    /// "Dec 2, 2026".
    private static func scannedText(_ date: Date) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "MMM d, yyyy"
        return f.string(from: date)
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

// MARK: Page layout (meta row, header actions, facts column)

/// One label and value in the facts column. `status` draws the value as a typed status label.
public struct DetailFact: Equatable {
    public let label: String
    public let value: String
    public let mono: Bool
    public let status: StatusWord?
    /// A path fact: the place its own Show in Finder button names for VoiceOver ("Shared"); nil otherwise.
    public let revealLabel: String?

    public init(label: String, value: String, mono: Bool = false, status: StatusWord? = nil,
                revealLabel: String? = nil) {
        self.label = label
        self.value = value
        self.mono = mono
        self.status = status
        self.revealLabel = revealLabel
    }
}

public struct DetailFactGroup: Equatable {
    public let title: String
    public let facts: [DetailFact]
}

/// How a header action is drawn. `more` is the quiet "..." button; its menu is `DetailPresentation.moreEntries`.
public enum DetailActionRole: Equatable { case primary, secondary, destructive, link, more }

public struct DetailAction: Equatable {
    /// Nil for the `.more` button: its choices are `DetailPresentation.moreEntries`.
    public let action: RowMenuAction?
    public let title: String
    public let role: DetailActionRole
}

extension DetailPresentation {
    /// The row under the title: the kind (no dot), the status, and in free mode the check.
    public var meta: [StatusWord] {
        var out = [StatusWord(word: kindLabel.prefix(1).uppercased() + kindLabel.dropFirst(), tone: .none)]
        if !status.word.isEmpty { out.append(status) }
        if !teamsState { out.append(CheckWord.make(verdict)) }
        return out
    }

    private func has(_ action: RowAction) -> Bool { actions.contains(action) }

    /// The actions that move the tool forward, the first of them the page's one prominent button.
    private var fixes: [DetailAction] {
        var out: [DetailAction] = []
        func add(_ action: RowAction, _ title: String, _ role: DetailActionRole = .secondary) {
            if has(action) { out.append(DetailAction(action: .row(action), title: title, role: role)) }
        }
        add(.removeDuplicate, RowMenu.title(.removeDuplicate), .destructive)
        add(.chooseCopy, RowMenu.title(.chooseCopy))
        add(.manage, copiesDiffer ? Copy.text(.chooseCopy) : RowMenu.title(.manage))
        add(.turnOn, RowMenu.title(.turnOn))
        add(.update, RowMenu.title(.update))
        add(.finishInstall, RowMenu.title(.finishInstall))
        add(.compareCopy, RowMenu.title(.compareCopy))
        return out
    }

    /// Left to right. Free: Show in Finder, Remove, then the fix (the last button, the default). Teams: Open in
    /// portal, the "..." menu when it has anything, then the fix. A revoked tool has only Open in portal.
    public var headerActions: [DetailAction] {
        let fixes = self.fixes
        func primary(_ a: DetailAction) -> DetailAction {
            DetailAction(action: a.action, title: a.title, role: a.role == .destructive ? .destructive : .primary)
        }
        guard teamsState else {
            var out: [DetailAction] = []
            if !paths.isEmpty { out.append(DetailAction(action: .showInFinder, title: Copy.text(.showInFinder), role: .secondary)) }
            if has(.remove) { out.append(DetailAction(action: .row(.remove), title: Copy.text(.remove), role: .secondary)) }
            out += fixes.dropLast()
            if let last = fixes.last { out.append(primary(last)) }
            return out
        }
        var out: [DetailAction] = []
        if has(.openInPortal) {
            out.append(DetailAction(action: .row(.openInPortal), title: Copy.text(.openInPortal), role: .link))
        }
        guard revokedLine == nil else { return out }
        if !moreEntries.isEmpty {
            out.append(DetailAction(action: nil, title: Copy.text(.detailMoreActions), role: .more))
        }
        if let first = fixes.first { out.append(primary(first)) }
        return out
    }

    /// Teams: what the "..." menu holds: the other fixes, Use this copy, Share with team and Remove.
    public var moreEntries: [RowMenuEntry] {
        guard teamsState, revokedLine == nil else { return [] }
        var out = fixes.dropFirst().compactMap { f in
            f.action.map { RowMenuEntry($0, f.title, destructive: f.role == .destructive) }
        }
        if has(.useCopy) { out.append(RowMenuEntry(.row(.useCopy), RowMenu.title(.useCopy))) }
        if has(.shareWithTeam) { out.append(RowMenuEntry(.row(.shareWithTeam), Copy.text(.shareWithTeam))) }
        if has(.remove) { out.append(RowMenuEntry(.row(.remove), Copy.text(.removeEllipsis), destructive: true)) }
        return out
    }

    /// Teams: the copies as a small table (Where, Path, a Show in Finder button). Empty when revoked.
    public var copiesTable: [InstalledCopy] { teamsState && revokedLine == nil ? installedIn : [] }

    /// The grouped facts beside the main column.
    public var factGroups: [DetailFactGroup] {
        func fact(_ key: CopyKey, _ value: String, mono: Bool = false, status: StatusWord? = nil) -> DetailFact {
            DetailFact(label: Copy.text(key), value: value, mono: mono, status: status)
        }
        var scenery: [DetailFact] = []
        var groups: [DetailFactGroup] = []
        if teamsState {
            if revokedLine != nil {
                scenery = [fact(.factRevokedBy, Copy.text(.factYourCompany)), fact(.factWasIn, whereText)]
            } else {
                if heldReason != nil {
                    scenery.append(fact(.factWhy, stateReasonWords))
                } else if !status.word.isEmpty {
                    scenery.append(fact(.factStatus, status.word, status: status))
                }
                if installedIn.count > 1 { scenery.append(fact(.factCopies, String(installedIn.count))) }
            }
        } else {
            var mac = [fact(.factWhere, whereText)]
            for copy in installedIn {
                mac.append(DetailFact(label: installedIn.count > 1 ? copy.clientLabel : Copy.text(.factPath),
                                      value: copy.path, mono: true, revealLabel: copy.clientLabel))
            }
            if let scannedText { mac.append(fact(.factScanned, scannedText)) }
            groups.append(DetailFactGroup(title: Copy.text(.factThisMac), facts: mac))
            scenery.append(fact(.factStatus, status.word, status: status))
            if sceneryNote == Copy.text(.detailNoteManaged) { scenery.append(fact(.factOriginal, Copy.text(.factBackedUp))) }
            let check = CheckWord.make(verdict)
            scenery.append(fact(.factCheck, check.word, status: check))
        }
        if let removalNote { scenery.append(fact(.factRemove, removalNote)) }
        if !scenery.isEmpty { groups.append(DetailFactGroup(title: Copy.text(.detailSceneryLabel), facts: scenery)) }
        if teamsState, revokedLine == nil {
            let check = CheckWord.make(verdict)
            groups.append(DetailFactGroup(title: Copy.text(.detailCheck), facts: [fact(.factResult, check.word, status: check)]))
        }
        return groups
    }

    /// The Why fact of a held tool: the reason's words ("Copies differ").
    private var stateReasonWords: String { whyWord.isEmpty ? headline : whyWord }

    /// The Basic check section's count beside its title: "1 finding", "2 findings"; nil without findings.
    public var findingsCountText: String? {
        let n = findings.count
        return n == 0 ? nil : (n == 1 ? Copy.text(.detailFindingsOne) : Copy.format(.detailFindingsMany, n))
    }
}

/// The facts column's label width: the widest label of the page (13 pt regular) and a 12 pt gap, at most 120 pt.
/// A label never truncates; the value side does.
public enum DetailFactsMetric {
    public static let labelCap: CGFloat = 120
    public static let gap: CGFloat = 12

    public static func labelWidth(_ groups: [DetailFactGroup]) -> CGFloat {
        let font = NSFont.systemFont(ofSize: 13, weight: .regular)
        let widest = groups.flatMap(\.facts).map { ($0.label as NSString).size(withAttributes: [.font: font]).width }.max() ?? 0
        return min(ceil(widest) + gap, labelCap)
    }
}
