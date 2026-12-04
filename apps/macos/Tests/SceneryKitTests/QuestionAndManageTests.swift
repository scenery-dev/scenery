import Foundation
import Testing
@testable import SceneryKit

/// Answers `manage` only after the test says so.
final class SuspendingRunner: RunnerClient, @unchecked Sendable {
    private let inner: FakeRunnerClient
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Void, Never>?
    private var started = false

    init(_ inner: FakeRunnerClient) { self.inner = inner }

    var manageStarted: Bool { lock.lock(); defer { lock.unlock() }; return started }

    func resume() {
        lock.lock()
        let c = continuation
        continuation = nil
        lock.unlock()
        c?.resume()
    }

    func inventory() async throws -> InventorySnapshot { try await inner.inventory() }
    func manage(from f: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
            lock.lock()
            continuation = c
            started = true
            lock.unlock()
        }
        return try await inner.manage(from: f, selection: selection, keep: keep)
    }
    func disable(_ ids: [String]) async throws -> LocalCommandResult { try await inner.disable(ids) }
    func enable(_ ids: [String]) async throws -> LocalCommandResult { try await inner.enable(ids) }
    func remove(_ ids: [String]) async throws -> LocalCommandResult { try await inner.remove(ids) }
    func restore() async throws -> LocalCommandResult { try await inner.restore() }
}

