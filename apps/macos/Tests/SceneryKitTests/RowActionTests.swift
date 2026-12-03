import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct RowActionTests {
    private func model(_ runner: RunnerClient, _ folder: AppFolder) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder))
    }

    private func scanned(_ fake: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = model(fake, folder)
        m.start()
        await m.scan()
        return m
    }

    private func fake(local: String) throws -> FakeRunnerClient {
        try FakeRunnerClient(inventory: "inventory-managed.json", local: local)
    }

    @Test func turn_off_skill_calls_disable() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOff, on: ["skill:shared:pdf-tools"])
        #expect(f.calls.contains(.disable(["skill:shared:pdf-tools"])))
    }

    @Test func turn_on_plugin_calls_enable() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-disabled.json", local: "local-enable.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOn, on: ["plugin:claude-code:acme-toolkit@acme"])
        #expect(f.calls.contains(.enable(["plugin:claude-code:acme-toolkit@acme"])))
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
        #expect(f.calls.filter { if case .disable = $0 { return true } else { return false } }
            == [.disable(ids)])
    }

    @Test func every_action_rescans() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let f = try fake(local: "local-disable.json")
        let m = await scanned(f, folder)
        await m.perform(.turnOff, on: ["skill:shared:pdf-tools"])
        #expect(f.calls == [.inventory, .disable(["skill:shared:pdf-tools"]), .inventory])
        // A thrown error also rescans.
        f.localResult = .failure(.timedOut(command: "disable"))
        await m.perform(.turnOff, on: ["skill:shared:notes"])
        #expect(f.calls.suffix(2) == [.disable(["skill:shared:notes"]), .inventory])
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
        #expect(m.upgradePrompt == nil)
        for action in [RowAction.turnOff, .turnOn, .remove, .manage] {
            await m.perform(action, on: [mcp])
            #expect(m.upgradePrompt == .mcp(name: "github"))
            m.dismissUpgrade()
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
            "skill:shared:notes", "mcp:claude-code:github",
            "plugin:claude-code:github@claude-plugins-official", "skill:shared:gone"])
        #expect(f.calls.contains(.disable(["skill:shared:notes"])))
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
        let m = await scanned(f, folder)
        let slow = SlowDisable(f)
        let busy = model(slow, folder)
        busy.start()
        await busy.scan()
        let first = Task { await busy.perform(.turnOff, on: ["skill:shared:notes"]) }
        while !slow.started { await Task.yield() }
        await busy.perform(.turnOff, on: ["skill:shared:fetcher"])
        slow.resume()
        await first.value
        #expect(f.calls.filter { if case .disable = $0 { return true } else { return false } }
            == [.disable(["skill:shared:notes"])])
        _ = m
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
