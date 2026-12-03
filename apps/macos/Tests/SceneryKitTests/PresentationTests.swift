import Foundation
import Testing
@testable import SceneryKit

/// Long timeouts and no settle delay: nothing happens on a timer unless a test asks for it.
@MainActor
func steadyCoordinator() -> PresentationCoordinator {
    PresentationCoordinator(showTimeout: 600, dismissTimeout: 600, settle: 0)
}

/// What the view does when a sheet or alert has fully gone: reports it.
@MainActor
func viewReportsDismissed(_ c: PresentationCoordinator) {
    if let id = c.closingID { c.didDismiss(id) }
}

/// Waits (bounded) for a condition the coordinator's timers make true.
@MainActor
func waitUntil(_ condition: () -> Bool) async throws {
    for _ in 0..<300 where !condition() { try await Task.sleep(nanoseconds: 10_000_000) }
}

@MainActor
struct PresentationCoordinatorTests {
    @Test func present_when_idle_shows_at_once() {
        let c = steadyCoordinator()
        c.present(.restoreConfirm)
        #expect(c.current?.presentation == .restoreConfirm)
        #expect(c.queue.isEmpty)
    }

    @Test func second_waits_until_the_first_is_reported_gone() {
        let c = steadyCoordinator()
        c.present(.upgrade(.mcp(name: "x")))
        c.present(.restoreConfirm)
        #expect(c.current?.presentation == .upgrade(.mcp(name: "x")))
        #expect(c.queue == [.restoreConfirm])
        c.dismiss(.upgrade)
        // Closed by the model but not yet gone on screen: nothing new shows.
        #expect(c.current == nil)
        #expect(c.closingID != nil)
        #expect(!c.isIdle)
        viewReportsDismissed(c)
        #expect(c.current?.presentation == .restoreConfirm)
        #expect(c.queue.isEmpty)
    }

    @Test func request_while_closing_is_queued() {
        let c = steadyCoordinator()
        c.present(.restoreConfirm)
        c.dismiss(.restoreConfirm)
        c.present(.statusRestoreConfirm)
        #expect(c.current == nil)
        viewReportsDismissed(c)
        #expect(c.current?.presentation == .statusRestoreConfirm)
    }

    @Test func lost_dismissal_callback_does_not_strand_the_queue() async throws {
        let c = PresentationCoordinator(showTimeout: 600, dismissTimeout: 0.05, settle: 0)
        c.present(.restoreConfirm)
        c.present(.statusRestoreConfirm)
        c.dismiss(.restoreConfirm)
        try await waitUntil { c.current != nil }
        #expect(c.current?.presentation == .statusRestoreConfirm)
        #expect(c.closingID == nil)
    }

    @Test func dropped_presentation_times_out_and_clears() async throws {
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        c.present(.restoreConfirm)
        // Never reported shown (SwiftUI dropped it).
        try await waitUntil { c.current == nil }
        #expect(c.current == nil)
        #expect(c.isIdle)
        c.present(.restoreConfirm)
        #expect(c.current?.presentation == .restoreConfirm)
    }

    @Test func dropped_presentation_lets_the_queue_move_on() async throws {
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        c.present(.restoreConfirm)
        c.present(.statusRestoreConfirm)
        try await waitUntil { c.current?.presentation == .statusRestoreConfirm }
        #expect(c.current?.presentation == .statusRestoreConfirm)
    }

