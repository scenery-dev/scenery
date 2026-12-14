import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct RowActionTests {
    private func model(_ runner: RunnerClient, _ folder: AppFolder) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 presentations: steadyCoordinator())
    }

    private func scanned(_ fake: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        return m
    }

    private func fake(local: String) throws -> FakeRunnerClient {
        try FakeRunnerClient(inventory: "inventory-managed.json", local: local)
    }

    @Test func turn_off_plugin_calls_disable_and_a_managed_skill_is_not_turned_off() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        // A managed skill offers Remove, not Disable: nothing reaches the runner.
        await m.perform(.turnOff, on: ["skill:shared:pdf-tools"])
        #expect(f.calls == [.inventory])
        await m.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"])
        #expect(f.calls.contains(.disable(["plugin:claude-code:acme-toolkit@acme"])))
    }

    @Test func turn_on_plugin_calls_enable() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-disabled.json", local: "local-enable.json")
        let m = await scanned(f, folder)
        f.inventoryResult = .success(try snapshotWithScenerysOffPlugin())
        await m.scan()
        await m.perform(.turnOn, on: ["plugin:claude-code:off-one@m"])
        #expect(f.calls.contains(.enable(["plugin:claude-code:off-one@m"])))
        // The plugin the user turned off in settings.json is not offered Turn on.
        await m.perform(.turnOn, on: ["plugin:claude-code:user-off@acme"])
        #expect(!f.calls.contains(.enable(["plugin:claude-code:user-off@acme"])))
    }

    private func snapshotWithScenerysOffPlugin() throws -> InventorySnapshot {
        let base = try Fixtures.inventory("inventory-disabled.json")
        let inv = Inventory(
            schema: base.schema, runnerVersion: base.runnerVersion, scannedAt: base.scannedAt,
            items: base.items + [makeItem(kind: .plugin, name: "off-one@m", state: .disabled, enabled: false)])
        return InventorySnapshot(inventory: inv, raw: try Fixtures.data("inventory-disabled.json"))
    }

    @Test func turn_off_and_remove_write_no_app_state() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"])
        m.requestRemove(["skill:shared:fetcher"])
        await m.confirmPendingRemove()
        #expect(!FileManager.default.fileExists(atPath: folder.url.appendingPathComponent("app-state.json").path))
    }


    @Test func dismissing_the_alert_by_any_route_clears_the_pending_remove() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = await scanned(try fake(local: "local-remove.json"), folder)
        m.requestRemove(["skill:shared:fetcher"])
        // The alert's binding went false (SwiftUI closed it).
        m.presentations.didDismiss(try #require(m.presentations.current?.id))
        #expect(m.pendingRemove == nil)
    }

    @Test func remove_calls_remove_after_confirm_text() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-remove.json")
        let m = await scanned(f, folder)
        let one = m.confirmRemove(["skill:shared:fetcher"])
        #expect(one == "Remove fetcher? It disappears from every AI client. A backup is kept, and Restore original setup brings it back.")
        #expect(one.contains("A backup is kept"))
        #expect(m.confirmRemove(["skill:shared:fetcher", "skill:shared:notes"])
            .hasPrefix("Remove 2 items? "))
        // Asking sends nothing.
        m.requestRemove(["skill:shared:fetcher"])
        #expect(m.pendingRemove == ["skill:shared:fetcher"])
        #expect(!f.calls.contains(.remove(["skill:shared:fetcher"])))
        await m.confirmPendingRemove()
        #expect(m.pendingRemove == nil)
        #expect(f.calls.contains(.remove(["skill:shared:fetcher"])))
    }

    @Test func cancelling_remove_sends_nothing() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-remove.json")
        let m = await scanned(f, folder)
        m.requestRemove(["skill:shared:fetcher"])
        m.cancelRemove()
        #expect(m.pendingRemove == nil)
        #expect(f.calls == [.inventory])
    }

    @Test func bulk_turn_off_is_one_call_with_all_ids() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        let ids = ["skill:shared:fetcher", "skill:shared:notes", "plugin:claude-code:acme-toolkit@acme"]
        await m.perform(.turnOff, on: ids)
        // Only the plugin Claude Code installed can be turned off; the managed skills offer Remove.
        #expect(f.calls.filter { if case .disable = $0 { return true } else { return false } }
            == [.disable(["plugin:claude-code:acme-toolkit@acme"])])
    }

    @Test func every_action_rescans() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"])
        #expect(f.calls == [.inventory, .disable(["plugin:claude-code:acme-toolkit@acme"]), .inventory])
        // A thrown error also rescans.
        f.localResult = .failure(.timedOut(command: "disable"))
        await m.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"])
        #expect(f.calls.suffix(2) == [.disable(["plugin:claude-code:acme-toolkit@acme"]), .inventory])
        #expect(m.error == .timedOut(command: "disable"))
    }

    @Test func mcp_action_never_calls_runner() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        let mcp = "mcp:claude-code:github"
        await m.perform(.teamsFeature, on: [mcp])
        #expect(m.upgradePrompt == .mcp(name: "github"))
        m.dismissUpgrade()
        viewReportsDismissed(m.presentations)
        #expect(m.upgradePrompt == nil)
        for action in [RowAction.turnOff, .turnOn, .remove, .manage] {
            await m.perform(action, on: [mcp])
            #expect(m.upgradePrompt == .mcp(name: "github"))
            m.dismissUpgrade()
            viewReportsDismissed(m.presentations)
        }
        #expect(f.calls == [.inventory])
    }

    @Test func share_with_team_opens_upgrade() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        await m.perform(.shareWithTeam, on: ["skill:shared:notes"])
        #expect(m.upgradePrompt == .shareWithTeam(name: "notes"))
        #expect(f.calls == [.inventory])
    }

    @Test func protected_plugin_has_no_action_path() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        let official = "plugin:claude-code:github@claude-plugins-official"
        for action in [RowAction.turnOff, .turnOn, .remove, .manage, .shareWithTeam] {
            await m.perform(action, on: [official])
        }
        #expect(f.calls == [.inventory])
        #expect(m.upgradePrompt == nil)
    }

    @Test func ineligible_ids_are_dropped_from_a_bulk_call() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOff, on: [
            "plugin:claude-code:acme-toolkit@acme", "skill:shared:notes", "mcp:claude-code:github",
            "plugin:claude-code:github@claude-plugins-official", "skill:shared:gone"])
        #expect(f.calls.contains(.disable(["plugin:claude-code:acme-toolkit@acme"])))
    }

    @Test func scenerys_own_mcp_is_left_alone_without_an_upsell() throws {
        let item = makeItem(kind: .mcp, name: "scenery", isProtected: true, paidOnly: true)
        let row = RowPresenter.make(item, managementAllowed: true)
        #expect(row.stateText == "built in · left alone")
        #expect(row.actions.isEmpty)
        let other = RowPresenter.make(makeItem(kind: .mcp, name: "github", paidOnly: true), managementAllowed: true)
        #expect(other.stateText == "Teams feature")
        #expect(other.actions == [.teamsFeature])
    }

    @Test func failed_toggle_shows_runner_message() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable-failed.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"])
        let lines = ActionSummarizer.lines(try #require(m.lastSummary))
        #expect(lines.contains { $0.contains("is not valid JSON") })
        #expect(f.calls.last == .inventory)
    }

    @Test func second_action_while_busy_is_ignored() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let slow = SlowDisable(f)
        let busy = model(slow, folder)
        await busy.start()
        await busy.scan()
        let first = Task { await busy.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"]) }
        while !slow.started { await Task.yield() }
        #expect(busy.isBusy)
        await busy.perform(.turnOff, on: ["plugin:claude-code:acme-toolkit@acme"])
        slow.resume()
        await first.value
        #expect(f.calls.filter { if case .disable = $0 { return true } else { return false } }
            == [.disable(["plugin:claude-code:acme-toolkit@acme"])])
        #expect(!busy.isBusy)
    }

    @Test func upgrade_copy_is_exact() {
        #expect(Copy.text(.upgradeMcp) == "Managing MCP servers is part of Scenery for teams.")
        #expect(Copy.text(.upgradeShare) == "Sharing skills with your team is part of Scenery for teams.")
    }
}

