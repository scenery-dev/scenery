import Foundation
import Testing
@testable import SceneryKit

private func inv(_ items: [InventoryItem]) -> Inventory {
    Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-04T10:00:00Z", items: items)
}

private let bad = [makeFinding("runs a dangerous command", severity: .critical)]

private func unsupported(_ id: String) -> LocalCommandResult {
    ScriptedRunner.report("manage", [ScriptedRunner.result(id, .unsupported, "Scenery does not manage that client's folder yet.")], exit: 3)
}

private func isManage(_ c: FakeRunnerClient.Call) -> Bool { if case .manage = c { return true } else { return false } }
private func isDisable(_ c: FakeRunnerClient.Call) -> Bool { if case .disable = c { return true } else { return false } }

@MainActor
struct ReviewFixTests {
    private func model(_ runner: RunnerClient, _ folder: AppFolder, handover: HandoverClient? = nil) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 handover: handover, home: folder.url, presentations: steadyCoordinator())
    }

    /// `a` is managed (shared) and failing, and a second copy sits in a client the runner does not manage.
    private func twoCopies(shared: ItemState = .managed, codexFails: Bool = true) -> Inventory {
        inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: shared,
                      status: .findings, worst: .critical, findings: bad, hash: "h1"),
             makeItem(id: "skill:codex:a", client: "codex", name: "a",
                      status: codexFails ? .findings : .noKnownIndicators, worst: codexFails ? .critical : nil,
                      findings: codexFails ? bad : [], hash: "h1")])
    }

    // 1
    @Test func a_failing_copy_the_runner_cannot_manage_does_not_re_disable_an_enabled_tool() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        try AppStateStore(folder: folder).save(AppState(acceptedFailing: ["skill:shared:a": "h1"]))
        let runner = ScriptedRunner([twoCopies()], manage: unsupported("skill:codex:a"))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(!runner.calls.contains(where: isDisable))
        await m.adoptAll()
        #expect(!runner.calls.contains(where: isDisable))
    }

    @Test func a_copy_that_does_not_fail_is_never_turned_off() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let both = inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed, hash: "h1"),
                        makeItem(id: "skill:claude-code:a", client: "claude-code", name: "a", state: .managed,
                                 status: .findings, worst: .critical, findings: bad, hash: "h2")])
        let runner = ScriptedRunner([both, both], disable: ScriptedRunner.report("disable", [
            ScriptedRunner.result("skill:claude-code:a", .disabled)]))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(runner.calls.contains(.disable(["skill:claude-code:a"])))
    }

    @Test func confirming_enable_remembers_every_copy_of_the_tool() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let off = twoCopies(shared: .disabled)
        let runner = ScriptedRunner([off, twoCopies(), twoCopies()], enable: ScriptedRunner.report("enable", [
            ScriptedRunner.result("skill:shared:a", .enabled)]))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        await m.perform(.turnOn, on: ["skill:codex:a", "skill:shared:a"])
        await m.confirmEnableFailing()
        #expect(AppStateStore(folder: folder).load().acceptedFailing
                == ["skill:shared:a": "h1", "skill:codex:a": "h1"])
    }

    // 2
    @Test func copies_the_runner_cannot_manage_are_sent_once_and_do_not_hide_disable() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let clean = twoCopies(codexFails: false)
        let cleanShared = inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed, hash: "h1"),
                               clean.items[1]])
        let runner = ScriptedRunner([cleanShared], manage: unsupported("skill:codex:a"))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        m.showDetail("skill:shared:a")
        #expect(m.detail?.stateControl == .manage)
        await m.adoptAll()
        #expect(runner.calls.filter(isManage).count == 1)
        await m.adoptAll()
        #expect(runner.calls.filter(isManage).count == 1)
        #expect(m.lastSummary == nil)  // no repeated "can't change this item" notice
        let detail = try #require(m.detail)
        #expect(detail.stateControl == .disable)
        #expect(detail.actions.contains(.turnOff) && !detail.actions.contains(.manage))
        let codex = try #require(detail.installedIn.first { $0.id == "skill:codex:a" })
        #expect(codex.note == Copy.text(.detailNotManagedClient))
        #expect(detail.installedIn.first { $0.id == "skill:shared:a" }?.note == nil)
    }

    @Test func enable_stays_reachable_when_another_copy_is_unmanaged() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // Off by Scenery, plus an unmanaged copy the runner can manage: both actions are offered.
        let mixed = inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .disabled, hash: "h1"),
                         makeItem(id: "skill:claude-code:a", name: "a", hash: "h1")])
        let runner = ScriptedRunner([mixed])
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        m.toggleSelection("skill:claude-code:a")
        #expect(m.bulkActions.map(\.kind).contains(.enable))
        #expect(m.bulkActions.map(\.kind).contains(.manage))
        // With only an unmanageable second copy the row reads Enable.
        let runner2 = ScriptedRunner([twoCopies(shared: .disabled, codexFails: false)], manage: unsupported("skill:codex:a"))
        let m2 = model(runner2, folder)
        await m2.start()
        await m2.adoptAll()
        m2.showDetail("skill:shared:a")
        #expect(m2.detail?.stateControl == .enable)
    }

    // 3
    @Test func a_runner_that_became_full_since_launch_means_scan_only() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .none)))
        let runner = ScriptedRunner([twoCopies()])
        let m = model(runner, folder, handover: h)
        await m.start()
        #expect(m.managementAllowed)
        h.statusResult = .success(makeStatus(presence: .fullRunner, installKind: .brew))
        await m.adoptAll()
        #expect(runner.calls == [.inventory])
    }

    @Test func a_full_runner_reported_by_manage_stops_before_turning_anything_off() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let full = LocalCommandResult(
            report: LocalReport(schema: 1, command: "manage", presence: .fullRunner, results: [], setAside: nil),
            exitCode: 2)
        let mixed = inv([makeItem(id: "skill:claude-code:b", name: "b", hash: "h2"),
                         makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed,
                                  status: .findings, worst: .critical, findings: bad, hash: "h1")])
        let runner = ScriptedRunner([mixed], manage: full)
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(runner.calls.contains(where: isManage))
        #expect(!runner.calls.contains(where: isDisable))
    }

    // 5
    @Test func retry_after_a_failed_action_is_only_a_scan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let off = inv([makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .disabled, hash: "h2"),
                       makeItem(id: "skill:claude-code:c", name: "c", hash: "h3")])
        let runner = ScriptedRunner([off])
        runner.enableResult = .failure(.timedOut(command: "enable"))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        await m.perform(.turnOn, on: ["skill:shared:b"])
        #expect(m.error != nil)
        let before = runner.calls.count
        await m.retry()
        #expect(Array(runner.calls.dropFirst(before)) == [.inventory])
    }

    @Test func retry_after_a_failed_pipeline_run_runs_the_pipeline_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fresh = inv([makeItem(id: "skill:claude-code:c", name: "c", hash: "h3")])
        let runner = ScriptedRunner([fresh])
        runner.manageResult = .failure(.timedOut(command: "manage"))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(m.error != nil)
        await m.retry()
        #expect(runner.calls.filter(isManage).count == 2)
    }

    // 6
    @Test func the_open_detail_page_follows_the_tool_when_adoption_changes_ids() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let before = inv([makeItem(id: "skill:claude-code:a", name: "a", hash: "h1")])
        let after = inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed, hash: "h1")])
        let runner = ScriptedRunner([before, after, after], manage: ScriptedRunner.report("manage", [
            ScriptedRunner.result("skill:claude-code:a", .managed, "Managed.")]))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        m.showDetail("skill:claude-code:a")
        m.toggleSelection("skill:claude-code:a")
        await m.adoptAll()
        #expect(m.detailItemID == "skill:shared:a")
        #expect(m.detail?.name == "a")
    }
}
