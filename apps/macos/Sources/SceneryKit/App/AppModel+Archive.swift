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

    /// Add back. Free mode: it can be undone (Undo removes it again, to the Archive), so it runs at once and the row
    /// stays, "Added back", with Undo. Teams mode: the runner then adds the skill to the portal, and a later Remove
    /// leaves it there rather than in the Archive, so it asks first.
    public func addBack(_ id: String) async {
        guard !isBusy else { return }
        if isTeamsMode {
            presentations.present(.addBackConfirm(id))
        } else {
            await runAddBack(id)
        }
    }

    /// `scenery local restore-one <id>`, then the scan and the list are read again. When it worked the tool leaves
    /// the Archive and is in All tools again: in free mode its row stays as "Added back" with Undo (no notice, the
    /// row says it); otherwise, or when the scan does not list it, a notice says so. When the name or path is taken
    /// (or the tool is no longer in the Archive) nothing was changed and the runner's own words are shown.
    func runAddBack(_ id: String) async {
        guard !isBusy else { return }
        let entry = archive?.items.first { $0.id == id }
        let shown = archiveListRows
        let name = entry?.name ?? ActionSummarizer.displayName(id)
        guard await restoreArchived(id) == .restored else { return }
        if !isTeamsMode, let entry, let row = ArchivePresenter.rows(LocalArchiveReport(presence: archive?.presence ?? .freeMode,
                                                                                     items: [entry])).first,
           let live = addedBackCopies(kind: entry.kind, name: entry.name) {
            addedBackRows.removeAll { $0.row.id == id }
            addedBackRows.append(AddedBackRow(row: row, index: shown.firstIndex { $0.id == id } ?? 0,
                                              ids: live.ids, toolKey: live.key))
        } else {
            addBackNotice = Copy.format(.addedBackOne, name)
        }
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
        let ran = await remove(row.ids)
        // The list says it (the tool is in the Archive again), not a notice.
        removeNotice = nil
        if ran, !listedToolKeys.contains(row.toolKey) {
            addedBackRows.removeAll { $0.id == rowID }
        }
    }

    enum AddBackOutcome { case restored, refused, notRun }

    /// The run behind Add back and Undo: `restore-one`, the rescan, then the Archive read again. A refusal shows the
    /// runner's own words.
    func restoreArchived(_ id: String) async -> AddBackOutcome {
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
                if results.contains(where: { $0.result == .nameTaken }) {
                    presentations.present(.addBackRefused(AddBackRefusal(name: name, message: sentence)))
                } else {
                    actionMessage = sentence
                }
                outcome = .refused
            } else {
                outcome = .refused
            }
        }
        await loadArchive()
        return outcome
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