/// Holds `disable` until the test says so.
final class SlowDisable: RunnerClient, @unchecked Sendable {
    private let inner: FakeRunnerClient
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Void, Never>?
    private var flag = false
    init(_ inner: FakeRunnerClient) { self.inner = inner }
    var started: Bool { lock.lock(); defer { lock.unlock() }; return flag }
    func resume() { lock.lock(); let c = continuation; continuation = nil; lock.unlock(); c?.resume() }
    func inventory() async throws -> InventorySnapshot { try await inner.inventory() }
    func manage(from f: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        try await inner.manage(from: f, selection: selection, keep: keep)
    }
    func disable(_ ids: [String]) async throws -> LocalCommandResult {
        await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
            lock.lock(); continuation = c; flag = true; lock.unlock()
        }
        return try await inner.disable(ids)
    }
    func enable(_ ids: [String]) async throws -> LocalCommandResult { try await inner.enable(ids) }
    func remove(_ ids: [String]) async throws -> LocalCommandResult { try await inner.remove(ids) }
    func restore() async throws -> LocalCommandResult { try await inner.restore() }
}

// MARK: Teams mode

@MainActor
struct TeamsRowActionTests {
    final class Opened: @unchecked Sendable { var urls: [URL] = [] }

    private func saveScan(_ folder: AppFolder, _ file: String = "inventory-teams.json") throws {
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
    }

