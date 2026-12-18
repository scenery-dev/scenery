import Foundation

/// The Archive page and Remove: what was removed from this Mac (`scenery local archive`), Add back
/// (`scenery local restore-one`), and the notice a Remove leaves. The list is read when the page is opened and after a
/// Remove or Add back; never at launch and never on a timer.
extension AppModel {
    /// The Archive's rows; empty until the list was read.
    public var archiveRows: [ArchiveRow] { archive.map { ArchivePresenter.rows($0) } ?? [] }

    /// Teams mode: one line at the top of the Archive says skills in the portal are added again there.
    public var archivePortalLineVisible: Bool { isTeamsMode }

    /// Reads the list. Read-only, so it never waits for or blocks other work; only the newest read is shown.
    public func loadArchive() async {
        archiveGeneration += 1
        let generation = archiveGeneration
        archiveLoading = true
        do {
            let report = try await runner.archive()
            guard generation == archiveGeneration else { return }
            archive = report
            archiveError = nil
        } catch {
            guard generation == archiveGeneration else { return }
            archiveError = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
        }
        archiveLoading = false
    }

    /// The list is stale (a whole-Mac restore): it is read again when the page is next opened.
    func forgetArchive() {
        forgetUndo()
        archiveGeneration += 1
        archive = nil
        archiveError = nil
        archiveLoading = false
    }

    /// OK on the name-taken sheet.
    public func closeAddBackRefused() { presentations.dismiss(.addBackRefused) }

    /// The Remove notice's Archive button.
    public func openArchive() {
        selectSidebar(.category(.archive))
    }

    /// The Teams line's portal button: the user's skills there.
    public func openArchivedInPortal() { openPortal(.mySkills) }

    /// The Archive's list: what can be added back, with the tools added back on this visit in the places they had.
    public var archiveListRows: [ArchiveListRow] {
        let listed = archiveRows
        let ids = Set(listed.map(\.id))
        var out = listed.map(ArchiveListRow.archived)
        // A tool listed again (removed once more) is a plain Archive row.
        for added in addedBackRows.filter({ !ids.contains($0.row.id) }).sorted(by: { $0.index < $1.index }) {
            out.insert(.addedBack(added), at: min(added.index, out.count))
        }
        return out
    }

    // MARK: The Archive's selection, menu and keys

    /// The selection never holds a row that is not in the list: an id that leaves and returns is not selected again.
    func pruneArchiveSelection() {
        guard !archiveSelection.isEmpty else { return }
        let keep = archiveSelection.intersection(Set(archiveListRows.map(\.id)))
        if keep != archiveSelection { archiveSelection = keep }
    }

    /// The Archive's table is the screen (rows listed, the page itself, no tool page over it).
    public var archiveTableShowing: Bool {
        resultsShowing && detail == nil && !catalogShowing && sidebarSelection == .archive && archiveError == nil
            && archive != nil && !shownArchiveListRows.isEmpty
    }

    /// The selected Archive rows in list order (a row that is not showing is not selected).
    public var selectedArchiveRowIDs: [String] {
        shownArchiveListRows.map(\.id).filter(archiveSelection.contains)
    }

    /// Tool menu entries on the Archive's selection.
    public var archiveToolMenuEnabled: Bool { archiveTableShowing && !selectedArchiveRowIDs.isEmpty }

    /// Edit > Select All on the Archive.
    public func selectAllArchiveRows() { archiveSelection = Set(shownArchiveListRows.map(\.id)) }

