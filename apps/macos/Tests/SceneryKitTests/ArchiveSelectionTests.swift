import AppKit
import Foundation
import SwiftUI
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// Add back on a selection (one run after another, one confirmation in Teams, one result notice), and the
/// Archive's keyboard and menu paths (Return runs the row's button, the Tool menu offers the Archive entries).
@MainActor
struct ArchiveSelectionTests {
    private func tool(_ name: String) -> ArchivedTool {
        ArchivedTool(id: "skill:shared:\(name)", kind: .skill, name: name, removedAt: "2026-12-02T14:02:00.000000Z",
                     backup: "~/Library/Application Support/Scenery/restore-backups/TS/adopted/\(name)")
    }

    private func result(_ name: String, _ outcome: String, _ message: String) throws -> LocalCommandResult {
        let json = """
        {"command":"restore_one","presence":"free_mode","schema":1,"results":[
        {"candidates":[],"id":"skill:shared:\(name)","message":"\(message)","result":"\(outcome)"}]}
        """
        return LocalCommandResult(report: try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8)),
                                  exitCode: outcome == "restored" ? 0 : 1)
    }

    private func model(_ f: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        return m
    }

    private func fake(_ names: [String]) throws -> FakeRunnerClient {
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(LocalArchiveReport(presence: .freeMode, items: names.map(tool)))
        for n in names { f.restoreOneByID["skill:shared:\(n)"] = .success(try result(n, "restored", "Added back.")) }
        return f
    }

    @Test func three_selected_all_added_back_one_after_another_with_one_notice() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(["a", "b", "c"])
        let m = await model(f, folder)
        let ids = ["skill:shared:a", "skill:shared:b", "skill:shared:c"]
        let before = f.calls.count
        await m.addBack(ids)
        let restores = f.calls.dropFirst(before).compactMap { call -> [String]? in
            if case .restoreOne(let x) = call { return x } else { return nil }
        }
        #expect(restores == ids.map { [$0] }, "one run per tool, in order")
        #expect(m.addBackNotice == "Added 3 back. They are in All tools again.")
        #expect(m.presentations.current == nil, "no sheet")
    }

    @Test func three_selected_one_refused_says_how_many_and_why() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(["a", "b", "c"])
        let why = "~/.claude/skills/b is in use. Nothing was changed."
        f.restoreOneByID["skill:shared:b"] = .success(try result("b", "name_taken", why))
        let m = await model(f, folder)
        await m.addBack(["skill:shared:a", "skill:shared:b", "skill:shared:c"])
        #expect(m.addBackNotice == "Added 2 back. 1 could not be added back. \(why)")
        #expect(m.presentations.current == nil, "a selection never opens the name-taken sheet")
        #expect(f.calls.filter { if case .restoreOne = $0 { return true } else { return false } }.count == 3,
                "a refusal does not stop the others")
        #expect(m.actionMessage == nil)
    }

    @Test func every_one_refused_says_nothing_was_added() {
        #expect(AppModel.addBackResult(added: 0, refused: ["It is in use.", "It is in use."]) == "Nothing was added back. It is in use.")
        #expect(AppModel.addBackResult(added: 0, refused: []) == nil)
    }

    @Test func teams_asks_once_for_the_whole_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json")
        f.archiveResult = .success(LocalArchiveReport(presence: .freeMode, items: ["a", "b", "c"].map(tool)))
        for n in ["a", "b", "c"] { f.restoreOneByID["skill:shared:\(n)"] = .success(try result(n, "restored", "ok")) }
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        let ids = ["skill:shared:a", "skill:shared:b", "skill:shared:c"]
        await m.addBack(ids)
        #expect(m.presentations.current?.presentation == .addBackConfirm(ids))
        let c = try #require(m.confirmation(for: .addBackConfirm(ids)))
        #expect(c.title == "Add 3 tools back to this Mac?")
        #expect(!f.calls.contains { if case .restoreOne = $0 { return true } else { return false } })
        await m.answer(.confirm, to: .addBackConfirm(ids))
        #expect(f.calls.filter { if case .restoreOne = $0 { return true } else { return false } }.count == 3)
        #expect(m.addBackNotice == "Added 3 back. They are in All tools again.")
    }

    // MARK: Menu and Return

    @Test func the_menu_is_built_for_the_whole_selection() {
        let one = RowMenu.archiveSelectionEntries(archived: 1, addedBack: 0, withBackup: 1)
        #expect(one.map(\.title) == ["Add back", "Show backup in Finder"])
        let many = RowMenu.archiveSelectionEntries(archived: 3, addedBack: 0, withBackup: 2)
        #expect(many.map(\.title) == ["Add back 3", "Show backup in Finder"])
        #expect(many.map(\.action) == [.addBack, .showInFinder] && many.map(\.enabled) == [true, true])
        #expect(RowMenu.archiveSelectionEntries(archived: 2, addedBack: 0, withBackup: 0).last?.enabled == false)
        #expect(RowMenu.archiveSelectionEntries(archived: 0, addedBack: 2, withBackup: 0).map(\.action) == [.undo])
        #expect(RowMenu.archiveSelectionEntries(archived: 0, addedBack: 0, withBackup: 0).isEmpty)
        #expect(!many.contains { $0.action == .row(.remove) }, "Remove is never offered on the Archive")
    }

    @Test func return_runs_the_rows_button_and_the_tool_menu_offers_the_archive_entries() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(["a", "b"])
        let m = await model(f, folder)
        #expect(m.archiveTableShowing && !m.archiveToolMenuEnabled, "nothing selected: no entries")
        m.archiveSelection = ["skill:shared:a", "skill:shared:b"]
        #expect(m.archiveToolMenuEnabled && m.toolMenuEnabled && !m.toolOpenEnabled, "entries yes, Open no")
        #expect(!m.toolRemoveEnabled, "Remove stays off on the Archive")
        let entries = m.archiveMenuEntries(for: m.selectedArchiveRowIDs)
        #expect(entries.map(\.title) == ["Add back 2", "Show backup in Finder"])
        let plan = try #require(m.archiveReturnAction(for: ["skill:shared:b", "skill:shared:a"]))
        #expect(plan.action == .addBack && plan.ids == ["skill:shared:b", "skill:shared:a"])
        let before = f.calls.count
        await m.performArchiveReturn(ids: ["skill:shared:a"])
        #expect(f.calls.dropFirst(before).contains(.restoreOne(["skill:shared:a"])), "Return added the tool back")
        #expect(m.archiveReturnAction(for: []) == nil)
    }

    @Test func select_all_fills_the_archive_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = await model(try fake(["a", "b", "c"]), folder)
        #expect(m.pageTableShowing)
        m.selectAllRows()
        #expect(m.archiveSelection == ["skill:shared:a", "skill:shared:b", "skill:shared:c"])
        #expect(m.selection.isEmpty, "the tool lists' selection is not touched")
    }

    @Test func an_id_that_leaves_and_returns_is_not_selected_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(["a", "b"])
        let m = await model(f, folder)
        m.archiveSelection = ["skill:shared:a", "skill:shared:b"]
        f.archiveResult = .success(LocalArchiveReport(presence: .freeMode, items: [tool("b")]))
        await m.loadArchive()
        #expect(m.archiveSelection == ["skill:shared:b"], "a left with the list")
        f.archiveResult = .success(LocalArchiveReport(presence: .freeMode, items: [tool("a"), tool("b")]))
        await m.loadArchive()
        #expect(m.archiveSelection == ["skill:shared:b"], "a came back unselected")
    }

    @Test func the_selection_goes_when_the_page_changes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = await model(try fake(["a"]), folder)
        m.archiveSelection = ["skill:shared:a"]
        m.selectSidebar(.category(.all))
        #expect(m.archiveSelection.isEmpty && !m.archiveTableShowing)
    }

    @Test func return_in_the_table_goes_to_on_return_and_a_click_only_to_on_open() {
        var opened: [[String]] = [], returned: [[String]] = []
        let selection = Binding<Set<String>>(get: { ["a"] }, set: { _ in })
        let sort = Binding<TableSort>(get: { ("name", true) }, set: { _ in })
        let row = ToolTableRow(id: "a", cells: ["name": .name("a", symbol: "sparkles")], accessibilityLabel: "a",
                               moreLabel: "more", name: "a")
        let spec = ToolTable(columns: ToolColumns.archive(), rows: [row], selection: selection, sort: sort,
                             onOpen: { opened.append($0) }, onDelete: {}, menu: { _ in [] }, onPerform: { _, _ in },
                             onReturn: { returned.append($0) })
        let coordinator = ToolTableCoordinator(spec)
        let table = ToolTable.makeTable(coordinator: coordinator)
        table.frame = NSRect(x: 0, y: 0, width: 900, height: 400)
        coordinator.update(spec)
        coordinator.returnPressed()
        #expect(returned == [["a"]] && opened.isEmpty)
        coordinator.open()
        #expect(opened == [["a"]] && returned.count == 1)
    }
}