    @Test func shown_presentation_does_not_time_out() async throws {
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        c.present(.restoreConfirm)
        c.didShow(try #require(c.current?.id))
        try await Task.sleep(nanoseconds: 200_000_000)
        #expect(c.current?.presentation == .restoreConfirm)
    }

    @Test func stale_dismissal_report_does_not_close_the_current_one() {
        let c = steadyCoordinator()
        c.present(.restoreConfirm)
        let old = c.current!.id
        c.dismiss(.restoreConfirm)
        viewReportsDismissed(c)
        c.present(.statusRestoreConfirm)
        c.didDismiss(old)  // a late report for the first one
        #expect(c.current?.presentation == .statusRestoreConfirm)
    }

    @Test func system_dismissal_clears_and_moves_on() {
        let c = steadyCoordinator()
        c.present(.upgrade(.mcp(name: "x")))
        c.present(.restoreConfirm)
        // The binding went false without a button in the model running.
        c.didDismiss(c.current!.id)
        #expect(c.current?.presentation == .restoreConfirm)
    }

    @Test func dismissing_another_kind_does_nothing() {
        let c = steadyCoordinator()
        c.present(.restoreConfirm)
        c.dismiss(.picker)
        #expect(c.current?.presentation == .restoreConfirm)
        #expect(c.closingID == nil)
    }

    @Test func cancel_clears_only_what_was_cancelled() {
        let c = steadyCoordinator()
        c.present(.conflict(ConflictGroup(candidates: ["a", "b"])))
        c.present(.leadOutcome(LeadOutcome(reportURL: nil, reportFailed: false)))
        c.present(.conflict(ConflictGroup(candidates: ["c", "d"])))
        c.dismiss(.conflict)
        c.removeQueued(.conflict)
        viewReportsDismissed(c)
        #expect(c.current?.presentation == .leadOutcome(LeadOutcome(reportURL: nil, reportFailed: false)))
        #expect(c.queue.isEmpty)
    }

    @Test func the_same_request_twice_is_shown_once() {
        let c = steadyCoordinator()
        c.present(.restoreConfirm)
        c.present(.restoreConfirm)
        c.present(.statusRestoreConfirm)
        c.present(.statusRestoreConfirm)
        #expect(c.queue == [.statusRestoreConfirm])
    }

    @Test func when_idle_runs_after_the_dismissal() {
        let c = steadyCoordinator()
        var ran = 0
        c.whenIdle { ran += 1 }
        #expect(ran == 1)
        c.present(.restoreConfirm)
        c.dismiss(.restoreConfirm)
        c.whenIdle { ran += 1 }
        #expect(ran == 1)
        viewReportsDismissed(c)
        #expect(ran == 2)
    }

    @Test func settle_delay_holds_the_next_one_briefly() async throws {
        let c = PresentationCoordinator(showTimeout: 600, dismissTimeout: 600, settle: 0.05)
        c.present(.restoreConfirm)
        c.present(.statusRestoreConfirm)
        c.dismiss(.restoreConfirm)
        viewReportsDismissed(c)
        #expect(c.current == nil)
        try await waitUntil { c.current != nil }
        #expect(c.current?.presentation == .statusRestoreConfirm)
    }

    @Test func nothing_is_discarded_while_the_window_cannot_show_it() async throws {
        var visible = false
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0,
                                        isWindowVisible: { visible })
        c.present(.restoreConfirm)
        let id = try #require(c.current?.id)
        try await Task.sleep(nanoseconds: 300_000_000)
        // Minimized, hidden or occluded the whole time: kept.
        #expect(c.current?.id == id)
        visible = true
        try await waitUntil { c.current == nil }
        #expect(c.current == nil)
    }

