import Foundation
import Testing
@testable import SceneryKit

/// A Remove that can be undone (the tool goes to the Archive) acts at once and leaves the row in place as a removed
/// row with Undo; one that cannot (Teams, the Marketplace, a mix) still asks first.
@MainActor
struct RemoveUndoTests {
    private let fetcher = "skill:shared:fetcher"
    private let notes = "skill:shared:notes"

    private func snapshot(without ids: Set<String>) throws -> InventorySnapshot {
        let full = try Fixtures.inventory("inventory-managed.json")
        return InventorySnapshot(
            inventory: Inventory(schema: full.schema, runnerVersion: full.runnerVersion, scannedAt: full.scannedAt,
                                 items: full.items.filter { !ids.contains($0.id) }),
            raw: Data("{}".utf8))
    }

    private func full() throws -> InventorySnapshot {
        InventorySnapshot(inventory: try Fixtures.inventory("inventory-managed.json"),
                          raw: try Fixtures.data("inventory-managed.json"))
    }

    private func archive(_ items: [(String, String)]) -> LocalArchiveReport {
        LocalArchiveReport(presence: .freeMode, items: items.map {
            ArchivedTool(id: $0.0, kind: .skill, name: $0.1, removedAt: nil, backup: "~/backup/\($0.1)")
        })
    }

    private func removed(_ ids: [String]) -> LocalCommandResult {
        LocalCommandResult(report: LocalReport(
            schema: 1, command: "remove", presence: .freeMode,
            results: ids.map { LocalItemResult(id: $0, result: .removed, message: "Removed.", candidates: []) },
            setAside: nil), exitCode: 0)
    }

    private func local(_ file: String) throws -> LocalCommandResult {
        LocalCommandResult(report: try Fixtures.report(file), exitCode: try Fixtures.entry(file).exit)
    }

    /// A free-mode model whose runner drops the removed tools from the next scan and lists them in the Archive.
    private func freeModel(_ folder: AppFolder, archiveItems: [(String, String)]? = nil) async throws
        -> (AppModel, FakeRunnerClient) {
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        f.archiveResult = .success(archive(archiveItems ?? [(fetcher, "fetcher")]))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        f.onRemove = { [self] in
            if case .remove(let ids) = f.calls.last { f.inventoryResult = .success(try! snapshot(without: Set(ids))) }
        }
        return (m, f)
    }

    // MARK: Acting at once