    private func teams(_ folder: AppFolder, runner: FakeRunnerClient? = nil, handover: FakeHandoverClient? = nil,
                       status: String = "status-user-agent-signed-in.json", opened: Opened = Opened(),
                       inventory: String = "inventory-teams.json") async throws -> AppModel {
        try saveScan(folder, inventory)
        let h = try handover ?? FakeHandoverClient(status: .success(try Fixtures.status(status)))
        let m = AppModel(runner: try runner ?? FakeRunnerClient(inventory: inventory, local: "local-disable-teams.json"),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         urlOpener: { opened.urls.append($0) })
        await m.start()
        return m
    }

    private func row(_ items: [InventoryItem], teams: Bool = true, syncUnavailable: Bool = false) -> RowPresentation {
        RowPresenter.merge(items.map {
            RowPresenter.make($0, managementAllowed: false, teamsMode: teams, syncUnavailable: syncUnavailable)
        })
    }

    private func skill(_ name: String, client: String = "shared", sync: ItemSync?, state: ItemState = .unmanaged,
                       kind: ItemKind = .skill) -> InventoryItem {
        let b = makeItem(kind: kind, client: client, name: name, state: state)
        return InventoryItem(id: b.id, kind: b.kind, client: b.client, name: b.name, path: b.path, contentHash: nil,
                             state: b.state, enabled: nil, marketplace: nil, protected: false, paidOnly: false,
                             check: b.check, sync: sync)
    }

    @Test func own_synced_skill_offers_remove_not_turn_off() {
        let r = row([skill("a", sync: ItemSync(state: .synced, skillId: "sk-a", own: true), state: .managed)])
        #expect(r.actions.contains(.remove) && r.actions.contains(.openInPortal) && !r.actions.contains(.turnOff))
        #expect(r.moreActions == [.details, .openInPortal, .remove])
    }

    @Test func catalog_skill_offers_no_remove_or_turn_off() {
        let r = row([skill("a", sync: ItemSync(state: .synced, skillId: "sk-a", own: false), state: .managed)])
        #expect(!r.actions.contains(.turnOff) && !r.actions.contains(.remove))
        #expect(r.actions.contains(.openInPortal))
    }

    @Test func turned_off_skill_offers_turn_on_even_though_it_is_not_own() {
        let r = row([skill("a", sync: ItemSync(state: .turnedOff, own: false), state: .disabled)])
        #expect(r.actions.contains(.turnOn) && !r.actions.contains(.turnOff))
        #expect(r.stateControl == .enable)
    }

    @Test func held_pair_offers_choose_a_copy() throws {
        let inv = try Fixtures.inventory("inventory-teams.json")
        let notes = inv.items.filter { $0.name == "notes" }
        #expect(notes.count == 2)
        let r = row(notes)
        #expect(r.actions.filter { $0 == .chooseCopy }.count == 1)
        #expect(r.moreActions == [.details, .chooseCopy, .compareCopy, .openInPortal])
        // A held copy for another reason offers nothing to choose.
        let other = row([skill("b", sync: ItemSync(state: .held, reason: "secret", own: false))])
        #expect(!other.actions.contains(.chooseCopy))
        // A pair where only one copy is held on a name clash is not a held pair.
        let mixed = row([notes[0], skill("notes", client: "codex", sync: ItemSync(state: .synced, own: false))])
        #expect(!mixed.actions.contains(.chooseCopy))
    }