    @Test func a_cleared_conflict_is_presented_again_before_what_was_queued() async throws {
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        let group = ConflictGroup(candidates: ["a", "b"])
        let thanks = Presentation.leadOutcome(LeadOutcome(reportURL: nil, reportFailed: false))
        c.present(.conflict(group))
        c.present(thanks)
        let first = try #require(c.current?.id)
        try await waitUntil { (c.current?.id ?? first) != first }
        #expect(c.current?.presentation == .conflict(group))
        #expect(c.queue == [thanks])
        // Shown this time: it stays until the user answers.
        c.didShow(try #require(c.current?.id))
        try await Task.sleep(nanoseconds: 200_000_000)
        #expect(c.current?.presentation == .conflict(group))
    }

    @Test func a_cleared_confirmation_is_cancelled_not_requeued() async throws {
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        c.present(.removeConfirm(["x"]))
        try await waitUntil { c.current == nil }
        try await Task.sleep(nanoseconds: 100_000_000)
        #expect(c.current == nil && c.queue.isEmpty)
    }
}

/// Each chain in the app where one presentation leads to another.
@MainActor
struct PresentationChainTests {
    private func model(_ runner: RunnerClient, _ folder: AppFolder,
                       _ c: PresentationCoordinator? = nil,
                       leads: LeadSending? = nil, handover: HandoverClient? = nil) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 leads: leads, handover: handover, presentations: c ?? steadyCoordinator())
    }

    private func flaggedFake() throws -> FakeRunnerClient {
        let item = makeItem(name: "half", status: .incomplete, worst: .high, findings: [makeFinding("bad", severity: .high)])
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T10:00:00Z", items: [item])
        let fake = try FakeRunnerClient()
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        return fake
    }

    @Test func flagged_confirm_choose_opens_the_picker_after_it_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = model(try flaggedFake(), folder)
        await m.start(); await m.scan()
        await m.requestManageAll()
        #expect(m.confirmFlagged != nil)
        m.chooseFromFlagged()
        #expect(m.confirmFlagged == nil)
        #expect(m.picker == nil)  // not while the confirm sheet is still closing
        viewReportsDismissed(m.presentations)
        #expect(m.picker?.mode == .manage)
        // Cancel, and Choose... opens it again.
        m.cancelPicker()
        viewReportsDismissed(m.presentations)
        #expect(m.picker == nil)
        m.openPicker(.manage)
        #expect(m.picker?.mode == .manage)
    }

    @Test func picker_remove_asks_after_the_picker_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = model(f, folder)
        await m.start(); await m.scan()
        m.openPicker(.remove)
        #expect(m.picker != nil)
        m.requestRemove(["skill:shared:fetcher"])
        #expect(m.picker == nil)
        #expect(m.pendingRemove == nil)
        viewReportsDismissed(m.presentations)
        #expect(m.pendingRemove == ["skill:shared:fetcher"])
        // Cancel, then a row's Remove still asks.
        m.cancelRemove()
        viewReportsDismissed(m.presentations)
        #expect(m.pendingRemove == nil)
        m.requestRemove(["skill:shared:fetcher"])
        #expect(m.pendingRemove == ["skill:shared:fetcher"])
        await m.confirmPendingRemove(["skill:shared:fetcher"])
        #expect(f.calls.contains(.remove(["skill:shared:fetcher"])))
    }

    @Test func thanks_sheet_follows_the_form_once_it_is_gone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = model(try FakeRunnerClient(), folder, leads: FakeLeads([.sent]))
        await m.start(); await m.scan()
        m.openLeadForm(demo: true)
        m.leadFlow?.form = validForm(demo: true)
        await m.submitLeadFlow()
        #expect(m.leadFlow == nil)
        #expect(m.leadOutcome == nil)
        viewReportsDismissed(m.presentations)
        #expect(m.leadOutcome != nil)
        m.closeLeadOutcome()
        viewReportsDismissed(m.presentations)
        m.openLeadForm(demo: true)
        #expect(m.leadFlow != nil)
    }

    @Test func upgrade_request_demo_opens_the_form_after_it_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-disable.json")
        let m = model(f, folder)
        await m.start(); await m.scan()
        await m.perform(.teamsFeature, on: ["mcp:claude-code:github"])
        #expect(m.upgradePrompt == .mcp(name: "github"))
        m.requestDemoFromUpgrade()
        #expect(m.upgradePrompt == nil && m.leadFlow == nil)
        viewReportsDismissed(m.presentations)
        #expect(m.leadFlow?.form.demoRequested == true)
    }

    @Test func upgrade_enable_changes_screen_after_it_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-disable.json")
        let m = model(f, folder, handover: FakeHandoverClient(status: .success(makeStatus())))
        await m.start(); await m.scan()
        await m.perform(.teamsFeature, on: ["mcp:claude-code:github"])
        m.enableFromUpgrade()
        #expect(m.upgradePrompt == nil)
        #expect(m.route == .results)
        viewReportsDismissed(m.presentations)
        #expect(m.route == .enableSync)
    }

    @Test func enable_request_demo_opens_the_form() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-disable.json")
        let m = model(f, folder, handover: FakeHandoverClient(status: .success(makeStatus())))
        await m.start(); await m.scan()
        m.openEnable()
        #expect(m.route == .enableSync)
        m.requestDemoFromEnable()
        #expect(m.route == .results)
        #expect(m.leadFlow?.form.demoRequested == true)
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

    @Test func next_conflict_group_shows_after_the_first_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.localResult = .success(twoGroups())
        let m = model(fake, folder)
        await m.start(); await m.scan()
        await m.manageAll()
        let first = try #require(m.pendingConflict)
        fake.localResult = .success(LocalCommandResult(report: try Fixtures.report("local-manage-keep.json"), exitCode: 0))
        await m.resolveConflict(first, keep: "skill:shared:a")
        #expect(m.pendingConflict == nil)
        viewReportsDismissed(m.presentations)
        #expect(m.pendingConflict?.candidates.first == "skill:claude-code:b")
    }

    @Test func manage_from_the_picker_shows_its_conflict_after_the_picker_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.localResult = .success(twoGroups())
        let m = model(fake, folder)
        await m.start(); await m.scan()
        m.openPicker(.manage)
        let ids = try #require(m.picker).rows.map(\.id)
        await m.manage(ids: ids)
        #expect(m.picker == nil && m.pendingConflict == nil)
        viewReportsDismissed(m.presentations)
        #expect(m.pendingConflict?.candidates.first == "skill:claude-code:a")
    }

    @Test func conflict_during_an_open_form_waits_for_the_form() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let inner = try FakeRunnerClient()
        inner.localResult = .success(twoGroups())
        let runner = SuspendingRunner(inner)
        let m = model(runner, folder)
        await m.start(); await m.scan()
        let run = Task { await m.manageAll() }
        try await waitUntil { runner.manageStarted }
        // The form opened just before the run started is still up when it ends.
        m.presentations.present(.leadForm(LeadFlow(form: LeadForm(demoRequested: true), savesReport: false)))
        runner.resume()
        await run.value
        #expect(m.leadFlow != nil)
        #expect(m.pendingConflict == nil)
        m.closeLeadForm()
        viewReportsDismissed(m.presentations)
        #expect(m.pendingConflict?.candidates.first == "skill:claude-code:a")
    }

    @Test func cancelling_conflicts_keeps_a_queued_thanks_sheet() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.localResult = .success(twoGroups())
        let m = model(fake, folder)
        await m.start(); await m.scan()
        await m.manageAll()
        m.presentations.present(.leadOutcome(LeadOutcome(reportURL: nil, reportFailed: false)))
        m.cancelConflicts()
        viewReportsDismissed(m.presentations)
        #expect(m.pendingConflict == nil)
        #expect(m.leadOutcome != nil)
        #expect(m.pendingConflictCount == 0)
    }

    @Test func restore_confirm_cancel_leaves_nothing_behind() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = model(f, folder)
        await m.start(); await m.scan()
        m.requestRestore()
        #expect(m.pendingRestore)
        m.cancelRestore()
        viewReportsDismissed(m.presentations)
        #expect(!m.pendingRestore)
        #expect(m.presentations.isIdle)
        m.requestRestore()
        #expect(m.pendingRestore)
        await m.confirmPendingRestore()
        #expect(!m.pendingRestore)
        #expect(f.calls.contains(.restore))
    }

    @Test func a_dropped_picker_times_out_and_manage_opens_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        let m = model(try FakeRunnerClient(), folder, c)
        await m.start(); await m.scan()
        m.openPicker(.manage)
        #expect(m.picker != nil)
        try await waitUntil { m.picker == nil }
        #expect(m.picker == nil)
        m.openPicker(.manage)
        #expect(m.picker != nil)
    }

    /// The host reports "shown" only from the confirmation sheet's
    /// onAppear, which never runs for a dropped sheet: so no didShow here.
    @Test func a_dropped_remove_confirmation_times_out_cancels_and_remove_asks_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = model(f, folder, c)
        await m.start(); await m.scan()
        m.requestRemove(["skill:shared:fetcher"])
        try await waitUntil { m.pendingRemove == nil }
        #expect(m.pendingRemove == nil)
        #expect(!f.calls.contains(.remove(["skill:shared:fetcher"])))
        m.requestRemove(["skill:shared:fetcher"])
        #expect(m.pendingRemove == ["skill:shared:fetcher"])
        // Shown the way the host reports it (onAppear): it waits for the user.
        c.didShow(try #require(c.current?.id))
        try await Task.sleep(nanoseconds: 200_000_000)
        #expect(m.pendingRemove == ["skill:shared:fetcher"])
    }

    @Test func a_dropped_restore_confirmation_never_restores() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let c = PresentationCoordinator(showTimeout: 0.05, dismissTimeout: 600, settle: 0)
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = model(f, folder, c)
        await m.start(); await m.scan()
        m.requestRestore()
        try await waitUntil { !m.pendingRestore }
        #expect(!m.pendingRestore)
        #expect(!f.calls.contains(.restore))
        m.requestRestore()
        #expect(m.pendingRestore)
    }

    @Test func cancel_picker_leaves_no_stale_state() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = model(try FakeRunnerClient(), folder)
        await m.start(); await m.scan()
        m.openPicker(.manage)
        m.cancelPicker()
        viewReportsDismissed(m.presentations)
        #expect(m.presentations.isIdle)
        #expect(m.presentations.queue.isEmpty)
        #expect(m.picker == nil && m.pendingRemove == nil && m.confirmFlagged == nil)
    }
}

