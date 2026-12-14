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
        archiveGeneration += 1
        archive = nil
        archiveError = nil
        archiveLoading = false
    }

    /// The Remove notice's Archive button.
    public func openArchive() {
        selectSidebar(.category(.archive))
    }

    /// The Teams line's portal button: the user's skills there.
    public func openArchivedInPortal() { openPortal(.mySkills) }

    /// Add back: `scenery local restore-one <id>`, then the scan and the list are read again. When it worked the
    /// tool leaves the Archive, is in All tools again and a notice says so. When the name or path is taken (or the
    /// tool is no longer in the Archive) nothing was changed and the runner's own words are shown.
    public func addBack(_ id: String) async {
        guard !isBusy else { return }
        let name = archive?.items.first { $0.id == id }?.name ?? ActionSummarizer.displayName(id)
        var result: LocalCommandResult?
        let ran = await run(needsFile: false) { runner, _ in
            let r = try await runner.restoreOne([id])
            result = r
            return r
        }
        if ran, let r = result {
            let results = r.report.results
            if r.exitCode == 0, !results.isEmpty, results.allSatisfy({ $0.result == .restored }) {
                lastSummary = nil
                addBackNotice = Copy.format(.addedBackOne, name)
            } else if !results.isEmpty,
                      results.allSatisfy({ [.nameTaken, .notFound, .refused].contains($0.result) }) {
                lastSummary = nil
                let words = results.map(\.message).filter { !$0.isEmpty }
                actionMessage = words.isEmpty ? Copy.text(.noticeNotFound) : words.joined(separator: " ")
            }
        }
        await loadArchive()
    }

    /// Remove of copies the rows offer it for. A market plugin is removed whole, from every client, by the
    /// market's own uninstall; everything else by `scenery local remove`. A clean run (every copy removed) shows the
    /// short notice with its way back; anything else stays in the summary as the runner worded it. A list already
    /// read is read again. Returns whether a command ran.
    func remove(_ eligible: [String]) async -> Bool {
        let notice = removedNotice(eligible)
        let plugins = marketPluginItemIDs(for: eligible)
        let others = eligible.filter { !plugins.keys.contains($0) }
        removeNotice = nil
        var ran = false
        var clean = true
        if !others.isEmpty {
            var result: LocalCommandResult?
            ran = await run(needsFile: false) { runner, _ in
                let r = try await runner.remove(others)
                result = r
                return r
            }
            clean = result.map { r in
                r.exitCode == 0 && !r.report.results.isEmpty && r.report.results.allSatisfy { $0.result == .removed }
            } ?? false
        }
        if !plugins.isEmpty {
            await uninstall(Array(Set(plugins.values)).sorted())
            ran = true
            clean = clean && error == nil && actionMessage == nil
        }
        if ran && clean {
            lastSummary = nil
            removeNotice = notice
        }
        if ran, archive != nil { await loadArchive() }
        return ran
    }
}