    /// The user's own synced copy beside a differing stray copy the runner holds: the row recommends Remove
    /// duplicate (Compare and Use this copy instead beside it), shows the hold (worst state), and Choose a copy
    /// still puts both copies forward.
    @Test func a_held_stray_beside_the_users_own_synced_copy_offers_remove_duplicate() throws {
        let inv = try Fixtures.inventory("inventory-teams.json")
        let stray = try #require(inv.items.first { $0.id == "skill:claude-code:notes" })
        let mine = skill("notes", client: "shared", sync: ItemSync(state: .synced, skillId: "sk-n", own: true),
                         state: .managed)
        let r = row([stray, mine])
        #expect(r.actions.filter { $0 == .removeDuplicate }.count == 1)
        #expect(!r.actions.contains(.chooseCopy))
        #expect(r.stateControl == .removeDuplicate)
        #expect(r.stateText == "Disabled")
        // Two own synced copies with nothing held offer nothing to choose.
        #expect(!row([mine]).actions.contains(.chooseCopy))
        let rows = Dictionary(uniqueKeysWithValues: [stray, mine].map {
            ($0.id, RowPresenter.make($0, managementAllowed: false, teamsMode: true)) })
        #expect(RowPresenter.chooseCopyIDs([mine.id, stray.id], rows: rows) == [mine.id, stray.id])
        // Without a held copy, the synced copy alone is never put forward.
        #expect(RowPresenter.chooseCopyIDs([mine.id], rows: rows).isEmpty)
    }

    @Test func open_in_portal_rules() {
        func offers(_ sync: ItemSync?, kind: ItemKind = .skill) -> Bool {
            row([skill("a", sync: sync, kind: kind)]).actions.contains(.openInPortal)
        }
        #expect(offers(ItemSync(state: .inReview, own: false), kind: .mcp))
        #expect(offers(ItemSync(state: .tracked, own: false)))
        #expect(offers(ItemSync(state: .notSent, skillId: "sk", own: false)))
        #expect(!offers(ItemSync(state: .notSent, own: false)))
        #expect(!offers(nil))
        #expect(!offers(ItemSync(state: .unknown, own: false)))
        // Free mode never offers it.
        #expect(!row([skill("a", sync: ItemSync(state: .synced, own: true))], teams: false).actions.contains(.openInPortal))
    }

    @Test func nothing_is_offered_while_the_state_is_unavailable_except_details_and_a_plain_turn_on() {
        let own = skill("a", sync: ItemSync(state: .synced, skillId: "sk", own: true), state: .managed)
        let r = row([own], syncUnavailable: true)
        #expect(r.actions.isEmpty && r.moreActions == [.details])
        let off = skill("b", sync: nil, state: .disabled)
        #expect(row([off], syncUnavailable: true).actions == [.turnOn])
    }

    @Test func outdated_runner_offers_no_actions() {
        let own = skill("a", sync: ItemSync(state: .synced, skillId: "sk", own: true), state: .managed)
        let r = RowPresenter.make(own, managementAllowed: false, actionsAllowed: false, teamsMode: true)
        #expect(r.actions.isEmpty && r.moreActions == [.details])
    }

    @Test func free_mode_managed_skill_offers_remove_as_its_state_button() {
        let r = RowPresenter.make(makeItem(kind: .skill, name: "x", state: .managed), managementAllowed: true)
        #expect(r.actions == [.remove, .shareWithTeam] && r.moreActions == [.details, .shareWithTeam])
        #expect(r.stateControl == .remove)
    }