@MainActor
struct QuestionAndManageTests {
    private func model(_ runner: RunnerClient, _ folder: AppFolder) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 presentations: steadyCoordinator())
    }

    private func files(_ folder: AppFolder) -> [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: folder.url.path)) ?? []).sorted()
    }

    /// A fresh model that has scanned once.
    private func scanned(_ fake: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        return m
    }

    @Test func can_scan_again_only_on_idle_results_with_no_sheet() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = model(try FakeRunnerClient(), folder)
        await m.start()
        #expect(!m.canScanAgain)  // welcome
        await m.scan()
        #expect(m.canScanAgain)  // idle results
        m.presentations.present(.restoreConfirm)
        #expect(!m.canScanAgain)  // a sheet is showing
    }

    @Test func can_scan_again_is_off_while_busy() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let suspending = SuspendingRunner(fake)
        let m = model(suspending, folder)
        await m.start()
        await m.scan()
        #expect(m.canScanAgain)
        let task = Task { await m.manageAll() }
        try await waitUntil { suspending.manageStarted }
        #expect(m.isBusy)
        #expect(!m.canScanAgain)
        suspending.resume()
        await task.value
    }

    @Test func question_shows_after_first_scan() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = model(try FakeRunnerClient(), folder)
        await m.start()
        #expect(m.question == .collapsed)  // nothing saved yet
        await m.scan()
        #expect(m.question == .asking)
    }

    @Test func question_hidden_when_nothing_is_manageable() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = await scanned(try FakeRunnerClient(inventory: "inventory-managed.json"), folder)
        let hasRows = m.hasManageableRows
        #expect((m.question == .asking) == hasRows)
    }

    @Test func not_now_changes_nothing() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        m.notNow()
        #expect(fake.calls == [.inventory])
        #expect(m.questionAnswered)
        #expect(m.question == .collapsed)
        #expect(files(folder) == ["app-state.json", "last-inventory.json"])
        #expect(AppStateStore(folder: folder).load().questionAnswered)
    }

    @Test func question_not_asked_after_relaunch_or_rescan() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        m.notNow()
        await m.scan()
        #expect(m.question == .collapsed)
        let relaunched = model(try FakeRunnerClient(), folder)
        await relaunched.start()
        #expect(relaunched.saved != nil)
        #expect(relaunched.question == .collapsed)
    }

    @Test func manage_all_passes_saved_file_and_the_shown_ids() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        let file = ScanStore(folder: folder).fileURL
        let shown = PickerModel.make(.manage, inventory: try #require(m.saved?.snapshot.inventory)).rows.map(\.id)
        await m.manageAll()
        #expect(fake.calls == [.inventory, .manage(file, .ids(shown), []), .inventory])
        #expect(m.questionAnswered)
        #expect(m.question == .collapsed)
    }

    @Test func manage_all_with_flagged_items_asks_first() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        await m.requestManageAll()
        let flagged = try #require(m.confirmFlagged)
        #expect(!flagged.isEmpty)
        #expect(flagged.allSatisfy { $0.actions.contains(.manage) && $0.checkText.hasPrefix("⚑") })
        #expect(fake.calls == [.inventory])  // nothing ran yet
        #expect(!m.questionAnswered)
        await m.manageAll()  // the sheet's "Manage all"
        #expect(m.confirmFlagged == nil)
        #expect(fake.calls.count == 3)
    }

    @Test func manage_all_without_flagged_items_runs_directly() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let clean = makeItem(name: "tidy")
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T10:00:00Z", items: [clean])
        let fake = try FakeRunnerClient()
        fake.inventoryResult = .success(InventorySnapshot(
            inventory: inv, raw: try JSONEncoder().encode(inv)))
        let m = await scanned(fake, folder)
        await m.requestManageAll()
        #expect(m.confirmFlagged == nil)
        #expect(fake.calls.contains { if case .manage = $0 { return true } else { return false } })
    }

    @Test func manage_rescans_after_success() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        fake.inventoryResult = .success(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-managed.json"),
            raw: try Fixtures.data("inventory-managed.json")))
        await m.manage(ids: ["skill:claude-code:notes", "skill:shared:notes"])
        #expect(m.saved?.snapshot.inventory == (try Fixtures.inventory("inventory-managed.json")))
        #expect(ScanStore(folder: folder).load()?.snapshot.inventory
            == (try Fixtures.inventory("inventory-managed.json")))
        #expect(m.lastSummary?.succeeded.count == 2)
        #expect(!m.isBusy)
    }

    @Test func manage_changed_rescans_and_explains() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient(local: "local-manage-changed.json")
        let m = await scanned(fake, folder)
        await m.manage(ids: ["skill:claude-code:drafts"])
        #expect(fake.calls.last == .inventory)
        #expect(m.lastSummary?.changed == ["skill:claude-code:drafts"])
        let lines = ActionSummarizer.lines(try #require(m.lastSummary))
        #expect(lines == ["Something changed since the scan, so it was left alone. The list is updated; check it and try again."])
    }

    @Test func full_runner_refusal_is_noted() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient(local: "local-manage-refused.json")
        let m = await scanned(fake, folder)
        await m.manageAll()
        #expect(m.lastSummary?.fullRunnerRefused == true)
        #expect(fake.calls.last == .inventory)
        #expect(ActionSummarizer.lines(try #require(m.lastSummary))
            == ["Scenery is already managing this Mac through sync. Manage it from Status."])
    }

    @Test func conflict_opens_sheet_and_keep_runs_with_all_candidates() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient(local: "local-manage-conflict.json")
        let m = await scanned(fake, folder)
        await m.manageAll()
        let group = try #require(m.pendingConflict)
        #expect(group.candidates == ["skill:claude-code:notes", "skill:shared:notes"])
        #expect(m.lastSummary?.succeeded.count == 2)
        fake.localResult = .success(LocalCommandResult(
            report: try Fixtures.report("local-manage-keep.json"), exitCode: 0))
        await m.resolveConflict(group, keep: "skill:shared:notes")
        let file = ScanStore(folder: folder).fileURL
        #expect(fake.calls.contains(
            .manage(file, .ids(["skill:claude-code:notes", "skill:shared:notes"]), ["skill:shared:notes"])))
        #expect(m.pendingConflict == nil)
        #expect(fake.calls.last == .inventory)
    }

    @Test func runner_error_shows_error_and_rescans() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        let before = m.saved
        fake.localResult = .failure(.timedOut(command: "manage"))
        await m.manageAll()
        #expect(m.error == .timedOut(command: "manage"))
        #expect(m.saved == before)  // the rescan returned the same scan
        #expect(fake.calls.filter { $0 == .inventory }.count == 2)  // rescans: the runner may have changed things
        #expect(!m.isBusy)
    }

    @Test func second_action_while_busy_is_ignored() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let runner = SuspendingRunner(fake)
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        let first = Task { @MainActor in await m.manageAll() }
        for _ in 0..<2000 where !runner.manageStarted { await Task.yield(); try await Task.sleep(nanoseconds: 1_000_000) }
        #expect(runner.manageStarted)
        #expect(m.isBusy)
        await m.manageAll()
        await m.manage(ids: ["skill:claude-code:notes"])
        await m.scan()
        #expect(fake.calls.filter { if case .manage = $0 { return true } else { return false } }.isEmpty)
        runner.resume()
        await first.value
        let manages = fake.calls.filter { if case .manage = $0 { return true } else { return false } }
        #expect(manages.count == 1)
        #expect(!m.isBusy)
    }

    @Test func picker_lists_only_manageable_rows() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        let p = PickerModel.make(.manage, inventory: inv)
        #expect(!p.rows.isEmpty)
        #expect(p.rows.allSatisfy { $0.actions.contains(.manage) })
        #expect(p.selected.isEmpty)
        let off = PickerModel.make(.turnOff, inventory: try Fixtures.inventory("inventory-managed.json"))
        #expect(off.rows.allSatisfy { $0.actions.contains(.turnOff) })
    }

    @Test func failed_save_rewrites_scan_before_manage() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        // Make the app folder's parent a file so the first save fails.
        let parent = folder.url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: folder.url, withIntermediateDirectories: false)
        try FileManager.default.setAttributes([.posixPermissions: 0o500], ofItemAtPath: folder.url.path)
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        #expect(m.saveFailed)
        // Still unwritable: nothing runs and the message says why.
        await m.manageAll()
        #expect(!fake.calls.contains { if case .manage = $0 { return true } else { return false } })
        #expect(m.actionMessage == Copy.text(.actionNoFileSave))
        // Writable again: the scan is written first, and manage gets that file.
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.url.path)
        await m.manageAll()
        let file = ScanStore(folder: folder).fileURL
        #expect(FileManager.default.fileExists(atPath: file.path))
        #expect(fake.calls.contains { if case .manage(let f, .ids, _) = $0 { return f == file } else { return false } })
        #expect(!m.saveFailed)
    }

    @Test func incomplete_with_findings_is_confirmed_before_manage_all() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let item = makeItem(name: "half", status: .incomplete, worst: .high, findings: [makeFinding("bad", severity: .high)])
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T10:00:00Z", items: [item])
        let fake = try FakeRunnerClient()
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        let m = await scanned(fake, folder)
        await m.requestManageAll()
        #expect(m.confirmFlagged?.map(\.id) == [item.id])
        #expect(RowPresenter.make(item, managementAllowed: true).flagged)
        #expect(!RowPresenter.make(makeItem(name: "ok"), managementAllowed: true).flagged)
    }

    private func twoGroups() -> LocalCommandResult {
        func r(_ id: String, _ c: [String]) -> LocalItemResult {
            LocalItemResult(id: id, result: .conflict, message: "differ", candidates: c)
        }
        let a = ["skill:claude-code:a", "skill:shared:a"], b = ["skill:claude-code:b", "skill:shared:b"]
        return LocalCommandResult(
            report: LocalReport(schema: 1, command: "manage", presence: .freeMode,
                                results: [r(a[0], a), r(a[1], a), r(b[0], b), r(b[1], b)], setAside: nil),
            exitCode: 3)
    }

    @Test func resolving_a_conflict_presents_the_next_group() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.localResult = .success(twoGroups())
        let m = await scanned(fake, folder)
        await m.manageAll()
        let first = try #require(m.pendingConflict)
        #expect(first.candidates.first == "skill:claude-code:a")
        fake.localResult = .success(LocalCommandResult(
            report: try Fixtures.report("local-manage-keep.json"), exitCode: 0))
        await m.resolveConflict(first, keep: "skill:shared:a")
        viewReportsDismissed(m.presentations)
        #expect(m.pendingConflict?.candidates.first == "skill:claude-code:b")
        await m.resolveConflict(ConflictGroup(candidates: ["skill:claude-code:b", "skill:shared:b"]), keep: "skill:shared:b")
        #expect(m.pendingConflict == nil)
    }

    @Test func cancelling_conflicts_clears_the_queue_and_sends_nothing() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.localResult = .success(twoGroups())
        let m = await scanned(fake, folder)
        await m.manageAll()
        let before = fake.calls.count
        m.cancelConflicts()
        #expect(m.pendingConflict == nil)
        #expect(fake.calls.count == before)
        #expect(m.pendingConflictCount == 0)
    }

    @Test func mixed_run_maps_and_opens_the_conflict() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        func r(_ id: String, _ o: LocalOutcome, _ c: [String] = []) -> LocalItemResult {
            LocalItemResult(id: id, result: o, message: "msg-\(id)", candidates: c)
        }
        let report = LocalReport(schema: 1, command: "manage", presence: .freeMode, results: [
            r("skill:claude-code:ok", .managed), r("skill:claude-code:moved", .changed),
            r("skill:claude-code:n", .conflict, ["skill:claude-code:n", "skill:shared:n"]),
            r("skill:claude-code:bad", .failed)], setAside: nil)
        let fake = try FakeRunnerClient()
        fake.localResult = .success(LocalCommandResult(report: report, exitCode: 1))
        let m = await scanned(fake, folder)
        await m.manageAll()
        let s = try #require(m.lastSummary)
        #expect(s.succeeded == ["skill:claude-code:ok"])
        #expect(s.changed == ["skill:claude-code:moved"])
        #expect(s.conflicts.count == 1)
        #expect(s.failures == [ItemNotice(id: "skill:claude-code:bad", text: "msg-skill:claude-code:bad")])
        #expect(m.pendingConflict == s.conflicts.first)
        #expect(fake.calls.last == .inventory)
    }

    @Test func cancelling_the_picker_leaves_the_question_unanswered() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = await scanned(fake, folder)
        m.openPicker(.manage)
        #expect(m.picker != nil)
        m.cancelPicker()
        #expect(m.picker == nil)
        #expect(!m.questionAnswered)
        #expect(m.question == .asking)
        #expect(fake.calls == [.inventory])
    }
}