    @Test func an_undoable_remove_acts_at_once_and_leaves_a_removed_row_with_undo() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder)
        #expect(m.removeTitle([fetcher]) == "Remove")
        let skillsBefore = m.displayCounts?.skills
        await m.requestRemove([fetcher])
        #expect(m.pendingRemove == nil && !m.presentationActive, "no confirmation")
        #expect(f.calls.suffix(3) == [.remove([fetcher]), .inventory, .archive])
        let row = try #require(m.removedRows.first)
        #expect(m.removedRows.count == 1 && row.name == "fetcher" && row.archiveID == fetcher && row.canUndo)
        #expect(m.removeNotice == nil, "the row says it, not a banner")
        // In its place, among the live rows: fetcher sorts before notes and pdf-tools.
        let live = ResultsSections.rows(m.saved!.snapshot.inventory, category: .all, managementAllowed: true)
        let list = m.listRows(live)
        let skills = list.filter { $0.kind == .skill }
        #expect(skills.map(\.name) == ["fetcher", "notes", "pdf-tools"])
        #expect(skills.first?.isRemoved == true)
        // Still counted while its row stays (Removed), not tickable.
        #expect(m.displayCounts?.skills == skillsBefore)
        // A removed row is not a live row: it is not selectable.
        #expect(!m.listedRowIDs.contains(row.id))
        m.selectAllRows()
        #expect(!m.selection.contains(row.id))
    }

    @Test func a_claude_code_plugin_is_removed_at_once_and_undo_adds_it_back_from_the_archive() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let acme = "plugin:claude-code:acme-toolkit@acme"
        let archiveID = "removed-plugin:acme-toolkit@acme:18f0-1-0"
        let (m, f) = try await freeModel(folder)
        f.archiveResult = .success(LocalArchiveReport(presence: .freeMode, items: [
            ArchivedTool(id: archiveID, kind: .plugin, name: "acme-toolkit", removedAt: nil, backup: "~/b")]))
        f.localResult = .success(removed([acme]))
        // Undoable, so no dialog and no ellipsis.
        #expect(m.removeIsUndoable([acme]))
        #expect(m.removeTitle([acme]) == "Remove")
        await m.requestRemove([acme])
        #expect(m.pendingRemove == nil && !m.presentationActive, "no confirmation")
        #expect(f.calls.contains(.remove([acme])))
        let row = try #require(m.removedRows.first)
        #expect(row.kind == .plugin && row.name == "acme-toolkit" && row.archiveID == archiveID && row.canUndo)
        #expect(m.removeNotice == nil)
        // Undo runs restore-one with the plugin's Archive id.
        f.restoreOneResult = .success(try local("local-restore-one.json"))
        f.onRestoreOne = { [self] in f.inventoryResult = .success(try! full()) }
        f.archiveResult = .success(archive([]))
        let before = f.calls.count
        await m.undoRemove(row.id)
        #expect(Array(f.calls.dropFirst(before)) == [.restoreOne([archiveID]), .inventory, .archive])
        #expect(m.removedRows.isEmpty)
    }

    @Test func a_plugin_the_runner_would_refuse_offers_no_remove_and_says_why() {
        // A project install, Scenery Teams' marketplace left after sign-out, files outside the cache: the runner's
        // inventory says `removable: false`, so the app offers nothing that would only fail.
        for state in [ItemState.unmanaged, .disabled] {
            let item = makeItem(id: "plugin:claude-code:p@scenery", kind: .plugin, name: "p", state: state,
                                enabled: state == .unmanaged, removable: false)
            let row = RowPresenter.make(item, managementAllowed: true)
            #expect(!row.removable, "\(state)")
            #expect(row.actions == (state == .disabled ? [.turnOn] : []))
            let page = DetailPresenter.make(item, managementAllowed: true)
            #expect(page.removalNote == Copy.text(.detailNotRemovableClaudePlugin), "\(state)")
            #expect(!page.notes.contains(Copy.text(.detailClaudePluginRestart)))
        }
        // Nil (an older runner's inventory) offers no Remove either.
        let unknown = InventoryItem(id: "plugin:claude-code:q@m", kind: .plugin, client: "claude-code", name: "q",
                                    path: "~/q", contentHash: nil, state: .unmanaged, enabled: true, marketplace: "m",
                                    protected: false, paidOnly: false,
                                    check: makeItem().check)
        #expect(!RowPresenter.make(unknown, managementAllowed: true).removable)
    }

    @Test func the_fixture_plugins_carry_the_runners_answer() throws {
        let inv = try Fixtures.inventory("inventory-managed.json")
        #expect(inv.items.first { $0.id == "plugin:claude-code:acme-toolkit@acme" }?.removable == true)
        #expect(inv.items.first { $0.id == "plugin:claude-code:github@claude-plugins-official" }?.removable == false)
        #expect(inv.items.first { $0.kind == .skill }?.removable == nil)
    }

    @Test func teams_mode_offers_no_remove_for_a_plugin_claude_code_installed() {
        let item = makeItem(id: "plugin:claude-code:p@m", kind: .plugin, name: "p", enabled: true)
        #expect(!RowPresenter.make(item, managementAllowed: false, teamsMode: true).removable)
        #expect(RowPresenter.make(item, managementAllowed: true).removable)
        // Anthropic's own plugins stay protected.
        let official = makeItem(id: "plugin:claude-code:g@claude-plugins-official", kind: .plugin, name: "g",
                                enabled: true, isProtected: true)
        #expect(!RowPresenter.make(official, managementAllowed: true).removable)
    }

    @Test func the_archive_id_is_matched_by_name_when_the_runner_stashed_it_under_another_id() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder, archiveItems: [("removed:fetcher:abc", "fetcher"), ("removed:fetcher:old", "fetcher")])
        await m.requestRemove([fetcher])
        #expect(m.removedRows.first?.archiveID == "removed:fetcher:abc", "the newest entry")
    }

    @Test func a_remove_the_archive_does_not_list_keeps_the_old_notice_and_no_row() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder, archiveItems: [])
        await m.requestRemove([fetcher])
        #expect(m.removedRows.isEmpty)
        #expect(m.removeNotice == RemoveNotice(text: "Removed fetcher. It is in the Archive.", link: .archive))
    }

    @Test func a_tool_still_listed_after_the_remove_gets_no_removed_row() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder)
        f.onRemove = nil  // the scan still lists it
        await m.requestRemove([fetcher])
        #expect(m.removedRows.isEmpty)
    }

    @Test func the_other_ways_back_still_ask_first() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder)
        let source = InventorySource(origin: "local_market", repo: "o/r", commit: "abc1234",
                                     itemId: "market:o/r:skill:skills/pdf")
        let base = makeItem(id: "skill:shared:pdf", client: "shared", name: "pdf", state: .managed)
        let market = InventoryItem(id: base.id, kind: base.kind, client: base.client, name: base.name, path: base.path,
                                   contentHash: nil, state: .managed, enabled: nil, marketplace: nil, protected: false,
                                   paidOnly: false, check: base.check, source: source)
        let own = makeItem(id: notes, client: "shared", name: "notes", state: .managed)
        f.inventoryResult = .success(InventorySnapshot(
            inventory: Inventory(schema: 1, runnerVersion: "2.9.0", scannedAt: "2026-12-14T10:00:00Z", items: [market, own]),
            raw: Data("{}".utf8)))
        await m.scan()
        // Marketplace.
        #expect(m.removeTitle([market.id]) == "Remove\u{2026}")
        await m.requestRemove([market.id])
        #expect(m.pendingRemove == [market.id])
        m.cancelRemove()
        viewReportsDismissed(m.presentations)
        // Mixed.
        await m.requestRemove([market.id, notes])
        #expect(m.pendingRemove == [market.id, notes])
        m.cancelRemove()
        #expect(!f.calls.contains { if case .remove = $0 { return true } else { return false } })
    }

    @Test func teams_remove_still_asks_first() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-remove-teams.json")
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        #expect(m.removeTitle(["skill:shared:mine"]) == "Remove\u{2026}")
        await m.requestRemove(["skill:shared:mine"])
        #expect(m.pendingRemove == ["skill:shared:mine"])
        await m.confirmPendingRemove()
        #expect(m.removedRows.isEmpty, "Teams has no Undo: the way back is the portal")
        #expect(m.removeNotice?.link == .portal)
    }

    // MARK: Undo

    @Test func undo_adds_the_tool_back_with_its_archive_id_and_the_row_returns() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder)
        await m.requestRemove([fetcher])
        let row = try #require(m.removedRows.first)
        f.restoreOneResult = .success(try local("local-restore-one.json"))
        f.onRestoreOne = { [self] in f.inventoryResult = .success(try! full()) }
        f.archiveResult = .success(archive([]))
        let before = f.calls.count
        await m.undoRemove(row.id)
        #expect(Array(f.calls.dropFirst(before)) == [.restoreOne([fetcher]), .inventory, .archive])
        #expect(m.removedRows.isEmpty)
        #expect(m.addBackNotice == nil && m.actionMessage == nil && m.error == nil, "the row itself is the answer")
        let live = ResultsSections.rows(m.saved!.snapshot.inventory, category: .all, managementAllowed: true)
        #expect(m.listRows(live).filter(\.isRemoved).isEmpty)
        #expect(m.listRows(live).contains { $0.name == "fetcher" })
    }

    @Test func a_failed_undo_shows_the_runners_words_and_keeps_the_row_while_it_is_in_the_archive() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder)
        await m.requestRemove([fetcher])
        let row = try #require(m.removedRows.first)
        f.restoreOneResult = .success(try local("local-restore-one-name-taken.json"))
        await m.undoRemove(row.id)
        let words = try Fixtures.report("local-restore-one-name-taken.json").results[0].message
        // The name-taken refusal is a sheet now (Task 8), not the inline notice; the runner's words are its text.
        #expect(m.actionMessage == nil)
        guard case .addBackRefused(let refusal)? = m.presentations.current?.presentation else {
            Issue.record("expected the refusal sheet"); return
        }
        #expect(refusal.message == words)
        m.closeAddBackRefused()
        #expect(m.removedRows.map(\.id) == [row.id], "still in the Archive")
        // Not in the Archive any more: the row goes.
        f.restoreOneResult = .success(LocalCommandResult(report: LocalReport(
            schema: 1, command: "restore_one", presence: .freeMode,
            results: [LocalItemResult(id: fetcher, result: .notFound, message: "Not in the Archive.", candidates: [])],
            setAside: nil), exitCode: 0))
        f.archiveResult = .success(archive([]))
        await m.undoRemove(row.id)
        #expect(m.actionMessage == "Not in the Archive.")
        #expect(m.removedRows.isEmpty)
    }

    // MARK: When removed rows go

    @Test func removed_rows_go_when_the_person_leaves_the_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder)
        await m.requestRemove([fetcher])
        #expect(m.removedRows.count == 1)
        // A detail page and back keeps them.
        m.showDetail(notes)
        m.closeDetail()
        #expect(m.removedRows.count == 1)
        m.selectSidebar(.category(.skills))
        #expect(m.removedRows.isEmpty)
    }

    @Test func a_whole_mac_restore_drops_removed_rows() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder)
        await m.requestRemove([fetcher])
        #expect(m.removedRows.count == 1)
        f.localResult = .failure(.helperMissing)
        await m.restore()
        #expect(m.removedRows.isEmpty)
    }

    // MARK: Several rows

    @Test func a_bulk_remove_of_archive_tools_acts_at_once_and_each_row_gets_undo() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await freeModel(folder, archiveItems: [(notes, "notes"), (fetcher, "fetcher")])
        f.localResult = .success(removed([fetcher, notes]))
        m.selection = [fetcher, notes]
        #expect(m.menuEntries(for: [fetcher, notes]).last?.title == "Remove 2 tools", "no ellipsis: nothing asks")
        await m.removeSelected()
        #expect(m.pendingRemove == nil && !m.presentationActive)
        #expect(m.selection.isEmpty)
        #expect(Set(m.removedRows.map(\.archiveID)) == [fetcher, notes])
        #expect(m.removeNotice == nil)
    }
}
