import Foundation
import Testing
@testable import SceneryKit

/// A runner that hands out the given scans in order (the last one repeats) and answers
/// manage and disable from fixed results, recording every call.
final class ScriptedRunner: RunnerClient, @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [FakeRunnerClient.Call] = []
    private var scans = 0
    var inventories: [Inventory]
    var manageResult: Result<LocalCommandResult, RunnerError>
    var disableResult: Result<LocalCommandResult, RunnerError>
    var enableResult: Result<LocalCommandResult, RunnerError>

    init(_ inventories: [Inventory], manage: LocalCommandResult? = nil, disable: LocalCommandResult? = nil,
         enable: LocalCommandResult? = nil) {
        self.inventories = inventories
        manageResult = .success(manage ?? ScriptedRunner.report("manage", []))
        disableResult = .success(disable ?? ScriptedRunner.report("disable", []))
        enableResult = .success(enable ?? ScriptedRunner.report("enable", []))
    }

    var calls: [FakeRunnerClient.Call] { lock.lock(); defer { lock.unlock() }; return recorded }
    private func record(_ c: FakeRunnerClient.Call) { lock.lock(); recorded.append(c); lock.unlock() }
    private func nextScan() -> Inventory {
        lock.lock()
        defer { lock.unlock() }
        scans += 1
        return inventories[min(scans - 1, inventories.count - 1)]
    }

    static func report(_ command: String, _ results: [LocalItemResult], exit: Int32 = 0) -> LocalCommandResult {
        LocalCommandResult(
            report: LocalReport(schema: 1, command: command, presence: .freeMode, results: results, setAside: nil),
            exitCode: exit)
    }

    static func result(_ id: String, _ outcome: LocalOutcome, _ message: String = "", _ candidates: [String] = [])
        -> LocalItemResult {
        LocalItemResult(id: id, result: outcome, message: message, candidates: candidates)
    }

    func inventory() async throws -> InventorySnapshot {
        record(.inventory)
        let inv = nextScan()
        return InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv))
    }
    func manage(from f: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        record(.manage(f, selection, keep))
        return try manageResult.get()
    }
    func disable(_ ids: [String]) async throws -> LocalCommandResult { record(.disable(ids)); return try disableResult.get() }
    func enable(_ ids: [String]) async throws -> LocalCommandResult { record(.enable(ids)); return try enableResult.get() }
    func remove(_ ids: [String]) async throws -> LocalCommandResult { record(.remove(ids)); return .init(report: Self.report("remove", []).report, exitCode: 0) }
    func restore() async throws -> LocalCommandResult { record(.restore); return Self.report("restore", [Self.result("skill:shared:a", .restored)]) }
}

private func inv(_ items: [InventoryItem]) -> Inventory {
    Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-04T10:00:00Z", items: items)
}

private let bad = [makeFinding("runs a dangerous command", severity: .critical)]
private let backup = "~/Library/Application Support/Scenery/restore-backups/20261204T100000Z/adopted"
private func managedMessage(_ name: String) -> String {
    "Managed. The shared copy is now ~/.agents/skills/\(name); Claude Code links to it. The original is backed up at \(backup)/\(name)."
}