    @Test func remove_runs_local_remove_and_rescans() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-remove-teams.json")
        let m = try await teams(folder, runner: f)
        let before = f.calls.filter { $0 == .inventory }.count
        // The mixed list: only the own synced copy is sent; the held copy is dropped. Turn off sends nothing.
        await m.perform(.turnOff, on: ["skill:shared:mine"])
        #expect(!f.calls.contains { if case .disable = $0 { return true } else { return false } })
        await m.perform(.remove, on: ["skill:shared:mine", "skill:shared:notes"])
        #expect(f.calls.contains(.remove(["skill:shared:mine"])))
        #expect(f.calls.filter { $0 == .inventory }.count == before + 1)
    }

    @Test func turn_on_runs_local_enable_for_turned_off_copies_only() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-enable-teams.json")
        let m = try await teams(folder, runner: f)
        await m.perform(.turnOn, on: ["skill:shared:parked", "skill:shared:mine"])
        #expect(f.calls.contains(.enable(["skill:shared:parked"])))
    }

    @Test func a_refused_turn_on_shows_the_runners_message_and_changes_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let message = "This skill was removed by your IT team, so it can't be turned on here."
        let json = #"{"schema":1,"command":"enable","presence":"full_runner","results":[{"id":"skill:shared:parked","result":"refused","message":"\#(message)","candidates":[]}]}"#
        let report = try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-enable-teams.json")
        f.localResult = .success(LocalCommandResult(report: report, exitCode: 2))
        let m = try await teams(folder, runner: f)
        await m.perform(.turnOn, on: ["skill:shared:parked"])
        let summary = try #require(m.lastSummary)
        #expect(summary.notices == [ItemNotice(id: "skill:shared:parked", text: message)])
        #expect(!summary.fullRunnerRefused && summary.succeeded.isEmpty)
        #expect(ActionSummarizer.lines(summary) == ["parked: \(message)"])
    }

    @Test func open_in_portal_opens_the_item_url() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let opened = Opened()
        let m = try await teams(folder, opened: opened)
        await m.perform(.openInPortal, on: ["skill:shared:mine"])
        #expect(opened.urls.map(\.absoluteString) == ["https://dev.scenery.dev/portal/browse/sk-mine"])
        // An MCP server: its imported page. A skill with no server id: my skills.
        await m.perform(.openInPortal, on: ["mcp:claude-code:github"])
        await m.perform(.openInPortal, on: ["skill:shared:linked"])
        #expect(opened.urls.dropFirst().map(\.absoluteString) == [
            "https://dev.scenery.dev/portal/mcp/imported", "https://dev.scenery.dev/portal/skills/mine?source=imported"])
    }

    @Test func open_in_portal_works_while_busy_and_runs_no_runner_command() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let opened = Opened()
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        let m = try await teams(folder, runner: f, opened: opened)
        m.isBusy = true
        let calls = f.calls
        await m.perform(.openInPortal, on: ["skill:shared:mine"])
        #expect(opened.urls.count == 1 && f.calls == calls)
    }

    @Test func the_portal_uses_the_validated_registry_of_the_runner() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let opened = Opened()
        // The signed-in fixture says dev.scenery.dev; a status naming another host falls back to production.
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        let hostile = RunnerStatus(schema: 1, presence: s.presence, signedIn: true, user: nil, org: nil,
                                   registry: "https://evil.example.com", daemonRunning: true, installKind: .userAgent,
                                   mdmManaged: false, managed: s.managed, lastSync: nil, backupLocation: nil,
                                   daemonVersion: "2.9.0", signIn: .ok)
        let m = try await teams(folder, handover: FakeHandoverClient(status: .success(hostile)), opened: opened)
        m.openPortal(.home)
        m.openPortal(.requestMcp)
        m.openPortal(.shareSkills)
        #expect(opened.urls.map(\.absoluteString) == [
            "https://app.scenery.dev/portal/home", "https://app.scenery.dev/portal/mcp/submit",
            "https://app.scenery.dev/portal/skills/mine?source=imported"])
    }

    @Test func choose_a_copy_opens_the_sheet_for_the_held_pair_and_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        let m = try await teams(folder, runner: f)
        let calls = f.calls
        #expect(m.presentations.current == nil)
        await m.perform(.chooseCopy, on: ["skill:claude-code:notes", "skill:shared:notes", "skill:shared:mine"])
        guard case .chooseCopy(let sheet)? = m.presentations.current?.presentation else { Issue.record("no sheet"); return }
        #expect(sheet.copies.map(\.id) == ["skill:claude-code:notes", "skill:shared:notes"])
        #expect(f.calls == calls)
        // Ids that are not a held pair are never put forward.
        m.cancelChooseCopy()
        await m.perform(.chooseCopy, on: ["skill:shared:mine"])
        #expect(m.presentations.current == nil)
    }

    @Test func the_results_list_merges_a_held_pair_into_one_row_with_one_choose_action() throws {
        let rows = ResultsSections.rows(try Fixtures.inventory("inventory-teams.json"), managementAllowed: false, teamsMode: true)
        let notes = try #require(rows.first { $0.name == "notes" })
        #expect(notes.ids.count == 2 && notes.actions.filter { $0 == .chooseCopy }.count == 1)
    }

    // MARK: Sign in again

    private func signInAgainModel(_ folder: AppFolder, status: String, handover: FakeHandoverClient? = nil,
                                  runner: FakeRunnerClient? = nil,
                                  loginItem: LoginItemControlling = NoLoginItem()) async throws -> (AppModel, FakeHandoverClient, FakeRunnerClient) {
        let h = try handover ?? FakeHandoverClient(status: .success(try Fixtures.status(status)))
        let f = try runner ?? FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        try saveScan(folder)
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         loginItem: loginItem)
        await m.start()
        return (m, h, f)
    }

    @Test func sign_in_again_is_offered_only_when_the_sign_in_cannot_be_read() async throws {
        for (file, offered) in [("status-user-agent-sign-in-unreadable.json", true),
                                ("status-user-agent-sign-in-locked.json", false),
                                ("status-user-agent-signed-in.json", false),
                                ("status-user-agent-not-signed-in.json", false)] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let (m, _, _) = try await signInAgainModel(folder, status: file)
            #expect(m.runnerSection?.signInAgainVisible == offered, "\(file)")
        }
        let missing = try Fixtures.status("status-user-agent-sign-in-unreadable.json")
        let asMissing = RunnerStatus(schema: 1, presence: missing.presence, signedIn: missing.signedIn, user: nil, org: nil,
                                     registry: missing.registry, daemonRunning: true, installKind: .userAgent, mdmManaged: false,
                                     managed: missing.managed, lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: .missing)
        #expect(RunnerSectionPresentation.make(asMissing, appInstalledAgent: true, toolErrors: nil, now: Date()).signInAgainVisible)
        // Free mode: no runner section at all.
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (free, _, _) = try await signInAgainModel(folder, status: "status-free-mode.json")
        #expect(free.runnerSection == nil)
    }

    @Test func sign_out_is_offered_when_the_sign_in_cannot_be_read() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let records = EnableRecordStore(folder: folder)
        try records.save(EnableRecord(agentExisted: false, completed: true))
        let s = try Fixtures.status("status-user-agent-sign-in-unreadable.json")
        let section = RunnerSectionPresentation.make(s, appInstalledAgent: true, toolErrors: nil, now: Date())
        #expect(section.signOutVisible)
        // Locked is not a sign-in problem to act on; Sign out stays as for any signed-in runner.
        let locked = try Fixtures.status("status-user-agent-sign-in-locked.json")
        #expect(RunnerSectionPresentation.make(locked, appInstalledAgent: true, toolErrors: nil, now: Date()).signOutVisible)
        // Never for a runner the app did not install.
        #expect(!RunnerSectionPresentation.make(s, appInstalledAgent: false, toolErrors: nil, now: Date()).signOutVisible)
    }

    @Test func sign_in_again_runs_sign_in_without_touching_the_agent() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let unreadable = try Fixtures.status("status-user-agent-sign-in-unreadable.json")
        let h = FakeHandoverClient(status: .success(unreadable))
        h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
        let (m, handover, runner) = try await signInAgainModel(folder, status: "", handover: h)
        let before = handover.calls
        let scans = runner.calls.filter { $0 == .inventory }.count
        await m.signInAgain()
        let added = Array(handover.calls.dropFirst(before.count))
        #expect(added == [.signIn, .status])
        #expect(!handover.calls.contains(.installAgent) && !handover.calls.contains(.removeAgent))
        #expect(m.status?.signIn == .ok)
        #expect(m.runnerSection?.signInAgainVisible == false)
        #expect(runner.calls.filter { $0 == .inventory }.count == scans + 1)
        #expect(m.runnerMessage == nil && !m.isBusy)
    }

    @Test func a_successful_sign_in_again_turns_the_login_item_on() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-sign-in-unreadable.json")))
        h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
        let login = FakeLoginItem()
        let (m, _, _) = try await signInAgainModel(folder, status: "", handover: h, loginItem: login)
        #expect(login.calls.isEmpty)
        await m.signInAgain()
        #expect(login.calls == [true])
    }

    @Test func a_failed_sign_in_again_leaves_the_login_item_alone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-sign-in-unreadable.json")))
        h.signInExit = 1
        let login = FakeLoginItem()
        let (m, _, _) = try await signInAgainModel(folder, status: "", handover: h, loginItem: login)
        await m.signInAgain()
        #expect(login.calls.isEmpty)
    }

    @Test func a_failed_sign_in_again_says_so_and_changes_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-sign-in-unreadable.json")))
        h.signInExit = 1
        let (m, handover, runner) = try await signInAgainModel(folder, status: "", handover: h)
        let scans = runner.calls.filter { $0 == .inventory }.count
        await m.signInAgain()
        #expect(m.runnerMessage == Copy.text(.runnerSignInAgainFailed))
        #expect(m.status?.signIn == .unreadable)
        #expect(runner.calls.filter { $0 == .inventory }.count == scans)
        #expect(!handover.calls.contains(.installAgent) && !handover.calls.contains(.removeAgent))
        #expect(!m.isBusy && m.runnerWork == nil)
    }

    @Test func sign_in_again_does_nothing_when_it_is_not_offered() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, h, _) = try await signInAgainModel(folder, status: "status-user-agent-signed-in.json")
        let before = h.calls
        await m.signInAgain()
        #expect(h.calls == before)
    }

    @Test func new_copy_keys() {
        #expect(Copy.text(.chooseCopy) == "Choose a copy")
        #expect(Copy.text(.openInPortal) == "Open in portal")
        #expect(Copy.text(.openPortal) == "Open the portal")
        #expect(Copy.text(.runnerSignInAgain) == "Sign in again")
        #expect(Copy.text(.portalLinkShare) == "Share with your team")
        #expect(Copy.text(.portalLinkRequestMcp) == "Request an MCP server")
    }

    // MARK: Sign in again: server, cancel, outcome

    private func unreadable(registry: String?, signIn: SignInState = .unreadable) throws -> RunnerStatus {
        let s = try Fixtures.status("status-user-agent-sign-in-unreadable.json")
        return RunnerStatus(schema: 1, presence: s.presence, signedIn: s.signedIn, user: nil, org: nil, registry: registry,
                            daemonRunning: true, installKind: .userAgent, mdmManaged: false, managed: s.managed,
                            lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: signIn)
    }

    private func started(_ folder: AppFolder, _ h: FakeHandoverClient) async throws -> (AppModel, FakeRunnerClient) {
        let (m, _, f) = try await signInAgainModel(folder, status: "", handover: h)
        return (m, f)
    }

    private func waitUntil(_ condition: @MainActor () -> Bool) async {
        for _ in 0..<1000 where !condition() { try? await Task.sleep(nanoseconds: 2_000_000) }
    }

    @Test func sign_in_again_uses_the_runners_registry() async throws {
        for registry in ["https://dev.scenery.dev", "https://app.scenery.dev"] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let h = FakeHandoverClient(status: .success(try unreadable(registry: registry)))
            h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
            let (m, _) = try await started(folder, h)
            await m.signInAgain()
            #expect(h.signInRegistries == [URL(string: registry)!], "\(registry)")
        }
    }

    @Test func sign_in_again_is_not_offered_without_a_valid_runner_registry() async throws {
        for registry in [nil, "", "http://dev.scenery.dev", "https://evil.example.com", "https://scenery.dev.evil.com"] as [String?] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let h = FakeHandoverClient(status: .success(try unreadable(registry: registry)))
            let (m, _) = try await started(folder, h)
            let section = try #require(m.runnerSection)
            #expect(!section.signInAgainVisible, "\(String(describing: registry))")
            #expect(section.signInAgainNote == Copy.text(.runnerSignInAgainNoServer))
            let before = h.calls
            await m.signInAgain()
            #expect(h.calls == before && h.signInRegistries.isEmpty)
        }
        // A valid registry: offered, and no note.
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await started(folder, FakeHandoverClient(status: .success(try unreadable(registry: "https://dev.scenery.dev"))))
        #expect(m.runnerSection?.signInAgainVisible == true && m.runnerSection?.signInAgainNote == nil)
        // Signed in fine: neither.
        let folder2 = tempFolder(); defer { cleanUp(folder2) }
        let (ok, _, _) = try await signInAgainModel(folder2, status: "status-user-agent-signed-in.json")
        #expect(ok.runnerSection?.signInAgainNote == nil)
    }

    @Test func process_sign_in_with_a_registry_runs_auth_login_for_it() async throws {
        let e = FakeExecutor(exitCode: 0)
        let client = ProcessHandoverClient(helper: URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery"),
                                           registry: URL(string: "https://app.scenery.dev")!, executor: e,
                                           baseEnvironment: ["HOME": "/Users/someone"])
        let dev = URL(string: "https://dev.scenery.dev")!
        #expect(try await client.signIn(registry: dev).wait() == 0)
        #expect(e.calls.map(\.arguments) == [["auth", "login", "--registry-url", "https://dev.scenery.dev"]])
        #expect(e.calls.first?.environment["SCENERY_REGISTRY_URL"] == "https://dev.scenery.dev")
    }

    @Test func sign_in_again_can_be_cancelled() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let handle = BlockingSignIn()
        let h = FakeHandoverClient(status: .success(try unreadable(registry: "https://dev.scenery.dev")))
        h.signInHandle = { handle }
        let (m, f) = try await started(folder, h)
        let scans = f.calls.filter { $0 == .inventory }.count
        let before = h.calls
        let run = Task { await m.signInAgain() }
        await waitUntil { m.signInAgainRunning }
        #expect(m.signInAgainRunning && m.hasWorkRunning)
        m.cancelSignInAgain()
        await run.value
        #expect(handle.cancelCount == 1)
        #expect(!m.signInAgainRunning && !m.isBusy && m.runnerWork == nil)
        // Nothing changed and nothing failed: no status read, no rescan, no message.
        #expect(m.runnerMessage == nil && m.error == nil)
        #expect(Array(h.calls.dropFirst(before.count)) == [.signIn])
        #expect(f.calls.filter { $0 == .inventory }.count == scans)
        #expect(m.status?.signIn == .unreadable)
    }

    @Test func quitting_cancels_a_running_sign_in_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let handle = BlockingSignIn()
        let h = FakeHandoverClient(status: .success(try unreadable(registry: "https://dev.scenery.dev")))
        h.signInHandle = { handle }
        let (m, _) = try await started(folder, h)
        let run = Task { await m.signInAgain() }
        await waitUntil { m.signInAgainRunning }
        let started = Date()
        let clean = await m.prepareToQuit(enableTimeout: 2, commandTimeout: 2)
        #expect(clean)
        #expect(Date().timeIntervalSince(started) < 2)
        #expect(handle.cancelCount >= 1)
        await run.value
        #expect(!m.hasWorkRunning)
    }

    @Test func a_second_sign_in_again_while_one_runs_does_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let handle = BlockingSignIn()
        let h = FakeHandoverClient(status: .success(try unreadable(registry: "https://dev.scenery.dev")))
        h.signInHandle = { handle }
        let (m, _) = try await started(folder, h)
        let run = Task { await m.signInAgain() }
        await waitUntil { m.signInAgainRunning }
        await m.signInAgain()
        #expect(h.calls.filter { $0 == .signIn }.count == 1 && h.signInRegistries.count == 1)
        m.cancelSignInAgain()
        await run.value
        #expect(handle.cancelCount == 1)
    }

    @Test func cancel_does_nothing_when_no_sign_in_runs() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await started(folder, FakeHandoverClient(status: .success(try unreadable(registry: "https://dev.scenery.dev"))))
        m.cancelSignInAgain()
        #expect(!m.signInAgainRunning && m.runnerMessage == nil)
    }

    @Test func a_sign_in_that_exits_0_but_is_still_unreadable_claims_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // The status keeps saying the sign-in cannot be read.
        let h = FakeHandoverClient(status: .success(try unreadable(registry: "https://dev.scenery.dev")))
        let (m, _) = try await started(folder, h)
        await m.signInAgain()
        #expect(h.signInRegistries.count == 1)
        #expect(m.runnerMessage == nil)
        #expect(m.status?.signIn == .unreadable)
        // The sign-in notice still shows, and the button is offered again.
        #expect(m.signInNotice != nil)
        #expect(m.runnerSection?.signInAgainVisible == true)
        #expect(!m.isBusy && !m.signInAgainRunning)
    }

    // MARK: Refusals are free-mode neutral

    @Test func a_refused_enable_keeps_the_sync_line_in_free_mode_and_the_runners_words_on_teams() throws {
        let json = #"{"schema":1,"command":"enable","presence":"full_runner","results":[{"id":"skill:shared:x","result":"refused","message":"IT removed it","candidates":[]}]}"#
        let r = LocalCommandResult(report: try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8)), exitCode: 2)
        let free = ActionSummarizer.summarize(r)
        #expect(free.fullRunnerRefused && free.notices.isEmpty)
        let teams = ActionSummarizer.summarize(r, teamsMode: true)
        #expect(!teams.fullRunnerRefused && teams.notices == [ItemNotice(id: "skill:shared:x", text: "IT removed it")])
    }

    @Test func opens_in_browser_hint_is_pinned() {
        #expect(Copy.text(.opensInBrowser) == "Opens in your browser")
        #expect(Copy.text(.runnerSignInAgainNoServer) == "Scenery can't read which server this Mac signs in to, so it can't sign in again. Refresh to try again.")
    }
}