    /// The listed Archive rows with these ids, in the order given.
    private func listedArchiveRows(for ids: [String]) -> [ArchiveListRow] {
        let byID = Dictionary(archiveListRows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return ids.compactMap { byID[$0] }
    }

    /// The menu for these Archive rows (right-click, "..." and the Tool menu): built for the whole selection.
    public func archiveMenuEntries(for ids: [String]) -> [RowMenuEntry] {
        let rows = listedArchiveRows(for: ids)
        var archived = 0, addedBack = 0, withBackup = 0
        for row in rows {
            switch row {
            case .archived(let r): archived += 1; if !r.backup.isEmpty { withBackup += 1 }
            case .addedBack: addedBack += 1
            }
        }
        return RowMenu.archiveSelectionEntries(archived: archived, addedBack: addedBack, withBackup: withBackup)
    }

    /// One entry of an Archive menu, run on these rows (ids in list order): Add back for the whole selection at
    /// once, Undo on each tool added back, the backup folders in Finder.
    public func performArchiveAction(_ action: RowMenuAction, ids: [String]) async {
        let rows = listedArchiveRows(for: ids)
        switch action {
        case .addBack:
            let archived = rows.compactMap { row -> String? in if case .archived(let r) = row { return r.id } else { return nil } }
            await addBack(archived)
        case .undo:
            for case .addedBack(let a) in rows { await undoAddBack(a.id) }
        case .showInFinder:
            for case .archived(let r) in rows where !r.backup.isEmpty { showBackupInFinder(r.backup) }
        default: break
        }
    }

    /// Return on selected Archive rows: what the first one's button does (Add back, or Undo for a tool added
    /// back), for the selected rows of that kind. Nil when nothing is selected.
    public func archiveReturnAction(for ids: [String]) -> (action: RowMenuAction, ids: [String])? {
        let rows = listedArchiveRows(for: ids)
        guard let first = rows.first else { return nil }
        switch first {
        case .archived:
            return (.addBack, rows.compactMap { if case .archived(let r) = $0 { return r.id } else { return nil } })
        case .addedBack:
            return (.undo, rows.compactMap { if case .addedBack(let a) = $0 { return a.id } else { return nil } })
        }
    }

    public func performArchiveReturn(ids: [String]) async {
        guard !isBusy, let plan = archiveReturnAction(for: ids) else { return }
        await performArchiveAction(plan.action, ids: plan.ids)
    }

    /// Add back. Free mode: it can be undone (Undo removes it again, to the Archive), so it runs at once and the row
    /// stays, "Added back", with Undo. Teams mode: the runner then adds the skill to the portal, and a later Remove
    /// leaves it there rather than in the Archive, so it asks first (once, for the whole selection).
    public func addBack(_ id: String) async { await addBack([id]) }

    public func addBack(_ ids: [String]) async {
        guard !isBusy, !ids.isEmpty else { return }
        if isTeamsMode {
            presentations.present(.addBackConfirm(ids))
        } else {
            await runAddBack(ids)
        }
    }

    /// One tool or a selection, one after the other (never two runs at once). One tool: the row says it, or a
    /// notice, or the name-taken sheet. A selection: one notice says how many were added back and, of those that
    /// were not, why (the runner's own words); nothing opens a sheet.
    func runAddBack(_ ids: [String]) async {
        guard !isBusy, !ids.isEmpty else { return }
        if ids.count == 1 { _ = await runAddBackOne(ids[0], alone: true); return }
        var added = 0
        var refused: [String] = []
        for id in ids {
            let (outcome, words) = await runAddBackOne(id, alone: false)
            if outcome == .notRun { break }
            if outcome == .restored { added += 1 } else if outcome == .refused {
                refused.append(words ?? Copy.text(.noticeNotFound))
            }
        }
        addBackNotice = Self.addBackResult(added: added, refused: refused)
    }

    /// The one notice a selection's Add back leaves.
    static func addBackResult(added: Int, refused: [String]) -> String? {
        var seen = Set<String>()
        let words = refused.filter { seen.insert($0).inserted }.joined(separator: " ")
        if refused.isEmpty { return added == 0 ? nil : Copy.format(.addedBackMany, added) }
        return added == 0 ? Copy.format(.addedBackNone, words) : Copy.format(.addedBackSome, added, refused.count, words)
    }

    /// `scenery local restore-one <id>`, then the scan and the list are read again. When it worked the tool leaves
    /// the Archive and is in All tools again: in free mode its row stays as "Added back" with Undo (no notice, the
    /// row says it); otherwise, or when the scan does not list it, a notice says so. When the name or path is taken
    /// (or the tool is no longer in the Archive) nothing was changed and the runner's own words are shown (`alone`:
    /// in a sheet or the notice; otherwise they come back for the selection's one notice).
    private func runAddBackOne(_ id: String, alone: Bool) async -> (AddBackOutcome, String?) {
        guard !isBusy else { return (.notRun, nil) }
        let entry = archive?.items.first { $0.id == id }
        let shown = archiveListRows
        let name = entry?.name ?? ActionSummarizer.displayName(id)
        let wasSelected = archiveSelection.contains(id)
        let (outcome, words) = await restoreArchivedDetailed(id, report: alone)
        guard outcome == .restored else { return (outcome, words) }
        if !isTeamsMode, let entry, let row = ArchivePresenter.rows(LocalArchiveReport(presence: archive?.presence ?? .freeMode,
                                                                                     items: [entry])).first,
           let live = addedBackCopies(kind: entry.kind, name: entry.name) {
            addedBackRows.removeAll { $0.row.id == id }
            addedBackRows.append(AddedBackRow(row: row, index: shown.firstIndex { $0.id == id } ?? 0,
                                              ids: live.ids, toolKey: live.key))
            // The row changes id (Archive row to Added back row): the selection follows it, so Return runs Undo on it.
            if wasSelected, let added = addedBackRows.last(where: { $0.row.id == id }) { archiveSelection.insert(added.id) }
        } else if alone {
            addBackNotice = Copy.format(.addedBackOne, name)
        }
        return (outcome, words)
    }

    /// The copies of a tool just added back that its Undo removes: the listed tool of that kind and name, every
    /// copy of it that offers Remove.
    private func addedBackCopies(kind: ItemKind, name: String) -> (ids: [String], key: String)? {
        guard let inventory = saved?.snapshot.inventory else { return nil }
        let listed = ResultsSections.listed(inventory).items
        guard let first = listed.first(where: { $0.kind == kind && $0.name == name }) else { return nil }
        let key = ResultsSections.toolKey(first)
        let rows = itemRowsByID
        let ids = listed.filter { ResultsSections.toolKey($0) == key && rows[$0.id]?.actions.contains(.remove) == true }
            .map(\.id).sorted()
        return ids.isEmpty ? nil : (ids, key)
    }

    /// Undo on an "Added back" row: removes the tool again (`scenery local remove`), so it is back in the Archive,
    /// with no dialog. When it worked the row is a plain Archive row again; when it did not, the runner's words show
    /// and the row stays.
    public func undoAddBack(_ rowID: String) async {
        guard !isBusy, let row = addedBackRows.first(where: { $0.id == rowID }) else { return }
        let wasSelected = archiveSelection.contains(rowID)
        let ran = await remove(row.ids)
        // The list says it (the tool is in the Archive again), not a notice.
        removeNotice = nil
        if ran, !listedToolKeys.contains(row.toolKey) {
            addedBackRows.removeAll { $0.id == rowID }
            // The row is a plain Archive row again (its first id): the selection follows it, so Return runs Add back.
            if wasSelected, archiveListRows.contains(where: { $0.id == row.row.id }) { archiveSelection.insert(row.row.id) }
        }
    }

    enum AddBackOutcome { case restored, refused, notRun }

    /// The run behind Add back and Undo: `restore-one`, the rescan, then the Archive read again. A refusal shows the
    /// runner's own words.
    func restoreArchived(_ id: String) async -> AddBackOutcome {
        await restoreArchivedDetailed(id, report: true).0
    }

    /// As `restoreArchived`; `report: false` shows no sheet or notice for a refusal and hands the words back instead.
    func restoreArchivedDetailed(_ id: String, report: Bool) async -> (AddBackOutcome, String?) {
        let name = archive?.items.first { $0.id == id }?.name ?? ActionSummarizer.displayName(id)
        var result: LocalCommandResult?
        let ran = await run(needsFile: false, quiet: { r in
            r.exitCode == 0 && !r.report.results.isEmpty && r.report.results.allSatisfy { $0.result == .restored }
        }) { runner, _ in
            let r = try await runner.restoreOne([id])
            result = r
            return r
        }
        var outcome = AddBackOutcome.notRun
        var refusalWords: String?
        if ran, let r = result {
            let results = r.report.results
            if r.exitCode == 0, !results.isEmpty, results.allSatisfy({ $0.result == .restored }) {
                lastSummary = nil
                outcome = .restored
            } else if !results.isEmpty,
                      results.allSatisfy({ [.nameTaken, .notFound, .refused].contains($0.result) }) {
                lastSummary = nil
                let words = results.map(\.message).filter { !$0.isEmpty }
                let sentence = words.isEmpty ? Copy.text(.noticeNotFound) : words.joined(separator: " ")
                refusalWords = sentence
                if report {
                    if results.contains(where: { $0.result == .nameTaken }) {
                        presentations.present(.addBackRefused(AddBackRefusal(name: name, message: sentence)))
                    } else {
                        actionMessage = sentence
                    }
                }
                outcome = .refused
            } else {
                outcome = .refused
            }
        }
        await loadArchive()
        return (outcome, refusalWords)
    }

    /// Undo on a removed row: adds the tool back from the Archive (as Add back does). When it worked the row is a
    /// live row again (the rescan lists it); no notice, the row is the answer. When it did not, the runner's words
    /// are shown and the row stays removed only while the Archive still lists the tool.
    public func undoRemove(_ rowID: String) async {
        guard !isBusy, let row = removedRows.first(where: { $0.id == rowID }), let archiveID = row.archiveID else { return }
        let outcome = await restoreArchived(archiveID)
        let stillArchived = archive?.items.contains { $0.id == archiveID } == true
        if outcome == .restored || !stillArchived {
            removedRows.removeAll { $0.id == rowID }
        }
    }

    /// The list's rows: the live rows plus this page's removed rows, each in the place it had (the list's own
    /// order: kind, then name). A removed row whose tool is listed again is left out.
    public func listRows(_ live: [RowPresentation]) -> [ListRow] {
        let byID = Dictionary((saved?.snapshot.inventory.items ?? []).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let tools = live.map { row in ListRow(content: .tool(row), kind: byID[row.id]?.kind ?? .unknown) }
        let liveKeys = Set(live.compactMap { byID[$0.id].map(ResultsSections.toolKey) })
        let removed = removedRows.filter { $0.category == sidebarSelection && !liveKeys.contains($0.toolKey) }
        guard !removed.isEmpty else { return tools }
        let all = tools + removed.map { ListRow(content: .removed($0), kind: $0.kind) }
        return all.enumerated().sorted { a, b in
            let (x, y) = (a.element, b.element)
            if ResultsSections.rank(x.kind) != ResultsSections.rank(y.kind) {
                return ResultsSections.rank(x.kind) < ResultsSections.rank(y.kind)
            }
            let c = x.name.localizedCaseInsensitiveCompare(y.name)
            return c == .orderedSame ? a.offset < b.offset : c == .orderedAscending
        }.map(\.element)
    }

    /// The rows on screen a Remove of `eligible` can leave as removed rows (only on a kind list, never on Action
    /// needed or the Archive), each with the ids of it that are being removed.
    private func undoCandidates(_ eligible: [String]) -> [(row: RemovedRow, removing: [String])] {
        guard SidebarCategory.allCases.contains(sidebarSelection), let inventory = saved?.snapshot.inventory else { return [] }
        let byID = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let wanted = Set(eligible)
        return visibleRows.compactMap { row in
            let removing = row.ids.filter(wanted.contains)
            guard !removing.isEmpty, let item = byID[row.id] else { return nil }
            return (RemovedRow(row: row, kind: item.kind, toolKey: ResultsSections.toolKey(item),
                               category: sidebarSelection), removing)
        }
    }

    /// Gives each new removed row the Archive id Undo adds back: the Archive entry with one of the row's own ids
    /// (a removed skill keeps its id), else the newest entry of the same kind and name (the runner stashes an
    /// earlier removal of a name under `removed:<slug>:<token>`). A row with no entry has no Undo and is dropped.
    private func resolveArchiveIDs() {
        let items = archive?.items ?? []
        var used = Set(removedRows.compactMap(\.archiveID))
        var out: [RemovedRow] = []
        for var row in removedRows {
            if row.archiveID == nil {
                let hit = items.first { !used.contains($0.id) && row.row.ids.contains($0.id) }
                    ?? items.first { !used.contains($0.id) && $0.kind == row.kind && $0.name == row.name }
                guard let hit else { continue }
                used.insert(hit.id)
                row.archiveID = hit.id
            }
            out.append(row)
        }
        removedRows = out
    }

    /// Remove of copies the rows offer it for. A market plugin is removed whole, from every client, by the
    /// market's own uninstall; everything else by `scenery local remove`. A Remove that can be undone leaves each
    /// removed row in place with Undo (no notice); otherwise a clean run (every copy removed) shows the short notice
    /// with its way back, and anything else stays in the summary as the runner worded it. A list already read is
    /// read again. Returns whether a command ran.
    func remove(_ eligible: [String]) async -> Bool {
        let notice = removedNotice(eligible)
        let candidates = removeIsUndoable(eligible) ? undoCandidates(eligible) : []
        let plugins = marketPluginItemIDs(for: eligible)
        let others = eligible.filter { !plugins.keys.contains($0) }
        removeNotice = nil
        var ran = false
        var clean = true
        var removedIDs = Set<String>()
        if !others.isEmpty {
            var result: LocalCommandResult?
            ran = await run(needsFile: false, quiet: { r in
                r.exitCode == 0 && !r.report.results.isEmpty && r.report.results.allSatisfy { $0.result == .removed }
            }) { runner, _ in
                let r = try await runner.remove(others)
                result = r
                return r
            }
            clean = result.map { r in
                r.exitCode == 0 && !r.report.results.isEmpty && r.report.results.allSatisfy { $0.result == .removed }
            } ?? false
            removedIDs = Set(result?.report.results.filter { $0.result == .removed }.map(\.id) ?? [])
        }
        if !plugins.isEmpty {
            await uninstall(Array(Set(plugins.values)).sorted())
            ran = true
            clean = clean && error == nil && actionMessage == nil
        }
        // The rows really gone (every copy removed, not listed by the rescan) stay as removed rows.
        let listed = listedToolKeys
        let fresh = ran ? candidates.filter { c in
            c.removing.allSatisfy(removedIDs.contains) && !listed.contains(c.row.toolKey)
        } : []
        var covered = Set<String>()
        var archiveRead = false
        if !fresh.isEmpty {
            let keys = Set(fresh.map(\.row.toolKey))
            removedRows.removeAll { keys.contains($0.toolKey) }
            removedRows.append(contentsOf: fresh.map(\.row))
            await loadArchive()
            archiveRead = true
            resolveArchiveIDs()
            let kept = Set(removedRows.map(\.toolKey))
            covered = Set(fresh.filter { kept.contains($0.row.toolKey) }.flatMap(\.removing))
        }
        if ran && clean {
            lastSummary = nil
            // The rows say it; the notice is only for what has no removed row.
            removeNotice = Set(eligible).isSubset(of: covered) ? nil : notice
        }
        if ran, archive != nil, !archiveRead { await loadArchive() }
        return ran
    }
}

/// A tool removed with a Remove that can be undone, shown in its place in the list until the user leaves the page:
/// the name muted, a typed "Removed" state, no checkbox, and Undo.
public struct RemovedRow: Equatable, Identifiable {
    /// The row as it was listed before the Remove.
    public let row: RowPresentation
    public let kind: ItemKind
    /// `ResultsSections.toolKey` of the tool (a live row of the same tool replaces it).
    let toolKey: String
    /// The page it was removed on.
    let category: SidebarCategory
    /// The Archive id Undo adds back (`scenery local restore-one`); nil until the Archive was read.
    public internal(set) var archiveID: String?

    public var id: String { "removed\u{1F}" + row.id }
    public var name: String { row.name }
    public var canUndo: Bool { archiveID != nil }
    /// The Status word the row shows.
    public var status: StatusWord { ToolStatus.removed }
}

/// One row of a kind list: a tool on this Mac, or one just removed from it.
public struct ListRow: Equatable, Identifiable {
    public enum Content: Equatable {
        case tool(RowPresentation)
        case removed(RemovedRow)
    }

    public let content: Content
    public let kind: ItemKind

    public var id: String {
        switch content {
        case .tool(let r): return r.id
        case .removed(let r): return r.id
        }
    }

    public var name: String {
        switch content {
        case .tool(let r): return r.name
        case .removed(let r): return r.name
        }
    }

    public var isRemoved: Bool { if case .removed = content { return true } else { return false } }
}