@MainActor
struct AdoptionTests {
    private func model(_ runner: RunnerClient, _ folder: AppFolder, handover: HandoverClient? = nil,
                       home: URL? = nil) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 handover: handover, home: home ?? folder.url, presentations: steadyCoordinator())
    }

    private func files(_ folder: AppFolder) -> [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: folder.url.path)) ?? []).sorted()
    }

    /// Two unmanaged skills (`a` fails the check, `b` is clean) and one MCP server.
    private func fresh() -> Inventory {
        inv([makeItem(name: "a", status: .findings, worst: .critical, findings: bad, hash: "h1"),
             makeItem(name: "b", hash: "h2"),
             makeItem(id: "mcp:claude-code:gh", kind: .mcp, name: "gh")])
    }

    /// The same Mac after managing: ids are the shared copies.
    private func adopted(aState: ItemState = .managed) -> Inventory {
        inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: aState,
                      status: .findings, worst: .critical, findings: bad, hash: "h1"),
             makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .managed, hash: "h2"),
             makeItem(id: "mcp:claude-code:gh", kind: .mcp, name: "gh")])
    }

    private func manageAB() -> LocalCommandResult {
        ScriptedRunner.report("manage", [
            ScriptedRunner.result("skill:claude-code:a", .managed, managedMessage("a")),
            ScriptedRunner.result("skill:claude-code:b", .managed, managedMessage("b"))])
    }

    private func off(_ id: String) -> LocalCommandResult {
        ScriptedRunner.report("disable", [ScriptedRunner.result(id, .disabled, "Turned off.")])
    }

    @Test func get_started_scans_manages_turns_off_and_rescans_in_order() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([fresh(), adopted(), adopted(aState: .disabled)],
                                    manage: manageAB(), disable: off("skill:shared:a"))
        let m = model(runner, folder)
        await m.start()
        #expect(runner.calls.isEmpty)
        await m.adoptAll()
        let file = ScanStore(folder: folder).fileURL
        #expect(runner.calls == [.inventory, .manage(file, .ids(["skill:claude-code:a", "skill:claude-code:b"]), []),
                                 .inventory, .disable(["skill:shared:a"]), .inventory])
        #expect(m.route == .results)
        #expect(m.progress == nil && !m.isBusy && m.error == nil)
        let report = try #require(m.adoptionReportToShow)
        #expect(report.adopted.map(\.name) == ["a", "b"])
        #expect(report.turnedOff.map(\.name) == ["a"])
        #expect(report.needsChoice.isEmpty)
        #expect(report.backupFolder == backup)
        #expect(m.saved?.snapshot.inventory.items.first { $0.id == "skill:shared:a" }?.state == .disabled)
    }

    @Test func nothing_to_do_is_only_a_scan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let done = inv([makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .managed),
                        makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .disabled,
                                 status: .findings, worst: .critical, findings: bad)])
        let runner = ScriptedRunner([done])
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(runner.calls == [.inventory])
        #expect(m.adoptionReport == nil)
        await m.adoptAll()
        #expect(runner.calls == [.inventory, .inventory])
    }

    @Test func a_failing_managed_tool_is_turned_off_without_a_manage_run() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([adopted(), adopted(aState: .disabled)], disable: off("skill:shared:a"))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(runner.calls == [.inventory, .disable(["skill:shared:a"]), .inventory])
        let report = try #require(m.adoptionReportToShow)
        #expect(report.adopted.isEmpty && report.turnedOff.map(\.name) == ["a"])
        #expect(report.backupFolder == nil)
    }

    @Test func differing_copies_show_no_sheet_and_are_counted() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let pair = [makeItem(id: "skill:claude-code:n", name: "n", hash: "x"),
                    makeItem(id: "skill:shared:n", client: "shared", name: "n", hash: "y")]
        let c = ["skill:claude-code:n", "skill:shared:n"]
        let conflict = ScriptedRunner.report("manage", c.map { ScriptedRunner.result($0, .conflict, "These copies differ.", c) }, exit: 3)
        let runner = ScriptedRunner([inv(pair)], manage: conflict)
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(m.pendingConflict == nil && m.presentations.current == nil)
        #expect(m.pendingConflictCount == 0)
        let report = try #require(m.adoptionReportToShow)
        #expect(report.needsChoice.map(\.name) == ["n"])
        #expect(report.adopted.isEmpty)
        // The tool keeps its Manage button, and a later Refresh does not ask the runner again.
        #expect(m.detail == nil)
        await m.adoptAll()
        let manages = runner.calls.filter { if case .manage = $0 { return true } else { return false } }
        #expect(manages.count == 1)
        // The user's own Manage shows the sheet as before.
        await m.perform(.manage, on: c)
        #expect(m.pendingConflict?.candidates == c)
        // The notice and Settings name the tool, and the name opens its page from anywhere.
        #expect(m.adoptionAttention?.needsChoice.map(\.name) == ["n"])
        #expect(m.setupAttention?.needsChoice.map(\.name) == ["n"] && m.setupAttention?.turnedOff.isEmpty == true)
        m.selectSidebar(.settings)
        m.reviewTool(try #require(m.setupAttention?.needsChoice.first?.id))
        #expect(!m.settingsShowing && m.detail != nil)
    }

    @Test func an_accepted_failing_tool_stays_on_until_its_content_changes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        try AppStateStore(folder: folder).save(AppState(acceptedFailing: ["skill:shared:a": "h1"]))
        let same = ScriptedRunner([adopted()])
        let m = model(same, folder)
        await m.start()
        await m.adoptAll()
        #expect(same.calls == [.inventory])  // accepted: nothing to turn off
        // The content changed: it is turned off again.
        let changed = inv([makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed,
                                    status: .findings, worst: .critical, findings: bad, hash: "h9")])
        let again = ScriptedRunner([changed, changed], disable: off("skill:shared:a"))
        let m2 = model(again, folder)
        await m2.start()
        await m2.adoptAll()
        #expect(again.calls == [.inventory, .disable(["skill:shared:a"]), .inventory])
    }

    /// A managed skill with findings that came from a repository.
    private func fromRepo(hash: String, acceptedFindings: Bool?, acceptedHash: String?) -> Inventory {
        let base = makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed,
                            status: .findings, worst: .critical, findings: bad, hash: hash)
        let item = InventoryItem(
            id: base.id, kind: base.kind, client: base.client, name: base.name, path: base.path,
            contentHash: base.contentHash, state: base.state, enabled: nil, marketplace: nil,
            protected: false, paidOnly: false, check: base.check,
            source: InventorySource(origin: "local_market", repo: "o/r", commit: "c", itemId: "market:o/r:skill:a",
                                    acceptedFindings: acceptedFindings, acceptedContentHash: acceptedHash))
        return inv([item])
    }

    @Test func a_repo_skill_installed_with_accepted_findings_is_not_turned_off_by_refresh() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let accepted = ScriptedRunner([fromRepo(hash: "h1", acceptedFindings: true, acceptedHash: "h1")])
        let m = model(accepted, folder)
        await m.start()
        await m.adoptAll()
        #expect(accepted.calls == [.inventory])  // accepted on the command line: nothing to turn off
        // Not accepted: turned off as any failing tool.
        let plain = ScriptedRunner([fromRepo(hash: "h1", acceptedFindings: false, acceptedHash: nil),
                                    fromRepo(hash: "h1", acceptedFindings: false, acceptedHash: nil)],
                                   disable: off("skill:shared:a"))
        let m2 = model(plain, folder)
        await m2.start()
        await m2.adoptAll()
        #expect(plain.calls == [.inventory, .disable(["skill:shared:a"]), .inventory])
        // The acceptance was for other content: turned off.
        let stale = ScriptedRunner([fromRepo(hash: "h2", acceptedFindings: true, acceptedHash: "h1"),
                                    fromRepo(hash: "h2", acceptedFindings: true, acceptedHash: "h1")],
                                   disable: off("skill:shared:a"))
        let m3 = model(stale, folder)
        await m3.start()
        await m3.adoptAll()
        #expect(stale.calls == [.inventory, .disable(["skill:shared:a"]), .inventory])
    }

    @Test func failing_plugins_the_app_can_disable_are_turned_off() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let p = makeItem(id: "plugin:claude-code:p@m", kind: .plugin, name: "p@m", enabled: true,
                         status: .findings, worst: .high, findings: bad, hash: "h")
        let runner = ScriptedRunner([inv([p])], disable: ScriptedRunner.report("disable", [
            ScriptedRunner.result("plugin:claude-code:p@m", .off, "Turned off in Claude Code.")]))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(runner.calls == [.inventory, .disable(["plugin:claude-code:p@m"]), .inventory])
        #expect(m.adoptionReport?.turnedOff.map(\.name) == ["p@m"])
    }

    @Test func enabling_a_failing_tool_asks_first_and_remembers_the_answer() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let offInv = adopted(aState: .disabled)
        let onInv = adopted()
        let runner = ScriptedRunner([offInv, onInv, onInv], enable: ScriptedRunner.report("enable", [
            ScriptedRunner.result("skill:shared:a", .enabled, "Turned on.")]))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        await m.perform(.turnOn, on: ["skill:shared:a"])
        #expect(runner.calls == [.inventory])  // nothing ran yet
        #expect(m.confirmEnableFailing?.map(\.name) == ["a"])
        #expect(m.enableFailingTexts(for: try #require(m.confirmEnableFailing)).title == "Enable a? It failed the basic check.")
        #expect(!files(folder).contains("app-state.json"))
        m.cancelEnableFailing()
        #expect(runner.calls == [.inventory] && m.pendingEnableIDs == nil)
        await m.perform(.turnOn, on: ["skill:shared:a"])
        await m.confirmEnableFailing()
        #expect(runner.calls == [.inventory, .enable(["skill:shared:a"]), .inventory])
        #expect(AppStateStore(folder: folder).load().acceptedFailing == ["skill:shared:a": "h1"])
        // A later Refresh leaves it on.
        await m.adoptAll()
        #expect(!runner.calls.contains { if case .disable = $0 { return true } else { return false } })
    }

    @Test func a_system_dismissed_confirm_forgets_the_pending_ids() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([adopted(aState: .disabled)])
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        await m.perform(.turnOn, on: ["skill:shared:a"])
        let id = try #require(m.presentations.current?.id)
        m.presentations.didDismiss(id)
        #expect(m.pendingEnableIDs == nil)
    }

    @Test func bulk_enable_of_a_failing_tool_asks_then_clears_the_ticks() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([adopted(aState: .disabled)], enable: ScriptedRunner.report("enable", [
            ScriptedRunner.result("skill:shared:a", .enabled)]))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        m.toggleSelection("skill:shared:a")
        await m.performBulk(.enable)
        #expect(m.confirmEnableFailing != nil && m.selection == ["skill:shared:a"])
        await m.confirmEnableFailing()
        #expect(runner.calls.contains(.enable(["skill:shared:a"])))
        #expect(m.selection.isEmpty)
    }

    @Test func enabling_a_clean_tool_does_not_ask() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let clean = inv([makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .disabled)])
        let runner = ScriptedRunner([clean], enable: ScriptedRunner.report("enable", [
            ScriptedRunner.result("skill:shared:b", .enabled)]))
        let m = model(runner, folder)
        await m.start()
        await m.scan()
        await m.perform(.turnOn, on: ["skill:shared:b"])
        #expect(m.presentations.current == nil)
        #expect(runner.calls.contains(.enable(["skill:shared:b"])))
        #expect(!files(folder).contains("app-state.json"))
    }

    @Test func the_report_lists_what_is_still_true() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([fresh(), adopted(), adopted(aState: .disabled), adopted()],
                                    manage: manageAB(), disable: off("skill:shared:a"))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(m.adoptionReportToShow?.turnedOff.map(\.name) == ["a"])
        // A Refresh that finds it turned on again drops it from the card, and one that changes
        // nothing keeps the last report.
        await m.scan()
        #expect(m.adoptionReportToShow?.turnedOff.isEmpty == true)
        #expect(m.adoptionReportToShow?.adopted.map(\.name) == ["a", "b"])
        m.dismissAdoptionReport()
        #expect(m.adoptionReportToShow == nil)
    }

    @Test func a_manage_error_keeps_the_scan_and_stops_before_turning_anything_off() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([fresh()])
        runner.manageResult = .failure(.timedOut(command: "manage"))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(m.error == .timedOut(command: "manage"))
        #expect(m.saved != nil && m.route == .results && !m.isBusy)
        #expect(!runner.calls.contains { if case .disable = $0 { return true } else { return false } })
        #expect(runner.calls.last == .inventory)
    }

    @Test func the_progress_line_changes_per_step() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([fresh(), adopted(), adopted(aState: .disabled)],
                                    manage: manageAB(), disable: off("skill:shared:a"))
        let m = model(runner, folder)
        await m.start()
        var seen: [String] = []
        let task = Task { @MainActor in await m.adoptAll() }
        while !task.isCancelled && (m.isBusy || seen.isEmpty) {
            if let p = m.progress, seen.last != p { seen.append(p) }
            await Task.yield()
            if !m.isBusy && !seen.isEmpty { break }
        }
        await task.value
        #expect(seen.first == "Scanning this Mac…")
        #expect(Copy.format(.progressManagingMany, 2) == "Taking over 2 skills…")
        #expect(Copy.format(.progressTurningOffMany, 3) == "Turning off 3 tools that failed the check…")
    }

    // MARK: Launch, restore, paid presence

    @Test func launch_with_a_saved_scan_runs_nothing_and_writes_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: fresh(), raw: try JSONEncoder().encode(fresh())))
        let before = files(folder)
        let h = FakeHandoverClient(status: .success(makeStatus()))
        let runner = ScriptedRunner([fresh()])
        let m = model(runner, folder, handover: h)
        await m.start()
        #expect(m.route == .results && m.saved != nil)
        #expect(runner.calls.isEmpty)
        #expect(h.calls == [.status])
        #expect(files(folder) == before)
        #expect(m.adoptionReport == nil)
    }

    @Test func launch_without_a_scan_waits_on_welcome() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([fresh()])
        let m = model(runner, folder)
        await m.start()
        #expect(m.route == .welcome && runner.calls.isEmpty && files(folder).isEmpty)
    }

    @Test func after_restore_nothing_runs_by_itself_and_choices_are_forgotten() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        try AppStateStore(folder: folder).save(AppState(acceptedFailing: ["skill:shared:a": "h1"]))
        let runner = ScriptedRunner([fresh(), adopted(), adopted(aState: .disabled)],
                                    manage: manageAB(), disable: off("skill:shared:a"))
        let m = model(runner, folder)
        await m.start()
        await m.adoptAll()
        #expect(m.adoptionReport != nil)
        let before = runner.calls.count
        await m.restore()
        #expect(m.route == .restoreReport)
        m.finishRestore()
        #expect(m.route == .welcome && m.saved == nil && m.adoptionReport == nil)
        #expect(runner.calls.count == before + 1 && runner.calls.last == .restore)
        #expect(!files(folder).contains("app-state.json"))
        // The next Get started adopts again, and the old acceptance is gone: a is turned off.
        runner.inventories = [adopted()]
        await m.adoptAll()
        #expect(runner.calls.contains(.disable(["skill:shared:a"])))
    }

    @Test func under_a_full_runner_get_started_is_only_a_scan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let runner = ScriptedRunner([fresh()])
        let m = model(runner, folder, handover: h)
        await m.start()
        await m.adoptAll()
        #expect(runner.calls == [.inventory])
        #expect(m.adoptionReport == nil)
    }

    // MARK: Backup folder

    @Test func backup_folder_is_the_parent_the_originals_share() {
        #expect(BackupLocation.commonFolder(of: [managedMessage("a"), managedMessage("b")]) == backup)
        #expect(BackupLocation.commonFolder(of: [managedMessage("a")]) == backup)
        let other = "Replaced. This copy is backed up at ~/Library/Application Support/Scenery/restore-backups/T2/adopted/c."
        #expect(BackupLocation.commonFolder(of: [managedMessage("a"), other])
            == "~/Library/Application Support/Scenery/restore-backups")
        // What the real runner printed in a throwaway home: one folder per skill, so the common parent is restore-backups.
        let real = ["Managed. The shared copy is now ~/.agents/skills/clean; Claude Code links to it. The original is backed up at ~/Library/Application Support/Scenery/restore-backups/2026-12-04T211516Z-18ee297c8506ced0-78660-0/adopted/clean.",
                    "Managed. The shared copy is now ~/.agents/skills/dup; Claude Code links to it. The original is backed up at ~/Library/Application Support/Scenery/restore-backups/2026-12-04T211516Z-18ee297c855bfb80-78660-3/adopted/dup."]
        #expect(BackupLocation.commonFolder(of: real) == "~/Library/Application Support/Scenery/restore-backups")
        #expect(BackupLocation.commonFolder(of: ["Managed."]) == nil)
        #expect(BackupLocation.commonFolder(of: []) == nil)
    }

    @Test func backup_folder_url_exists_only_when_the_folder_does() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let home = folder.url.deletingLastPathComponent().appendingPathComponent("home")
        let runner = ScriptedRunner([fresh(), adopted(), adopted(aState: .disabled)],
                                    manage: manageAB(), disable: off("skill:shared:a"))
        let m = model(runner, folder, home: home)
        await m.start()
        await m.adoptAll()
        #expect(m.adoptionReport?.backupFolder == backup)
        #expect(m.backupFolderURL == nil)  // not there: the button stays off, nothing is created
        #expect(!FileManager.default.fileExists(atPath: home.path))
        let real = home.appendingPathComponent(String(backup.dropFirst(2)))
        try FileManager.default.createDirectory(at: real, withIntermediateDirectories: true)
        #expect(m.backupFolderURL?.path == real.path)
    }
}
