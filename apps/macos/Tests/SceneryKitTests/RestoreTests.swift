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
        await m.start()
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

    @Test func nothing_to_restore_keeps_scan_and_state_and_stays_on_results() async throws {
        let r = try Fixtures.report("local-restore-nothing.json")
        let model = RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 0))
        #expect(model.nothingToRestore)
        #expect(model.lines.isEmpty && model.setAside.isEmpty)

        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore-nothing.json")
        let m = await scanned(f, folder)
        try AppStateStore(folder: folder).save(AppState(acceptedFailing: ["skill:shared:fetcher": "h"]))
        await m.restore()
        #expect(m.restoreReport == nil)
        #expect(m.route == .results)
        #expect(m.actionMessage == Copy.text(.restoreNothing))
        #expect(m.saved != nil)
        let fm = FileManager.default
        #expect(fm.fileExists(atPath: folder.url.appendingPathComponent("last-inventory.json").path))
        #expect(fm.fileExists(atPath: folder.url.appendingPathComponent("app-state.json").path))
    }

    @Test func empty_results_with_presence_free_mode_is_also_nothing() throws {
        let r = LocalReport(schema: 1, command: "restore", presence: .freeMode, results: [], setAside: nil)
        #expect(RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 0)).nothingToRestore)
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
        try AppStateStore(folder: folder).save(AppState(acceptedFailing: ["skill:shared:fetcher": "h"]))
        let lead = folder.url.appendingPathComponent("pending-leads.json")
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
        // A fresh launch starts at Welcome.
        let (s, a) = parts(folder)
        let again = AppModel(runner: f, scans: s, appState: a)
        await again.start()
        #expect(again.route == .welcome)
    }

    @Test func failure_keeps_everything() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        try AppStateStore(folder: folder).save(AppState(acceptedFailing: ["skill:shared:fetcher": "h"]))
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

    @Test func restore_available_unless_full_runner() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        // Shown with nothing known (e.g. right after a relaunch), even for an unmanaged scan.
        let f = try FakeRunnerClient(inventory: "inventory-unmanaged.json", local: "local-manage-keep.json")
        let m = await scanned(f, folder)
        #expect(m.restoreAvailable)
        await m.manage(ids: ["skill:shared:notes"])
        #expect(m.restoreAvailable)

        let folder2 = tempFolder()
        defer { cleanUp(folder2) }
        let f2 = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-manage-refused.json")
        let m2 = await scanned(f2, folder2)
        await m2.manage(ids: ["skill:shared:notes"])
        #expect(!m2.restoreAvailable)
    }

    @Test func thrown_error_rescans_and_names_the_restore() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        f.localResult = .failure(.timedOut(command: "restore"))
        await m.restore()
        #expect(f.calls.suffix(2) == [.restore, .inventory])
        #expect(m.route == .welcome)
        #expect(m.restoreInterrupted)
        #expect(m.error == .timedOut(command: "restore"))
        #expect(Copy.text(.restoreInterrupted).contains("Restore"))
        // A later scan clears it.
        await m.scan()
        #expect(!m.restoreInterrupted)
    }

    @Test func try_again_that_throws_leaves_no_old_report() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        f.localResult = .success(try failedResult())
        await m.restore()
        #expect(m.restoreReport != nil)
        f.localResult = .failure(.timedOut(command: "restore"))
        await m.restore()
        #expect(m.restoreReport == nil)
        // Even a thrown restore leaves nothing adopting until Get started is pressed again.
        #expect(m.route == .welcome)
    }

    @Test func back_to_results_rescans() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        f.localResult = .success(try failedResult())
        await m.restore()
        await m.backToResults()
        #expect(f.calls.last == .inventory)
        #expect(m.route == .welcome)
        #expect(m.restoreReport == nil)
    }

    @Test func aggregate_ids_become_general_messages() throws {
        let r = LocalReport(schema: 1, command: "restore", presence: .freeMode, results: [
            LocalItemResult(id: "*", result: .failed, message: "Could not read the backups.", candidates: []),
            LocalItemResult(id: "skill:*", result: .failed, message: "x", candidates: []),
            LocalItemResult(id: "skill:shared:a", result: .failed, message: "y", candidates: []),
        ], setAside: nil)
        let model = RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 1))
        #expect(model.failures.map(\.id) == ["", "", "skill:shared:a"])
    }

    @Test func data_kept_absent_null_or_path() throws {
        func decode(_ extra: String) throws -> LocalReport {
            let json = """
            {"schema":1,"command":"restore","presence":"free_mode","results":[],"set_aside":[]\(extra)}
            """
            return try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8))
        }
        #expect(try decode("").dataKept == .absent)
        #expect(try decode(",\"data_kept\":null").dataKept == .removed)
        #expect(try decode(",\"data_kept\":\"~/Library/Application Support/Scenery\"").dataKept
            == .kept("~/Library/Application Support/Scenery"))
        // The runner always says it for restore: null when the data folder went.
        #expect(try Fixtures.report("local-restore.json").dataKept == .removed)
        #expect(try Fixtures.report("local-restore-nothing.json").dataKept == .removed)
        #expect(try Fixtures.report("local-restore-refused.json").dataKept == .removed)
        // Other commands do not carry it.
        #expect(try Fixtures.report("local-disable.json").dataKept == .absent)

        func body(_ kept: DataKept) throws -> String {
            let base = try Fixtures.report("local-restore.json")
            let r = LocalReport(schema: 1, command: "restore", presence: .freeMode, results: base.results,
                                setAside: nil, dataKept: kept)
            return RestoreReportBuilder.body(RestoreReportBuilder.make(LocalCommandResult(report: r, exitCode: 0)))
        }
        let absent = try body(.absent)
        #expect(!absent.contains("removed") && !absent.contains("kept"))
        #expect(try body(.removed).contains("removed"))
        let kept = try body(.kept("~/Library/Application Support/Scenery"))
        #expect(kept.contains("~/Library/Application Support/Scenery") && kept.contains("kept"))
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
        // The confirm does not promise the data folder goes: the report says what happened.
        #expect(Copy.text(.restoreConfirmBody)
            == "Every skill and plugin Scenery manages goes back to where it was, with your latest edits. Scenery removes its own data folder on this Mac when nothing in it needs keeping. The report says what happened.")
        #expect(!Copy.text(.restoreConfirmBody).contains("files on this Mac are removed"))
        #expect(Copy.text(.restoreConfirmButton) == "Restore")
        #expect(Copy.text(.restoreRefused)
            == "Scenery is managing this Mac through sync. Use Restore on the Status screen.")
        #expect(Copy.text(.restoreNothing) == "There was nothing to restore.")
        #expect(Copy.text(.restoreSetAsideIntro)
            == "Some original locations now hold something else, so Scenery's copy was put in ~/Scenery-restored instead:")
    }

    @Test func reveal_targets_stay_inside_home() throws {
        let home = FileManager.default.temporaryDirectory
            .appendingPathComponent("scenery-home-\(UUID().uuidString)")
        let existing = home.appendingPathComponent("Scenery-restored/x")
        try FileManager.default.createDirectory(at: existing, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: home) }

        #expect(RestoreReportBuilder.revealTarget("~/Scenery-restored/x", home: home) == .url(existing.standardizedFileURL))
        #expect(RestoreReportBuilder.revealTarget("~/../../etc", home: home) == .none)
        #expect(RestoreReportBuilder.revealTarget("~/Scenery-restored/../../etc", home: home) == .none)
        #expect(RestoreReportBuilder.revealTarget("/etc/passwd", home: home) == .none)
        #expect(RestoreReportBuilder.revealTarget("~", home: home) == .none)
        // Gone: its nearest existing parent inside home.
        #expect(RestoreReportBuilder.revealTarget("~/Scenery-restored/gone/deeper", home: home)
            == .nearestParent(home.appendingPathComponent("Scenery-restored").standardizedFileURL))
        // Gone with no parent but home itself: only a note.
        #expect(RestoreReportBuilder.revealTarget("~/nothing-here/y", home: home) == .missing)
    }
}