/// I2: the form and teams buttons do nothing while a runner command runs.
@MainActor
struct BusyPresentationTests {
    @Test func form_and_teams_prompts_are_ignored_while_busy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = SuspendingRunner(try FakeRunnerClient())
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start(); await m.scan()
        let run = Task { await m.manageAll() }
        try await waitUntil { runner.manageStarted }
        #expect(m.isBusy)
        m.openLeadForm(demo: false)
        m.openLeadForm(demo: true)
        await m.perform(.shareWithTeam, on: ["skill:shared:notes"])
        await m.perform(.teamsFeature, on: ["mcp:claude-code:github"])
        #expect(m.presentations.current == nil && m.presentations.queue.isEmpty)
        runner.resume()
        await run.value
        #expect(!m.isBusy)
        await m.perform(.teamsFeature, on: ["mcp:claude-code:github"])
        #expect(m.upgradePrompt == .mcp(name: "github"))
        m.dismissUpgrade()
        viewReportsDismissed(m.presentations)
        m.openLeadForm(demo: true)
        #expect(m.leadFlow != nil)
    }

    @Test func quit_waits_for_a_running_command() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let inner = try FakeRunnerClient()
        let runner = SuspendingRunner(inner)
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder))
        await m.start(); await m.scan()
        let run = Task { await m.manageAll() }
        try await waitUntil { runner.manageStarted }
        // Bounded: gives up while the command still runs.
        #expect(await m.prepareToQuit(enableTimeout: 0.05, commandTimeout: 0.05) == false)
        let quit = Task { await m.prepareToQuit(enableTimeout: 0.05, commandTimeout: 5) }
        try await Task.sleep(nanoseconds: 50_000_000)
        runner.resume()
        #expect(await quit.value == true)
        await run.value
        // The rescan after the command ran before quit went ahead.
        #expect(inner.calls.last == .inventory)
    }

    @Test func quit_with_nothing_running_does_not_wait() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder))
        #expect(await m.prepareToQuit(enableTimeout: 5, commandTimeout: 30) == true)
    }
}

