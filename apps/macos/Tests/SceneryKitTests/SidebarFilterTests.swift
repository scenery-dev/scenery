import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct SidebarFilterTests {
    private let inventory = Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-01T00:00:00Z", items: [
        makeItem(kind: .skill, client: "claude-code", name: "b-skill"),
        makeItem(kind: .skill, client: "cursor", name: "a-skill"),
        makeItem(kind: .plugin, client: "claude-code", name: "plug"),
        makeItem(kind: .mcp, client: "claude-code", name: "srv"),
        makeItem(kind: .mcp, client: "shared", name: "srv2"),
    ])

    @Test func counts_per_category() {
        let c = ResultsSections.categoryCounts(inventory)
        #expect(c[.all] == 5)
        #expect(c[.skills] == 2)
        #expect(c[.plugins] == 1)
        #expect(c[.mcp] == 2)
    }

    @Test func all_equals_todays_sections() {
        // Under a runner the app cannot manage with, nothing here is hidden.
        let today = ResultsSections.rows(inventory, managementAllowed: false)
        let all = ResultsSections.rows(inventory, category: .all, managementAllowed: false)
        #expect(all == today)
        // Free mode lists the skills not added yet too.
        #expect(ResultsSections.rows(inventory, category: .all, managementAllowed: true).map(\.name)
                == ["a-skill", "b-skill", "plug", "srv", "srv2"])
    }

    @Test func filter_lists_one_flat_name_ordered_list() {
        let mcp = ResultsSections.rows(inventory, category: .mcp, managementAllowed: true)
        #expect(mcp.map(\.id) == ["mcp:claude-code:srv", "mcp:shared:srv2"])
        let skills = ResultsSections.rows(inventory, category: .skills, managementAllowed: false)
        #expect(skills.map(\.id) == ["skill:cursor:a-skill", "skill:claude-code:b-skill"])
    }

    @Test func empty_category_yields_no_sections() {
        let only = Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "x",
                             items: [makeItem(kind: .skill, name: "s")])
        #expect(ResultsSections.rows(only, category: .plugins, managementAllowed: true).isEmpty)
        #expect(ResultsSections.categoryCounts(only)[.plugins] == 0)
    }

    @Test func selection_starts_on_all_and_is_not_saved() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder), presentations: steadyCoordinator())
        await m.start()
        try FileManager.default.createDirectory(at: folder.url, withIntermediateDirectories: true)
        #expect(m.sidebarSelection == .all)
        m.sidebarSelection = .skills
        let before = try FileManager.default.contentsOfDirectory(atPath: folder.url.path).sorted()
        let again = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                             appState: AppStateStore(folder: folder), presentations: steadyCoordinator())
        await again.start()
        #expect(again.sidebarSelection == .all)
        #expect(try FileManager.default.contentsOfDirectory(atPath: folder.url.path).sorted() == before)
    }

    @Test func filtering_narrows_the_manageable_list() {
        let all = manageableIDs(inventory)
        let skills = manageableIDs(ResultsSections.filtered(inventory, by: .skills))
        let plugins = manageableIDs(ResultsSections.filtered(inventory, by: .plugins))
        // Only skills can be managed here: under Plugins or MCP Servers nothing is on screen to manage.
        #expect(skills == all)
        #expect(plugins.isEmpty)
        #expect(manageableIDs(ResultsSections.filtered(inventory, by: .mcp)).isEmpty)
    }

    /// The sidebar only filters the table: Manage all (the test helper) sends every manageable item under any filter.
    @Test func manage_all_ignores_the_sidebar_filter() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        let inv = try #require(m.saved?.snapshot.inventory)
        let all = manageableIDs(inv)
        #expect(!all.isEmpty)

        func sentIds() -> [String]? {
            guard case .manage(_, let selection, _)? = fake.calls.last(where: {
                if case .manage = $0 { return true } else { return false }
            }), case .ids(let ids) = selection else { return nil }
            return ids
        }
        var perFilter: [[String]] = []
        for category in [SidebarCategory.all, .skills, .plugins, .mcp] {
            m.sidebarSelection = category
            await m.manageAll()
            perFilter.append(sentIds() ?? [])
        }
        #expect(perFilter.allSatisfy { $0 == all })
    }
}

private func manageableIDs(_ inventory: Inventory) -> [String] {
    ResultsSections.rows(inventory, managementAllowed: true)
        .filter { $0.actions.contains(.manage) }.flatMap(\.ids)
}
