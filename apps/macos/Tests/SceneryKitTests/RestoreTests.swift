import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct RestoreTests {
    private func parts(_ folder: AppFolder) -> (ScanStore, AppStateStore) {
        (ScanStore(folder: folder), AppStateStore(folder: folder))
    }

    private func scanned(_ fake: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let (s, a) = parts(folder)
        let m = AppModel(runner: fake, scans: s, appState: a)
        m.start()
        await m.scan()
        return m
    }

    private func failedResult() throws -> LocalCommandResult {
        let base = try Fixtures.report("local-restore.json")
        let items = base.results + [LocalItemResult(
            id: "skill:shared:broken", result: .failed, message: "Could not copy it back.", candidates: [])]
        return LocalCommandResult(
            report: LocalReport(schema: 1, command: "restore", presence: .freeMode, results: items,
                                setAside: base.setAside),
            exitCode: 1)
    }

    @Test func restore_fixture_report_lists_set_aside() throws {
        let r = try Fixtures.report("local-restore.json")
        let model = RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 0))
        #expect(model.setAside == ["~/Scenery-restored/pdf-tools"])
        #expect(model.lines.count == 3)
        #expect(model.failures.isEmpty)
        #expect(!model.nothingToRestore)
        #expect(model.lines[0].id == "skill:shared:fetcher")
        #expect(model.lines[0].text == "Put back at ~/.claude/skills/fetcher.")
    }

    @Test func nothing_to_restore() async throws {
        let r = try Fixtures.report("local-restore-nothing.json")
        let model = RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 0))
        #expect(model.nothingToRestore)
        #expect(model.lines.isEmpty && model.setAside.isEmpty)

        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore-nothing.json")
        let m = await scanned(f, folder)
        await m.restore()
        #expect(m.restoreReport?.nothingToRestore == true)
        #expect(m.route == .restoreReport)
    }

    @Test func refused_routes_to_status() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore-refused.json")
        let m = await scanned(f, folder)
        await m.restore()
        #expect(m.route == .status)
        #expect(m.restoreReport == nil)
        #expect(m.actionMessage == Copy.text(.restoreRefused))
        #expect(m.saved != nil)
        #expect(ScanStore(folder: folder).load() != nil)
    }

    @Test func success_deletes_saved_scan_and_state_but_keeps_pending_lead() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        m.notNow()
        let lead = folder.url.appendingPathComponent("pending-lead.json")
        try Data("{}".utf8).write(to: lead)
        let fm = FileManager.default
        #expect(fm.fileExists(atPath: folder.url.appendingPathComponent("last-inventory.json").path))
        #expect(fm.fileExists(atPath: folder.url.appendingPathComponent("app-state.json").path))

        await m.restore()
        #expect(m.route == .restoreReport)
        #expect(m.restoreReport?.lines.count == 3)
        #expect(m.saved == nil)
        #expect(!fm.fileExists(atPath: folder.url.appendingPathComponent("last-inventory.json").path))
        #expect(!fm.fileExists(atPath: folder.url.appendingPathComponent("app-state.json").path))
        #expect(fm.fileExists(atPath: lead.path))
        #expect(f.calls.last == .restore)

        m.finishRestore()
        #expect(m.route == .welcome)
        #expect(m.restoreReport == nil)
        #expect(!m.questionAnswered)
        // A fresh launch starts at Welcome.
        let (s, a) = parts(folder)
        let again = AppModel(runner: f, scans: s, appState: a)
        again.start()
        #expect(again.route == .welcome)
    }

    @Test func failure_keeps_everything() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        m.notNow()
        f.localResult = .success(try failedResult())
        await m.restore()
        #expect(m.route == .restoreReport)
        #expect(m.restoreReport?.failures.map(\.id) == ["skill:shared:broken"])
        #expect(m.restoreReport?.failures.first?.text == "Could not copy it back.")
        #expect(m.saved != nil)
        let fm = FileManager.default
        #expect(fm.fileExists(atPath: folder.url.appendingPathComponent("last-inventory.json").path))
        #expect(fm.fileExists(atPath: folder.url.appendingPathComponent("app-state.json").path))

        // Trying again after the problem is fixed finishes and clears.
        f.localResult = .success(LocalCommandResult(report: try Fixtures.report("local-restore.json"), exitCode: 0))
        await m.restore()
        #expect(m.restoreReport?.failures.isEmpty == true)
        #expect(m.saved == nil)
    }

    @Test func thrown_error_keeps_everything() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        f.localResult = .failure(.timedOut(command: "restore"))
        await m.restore()
        #expect(m.error == .timedOut(command: "restore"))
        #expect(m.restoreReport == nil)
        #expect(m.saved != nil)
        #expect(ScanStore(folder: folder).load() != nil)
    }

    @Test func exit_1_without_a_failed_item_is_still_a_failure() throws {
        let r = try Fixtures.report("local-restore.json")
        let model = RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 1))
        #expect(model.failures.count == 1)
        #expect(model.failures[0].text == Copy.text(.restoreExit1))
    }

    @Test func restore_available_rules() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let unmanaged = try FakeRunnerClient(inventory: "inventory-unmanaged.json")
        let m1 = await scanned(unmanaged, folder)
        #expect(!m1.restoreAvailable)

        let folder2 = tempFolder()
        defer { cleanUp(folder2) }
        let managed = try FakeRunnerClient(inventory: "inventory-managed.json")
        #expect(await scanned(managed, folder2).restoreAvailable)

        // A plugin turned off in the client counts, even with nothing else managed.
        let folder3 = tempFolder()
        defer { cleanUp(folder3) }
        let base = try Fixtures.inventory("inventory-unmanaged.json")
        let inv = Inventory(schema: 1, runnerVersion: base.runnerVersion, scannedAt: base.scannedAt,
                            items: [makeItem(kind: .plugin, name: "p@m", state: .unmanaged, enabled: false)])
        let f3 = try FakeRunnerClient(inventory: "inventory-unmanaged.json")
        f3.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try Fixtures.data("inventory-unmanaged.json")))
        #expect(await scanned(f3, folder3).restoreAvailable)

        // Free-mode presence from the last report counts too.
        let folder4 = tempFolder()
        defer { cleanUp(folder4) }
        let f4 = try FakeRunnerClient(inventory: "inventory-unmanaged.json", local: "local-manage-keep.json")
        let m4 = await scanned(f4, folder4)
        #expect(!m4.restoreAvailable)
        await m4.manage(ids: ["skill:shared:notes"])
        #expect(m4.restoreAvailable)
    }

    @Test func confirm_flow_asks_first() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        m.requestRestore()
        #expect(m.pendingRestore)
        #expect(!f.calls.contains(.restore))
        m.cancelRestore()
        #expect(!m.pendingRestore)
        m.requestRestore()
        await m.confirmPendingRestore()
        #expect(!m.pendingRestore)
        #expect(f.calls.contains(.restore))
    }

    @Test func second_restore_while_busy_is_ignored() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        async let a: Void = m.restore()
        async let b: Void = m.restore()
        _ = await (a, b)
        #expect(f.calls.filter { $0 == .restore }.count == 1)
    }

    @Test func confirm_and_report_strings() {
        #expect(Copy.text(.restoreButton) == "Restore original setup")
        #expect(Copy.text(.restoreConfirmTitle) == "Restore original setup?")
        #expect(Copy.text(.restoreConfirmBody)
            == "Every skill and plugin Scenery manages goes back to where it was, with your latest edits. Scenery's own files on this Mac are removed.")
        #expect(Copy.text(.restoreConfirmButton) == "Restore")
        #expect(Copy.text(.restoreRefused)
            == "Scenery is managing this Mac through sync. Use Restore on the Status screen.")
        #expect(Copy.text(.restoreNothing) == "There was nothing to restore.")
        #expect(Copy.text(.restoreSetAsideIntro)
            == "Some original locations now hold something else, so Scenery's copy was put in ~/Scenery-restored instead:")
    }

    @Test func expands_tilde_against_home() {
        let home = URL(fileURLWithPath: "/Users/someone")
        #expect(RestoreReportBuilder.expand("~/Scenery-restored/pdf-tools", home: home).path
            == "/Users/someone/Scenery-restored/pdf-tools")
        #expect(RestoreReportBuilder.expand("/abs/path", home: home).path == "/abs/path")
    }
}