/// The three confirmations are sheets whose default (Return) and Escape both cancel.
@MainActor
struct ConfirmationTests {
    private func scanned(_ f: FakeRunnerClient, _ folder: AppFolder,
                         handover: HandoverClient? = nil) async -> AppModel {
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: handover, presentations: steadyCoordinator())
        await m.start(); await m.scan()
        return m
    }

    @Test func texts_come_from_copy_and_return_and_escape_cancel() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = await scanned(try FakeRunnerClient(inventory: "inventory-managed.json"), folder)
        let remove = try #require(m.confirmation(for: .removeConfirm(["skill:shared:fetcher"])))
        #expect(remove.title == Copy.text(.remove))
        #expect(remove.message == m.confirmRemove(["skill:shared:fetcher"]))
        #expect(remove.confirmLabel == Copy.text(.removeConfirmButton))
        #expect(remove.cancelLabel == Copy.text(.cancel))
        let restore = try #require(m.confirmation(for: .restoreConfirm))
        #expect(restore.title == Copy.text(.restoreConfirmTitle))
        #expect(restore.message == Copy.text(.restoreConfirmBody))
        #expect(restore.confirmLabel == Copy.text(.restoreConfirmButton))
        let status = try #require(m.confirmation(for: .statusRestoreConfirm))
        #expect(status.message == Copy.text(.statusRestoreConfirmBody))
        for c in [remove, restore, status] {
            #expect(c.defaultChoice == .cancel)
            #expect(c.choice(for: .returnKey) == .cancel)
            #expect(c.choice(for: .escape) == .cancel)
        }
        #expect(m.confirmation(for: .picker(PickerModel(mode: .manage, rows: []))) == nil)
    }

    @Test func return_on_remove_does_not_remove() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = await scanned(f, folder)
        m.requestRemove(["skill:shared:fetcher"])
        let shown = try #require(m.presentations.current?.presentation)
        let confirmation = try #require(m.confirmation(for: shown))
        await m.answer(confirmation.choice(for: .returnKey), to: shown)
        #expect(m.pendingRemove == nil)
        #expect(f.calls == [.inventory])
        viewReportsDismissed(m.presentations)
        m.requestRemove(["skill:shared:fetcher"])
        await m.answer(.confirm, to: try #require(m.presentations.current?.presentation))
        #expect(f.calls.contains(.remove(["skill:shared:fetcher"])))
    }

    @Test func return_on_restore_does_not_restore() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = await scanned(f, folder)
        m.requestRestore()
        let shown = try #require(m.presentations.current?.presentation)
        await m.answer(try #require(m.confirmation(for: shown)).choice(for: .returnKey), to: shown)
        #expect(!m.pendingRestore)
        #expect(!f.calls.contains(.restore))
    }

    @Test func confirmation_closed_by_the_system_does_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = await scanned(f, folder)
        m.requestRemove(["skill:shared:fetcher"])
        m.presentations.didDismiss(try #require(m.presentations.current?.id))
        #expect(m.pendingRemove == nil)
        #expect(f.calls == [.inventory])
    }
}
