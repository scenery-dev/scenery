import Foundation
import Testing
@testable import SceneryKit

/// The window's subtitle, and the counts it shares with the sidebar.
@MainActor
struct WindowSubtitleTests {
    /// The fixtures were scanned 2026-12-02T14:02Z; this is two weeks later.
    private let later = RunnerJSON.parseDate("2026-12-02T14:02:00.000000Z")!.addingTimeInterval(14 * 86_400)

    private func freeModel(_ folder: AppFolder, inventory: Inventory? = nil,
                           archive: [(String, String)] = []) async throws -> (AppModel, FakeRunnerClient) {
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let inv = try inventory ?? Fixtures.inventory("inventory-managed.json")
        f.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: Data("{}".utf8)))
        f.archiveResult = .success(LocalArchiveReport(presence: .freeMode, items: archive.map {
            ArchivedTool(id: $0.0, kind: .skill, name: $0.1, removedAt: nil, backup: "~/backup/\($0.1)")
        }))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator(), now: { later })
        await m.start()
        await m.scan()
        return (m, f)
    }

    @Test func allToolsFree() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder, inventory: try ToolStatusTests.freeNeeded())
        m.sidebarSelection = .all
        #expect(m.windowSubtitle == "6 tools, scanned 2 weeks ago")
    }

    @Test func kindRows() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder, inventory: try ToolStatusTests.freeNeeded())
        m.sidebarSelection = .skills
        #expect(m.windowSubtitle == "3 skills, scanned 2 weeks ago")
        m.sidebarSelection = .mcp
        #expect(m.windowSubtitle == "1 MCP server, scanned 2 weeks ago")
        m.sidebarSelection = .plugins
        #expect(m.windowSubtitle == "2 plugins, scanned 2 weeks ago")
    }

    @Test func actionNeededPlural() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder, inventory: try ToolStatusTests.freeNeeded())
        m.sidebarSelection = .needsYou
        #expect(m.needsYouCount == 3)
        #expect(m.windowSubtitle == "3 tools wait on you")
    }

    @Test func actionNeededOne() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // Only the free-needed inventory's turned-off tool waits: the rest of it is fine.
        let full = try Fixtures.inventory("inventory-managed.json")
        let one = Inventory(schema: full.schema, runnerVersion: full.runnerVersion, scannedAt: full.scannedAt,
                            items: full.items.filter { $0.name != "fetcher" }.map { i in
                                guard i.name == "pdf-tools" else { return i }
                                return InventoryItem(id: i.id, kind: i.kind, client: i.client, name: i.name, path: i.path,
                                                     contentHash: i.contentHash, state: .disabled, enabled: i.enabled,
                                                     marketplace: i.marketplace, protected: false, paidOnly: false,
                                                     check: i.check)
                            })
        let (m, _) = try await freeModel(folder, inventory: one)
        m.sidebarSelection = .needsYou
        #expect(m.needsYouCount == 1)
        #expect(m.windowSubtitle == "1 tool waits on you")
    }

    @Test func actionNeededNone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (n, _) = try await freeModel(folder, inventory: Inventory(schema: 1, runnerVersion: "0", scannedAt: "2026-12-02T14:02:00.000000Z", items: []))
        n.sidebarSelection = .needsYou
        #expect(n.windowSubtitle == "Nothing waits on you")
    }

    @Test func archive() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder, archive: [("skill:shared:a", "a")])
        m.sidebarSelection = .archive
        await m.loadArchive()
        #expect(m.windowSubtitle == "1 tool")
        let (n, _) = try await freeModel(folder, archive: [("skill:shared:a", "a"), ("skill:shared:b", "b")])
        n.sidebarSelection = .archive
        await n.loadArchive()
        #expect(n.windowSubtitle == "2 tools")
    }

    @Test func detailHasNone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await freeModel(folder)
        m.showDetail("skill:shared:notes")
        #expect(m.windowSubtitle == "")
    }

    @Test func catalog() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        let report = try Fixtures.market("market-add.json").report
        let store = MarketStore(folder: folder)
        try store.save(report)
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator(), market: try FakeMarketClient(), marketStore: store,
                         now: { later })
        await m.start()
        await m.scan()
        let source = try #require(report.sources.first)
        m.showRepository(source.id)
        let date = try #require(source.fetchedDate)
        let f2 = DateFormatter(); f2.dateStyle = .medium; f2.timeStyle = .short
        #expect(m.windowSubtitle == "\(source.items.count) tools, commit \(source.commit.prefix(7)), downloaded \(f2.string(from: date))")
    }

    @Test func countsFollowRemoveAndUndo() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fetcher = "skill:shared:fetcher"
        let (m, f) = try await freeModel(folder, archive: [(fetcher, "fetcher")])
        let full = try Fixtures.inventory("inventory-managed.json")
        f.localResult = .success(LocalCommandResult(report: LocalReport(
            schema: 1, command: "remove", presence: .freeMode,
            results: [LocalItemResult(id: fetcher, result: .removed, message: "Removed.", candidates: [])],
            setAside: nil), exitCode: 0))
        f.onRemove = {
            f.inventoryResult = .success(InventorySnapshot(
                inventory: Inventory(schema: full.schema, runnerVersion: full.runnerVersion, scannedAt: full.scannedAt,
                                     items: full.items.filter { $0.id != fetcher }), raw: Data("{}".utf8)))
        }
        f.onRestoreOne = {
            f.inventoryResult = .success(InventorySnapshot(inventory: full, raw: Data("{}".utf8)))
        }
        f.restoreOneResult = .success(LocalCommandResult(report: LocalReport(
            schema: 1, command: "restore-one", presence: .freeMode,
            results: [LocalItemResult(id: fetcher, result: .restored, message: "Added back.", candidates: [])],
            setAside: nil), exitCode: 0))
        m.sidebarSelection = .all
        let before = m.windowSubtitle
        let countBefore = m.categoryCounts[.all]
        // fetcher fails the check, so it waits in Action needed until it is removed.
        let waitingBefore = m.needsYouCount
        #expect(m.actionNeededRows.contains { $0.ids.contains(fetcher) })
        #expect(before == "6 tools, scanned 2 weeks ago")
        await m.requestRemove([fetcher])
        let removedRow = try #require(m.removedRows.first)
        #expect(ToolStatus.removed == StatusWord(word: "Removed", tone: .idle))
        #expect(removedRow.status == ToolStatus.removed)
        #expect(m.categoryCounts[.all] == countBefore)
        #expect(m.windowSubtitle == before)
        #expect(m.displayCounts?.skills == 3)
        #expect(!m.actionNeededRows.contains { $0.ids.contains(fetcher) })
        #expect(m.needsYouCount == waitingBefore - 1)
        await m.undoRemove(removedRow.id)
        #expect(m.removedRows.isEmpty)
        #expect(m.categoryCounts[.all] == countBefore)
        #expect(m.windowSubtitle == before)
        #expect(m.displayCounts?.skills == 3)
        #expect(m.needsYouCount == waitingBefore)
    }

    // MARK: Teams

    private func teamsModel(_ folder: AppFolder) async throws -> AppModel {
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: try FakeRunnerClient(inventory: "inventory-teams.json"),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(), now: { later })
        await m.start()
        m.selectSidebar(.category(.all))
        return m
    }

    @Test func teamsWithASyncTime() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await teamsModel(folder)
        #expect(m.isTeamsMode)
        m.setLastSync(later.addingTimeInterval(-3 * 3_600))
        let count = try #require(m.categoryCounts[.all])
        #expect(m.windowSubtitle == "\(count) tools, synced 3 hours ago")
    }

    @Test func teamsWithoutASyncTimeIsTheCountAlone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await teamsModel(folder)
        let count = try #require(m.categoryCounts[.all])
        // The scan's time is never passed off as a sync time.
        #expect(m.windowSubtitle == "\(count) tools")
    }
}
