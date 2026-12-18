import Foundation
import Testing
@testable import SceneryKit

/// Teams mode keeps the list current without a timer: one rescan once the first status is known, and one on
/// the runner's change notification while a window shows and nothing else runs. Free mode rescans by itself only at launch.
@MainActor
struct TeamsRescanTests {
    final class Window: @unchecked Sendable { var visible = true }

    private func saveScan(_ folder: AppFolder) throws {
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
    }

    private func teams(_ folder: AppFolder, _ f: FakeRunnerClient) async throws -> AppModel {
        try saveScan(folder)
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        return m
    }

    private func runner() throws -> FakeRunnerClient {
        try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
    }

    private func scans(_ f: FakeRunnerClient) -> Int { f.calls.filter { $0 == .inventory }.count }

    @Test func teams_mode_rescans_at_launch() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try runner()
        let m = try await teams(folder, f)
        #expect(m.isTeamsMode)
        let route = m.route
        #expect(scans(f) == 0, "launching itself reads only the saved scan")
        let rescan = TeamsRescan(app: m, windowVisible: { false })
        rescan.launchStatusKnown()
        await rescan.settle()
        #expect(scans(f) == 1)
        #expect(m.route == route)
        // Once per launch.
        rescan.launchStatusKnown()
        await rescan.settle()
        #expect(scans(f) == 1)
    }

    /// No saved scan: the launch's first scan runs on its own (start() does not wait for it), and the launch's
    /// rescan is then skipped, so the inventory is read once.
    @Test func the_first_scan_does_not_hold_up_start_and_is_not_read_twice() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try runner()
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        #expect(m.route == .results && !m.isStarting && m.launchScanStarted)
        #expect(scans(f) == 0, "start() returned before the scan ran")
        let rescan = TeamsRescan(app: m, windowVisible: { true })
        rescan.launchStatusKnown()
        await rescan.settle()
        await m.launchScanTask?.value
        #expect(scans(f) == 1, "one read at launch, not two")
        #expect(m.saved != nil)
    }

    /// A list saved by an older build never stays: free mode reads the inventory once at launch, and manages
    /// nothing. A runner change starts nothing in free mode.
    @Test func free_mode_rescans_once_at_launch_and_manages_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient()
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-unmanaged.json"), raw: try Fixtures.data("inventory-unmanaged.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder))
        await m.start()
        #expect(!m.isTeamsMode)
        #expect(m.route == .results)
        let raw = try Fixtures.data("inventory-unmanaged.json")
        var object = try #require(try JSONSerialization.jsonObject(with: raw) as? [String: Any])
        object["scanned_at"] = "2030-01-01T00:00:00Z"
        let newer = try JSONSerialization.data(withJSONObject: object)
        f.inventoryResult = .success(InventorySnapshot(
            inventory: try RunnerJSON.decoder().decode(Inventory.self, from: newer), raw: newer))
        let rescan = TeamsRescan(app: m, windowVisible: { true })
        rescan.launchStatusKnown()
        rescan.runnerChanged()
        await rescan.settle()
        #expect(f.calls == [.inventory])
        #expect(m.saved?.snapshot.inventory.scannedAt == "2030-01-01T00:00:00Z")
        #expect(m.route == .results)
        rescan.launchStatusKnown()
        rescan.runnerChanged()
        await rescan.settle()
        #expect(f.calls == [.inventory])
    }

    /// Welcome (no saved scan): launching reads nothing.
    @Test func free_mode_with_no_saved_scan_reads_nothing_at_launch() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient()
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder))
        await m.start()
        let rescan = TeamsRescan(app: m, windowVisible: { true })
        rescan.launchStatusKnown()
        await rescan.settle()
        #expect(f.calls.isEmpty)
    }

    @Test func a_runner_change_rescans_when_the_window_is_visible_and_idle() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try runner()
        let m = try await teams(folder, f)
        let rescan = TeamsRescan(app: m, windowVisible: { true })
        // What the user is looking at stays: the detail page of a tool still in the scan.
        m.showDetail("skill:shared:mine")
        let route = m.route
        rescan.runnerChanged()
        await rescan.settle()
        #expect(scans(f) == 1)
        #expect(m.route == route)
        #expect(m.detailItemID == "skill:shared:mine")
        // A sheet up: nothing runs under it.
        m.requestChooseCopy(["skill:claude-code:notes", "skill:shared:notes"])
        #expect(m.presentationActive)
        rescan.runnerChanged()
        await rescan.settle()
        #expect(scans(f) == 1)
        m.cancelChooseCopy()
        viewReportsDismissed(m.presentations)
        // The open tool is gone from the next scan: back to the list.
        let raw = try Fixtures.data("inventory-teams.json")
        var object = try #require(try JSONSerialization.jsonObject(with: raw) as? [String: Any])
        object["items"] = (object["items"] as? [[String: Any]])?.filter { $0["id"] as? String != "skill:shared:mine" }
        let without = try JSONSerialization.data(withJSONObject: object)
        f.inventoryResult = .success(InventorySnapshot(
            inventory: try RunnerJSON.decoder().decode(Inventory.self, from: without), raw: without))
        rescan.runnerChanged()
        await rescan.settle()
        #expect(scans(f) == 2)
        #expect(m.detailItemID == nil)
        #expect(m.route == route)
    }

    @Test func a_runner_change_while_busy_is_coalesced() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try runner()
        let m = try await teams(folder, f)
        let rescan = TeamsRescan(app: m, windowVisible: { true })
        // Three notifications while a rescan runs: one more rescan after it, not three.
        f.onInventory = {
            rescan.runnerChanged()
            rescan.runnerChanged()
            rescan.runnerChanged()
        }
        rescan.runnerChanged()
        await rescan.settle()
        #expect(scans(f) == 2)
        // While the app runs something else (the user's own scan), a notification starts nothing of its own.
        f.onInventory = { rescan.runnerChanged() }
        await m.scan()
        await rescan.settle()
        #expect(scans(f) == 3)
    }

    /// An automatic rescan never disables the controls, and a user action started during it runs at once; the
    /// automatic result is then dropped (the user's action reads the runner itself).
    @Test func a_quiet_rescan_never_blocks_the_user() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try runner()
        let m = try await teams(folder, f)
        m.route = .results
        let before = try #require(m.saved?.snapshot.inventory.scannedAt)
        final class Seen { var busy: Bool?; var canScan: Bool? }
        let seen = Seen()
        f.onInventory = {
            seen.busy = m.isBusy
            seen.canScan = m.canScanAgain
            // The user starts something while the automatic read runs.
            m.isBusy = true
        }
        let raw = try Fixtures.data("inventory-teams.json")
        var object = try #require(try JSONSerialization.jsonObject(with: raw) as? [String: Any])
        object["scanned_at"] = "2030-01-01T00:00:00Z"
        let newer = try JSONSerialization.data(withJSONObject: object)
        f.inventoryResult = .success(InventorySnapshot(
            inventory: try RunnerJSON.decoder().decode(Inventory.self, from: newer), raw: newer))
        await m.quietRescan()
        #expect(seen.busy == false, "controls stay enabled during an automatic rescan")
        #expect(seen.canScan == true, "Refresh stays available")
        #expect(m.saved?.snapshot.inventory.scannedAt == before, "the user's action wins")
        m.isBusy = false
        // With nothing started meanwhile, the automatic result is shown.
        await m.quietRescan()
        #expect(m.saved?.snapshot.inventory.scannedAt == "2030-01-01T00:00:00Z")
    }

    @Test func a_runner_change_with_no_window_does_not_rescan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try runner()
        let m = try await teams(folder, f)
        let window = Window()
        window.visible = false
        let rescan = TeamsRescan(app: m, windowVisible: { window.visible })
        rescan.runnerChanged()
        await rescan.settle()
        #expect(scans(f) == 0)
        window.visible = true
        rescan.runnerChanged()
        await rescan.settle()
        #expect(scans(f) == 1)
    }
}
