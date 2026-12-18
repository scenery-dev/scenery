import Foundation
import Testing
@testable import SceneryKit

struct SidebarItemsTests {
    private let repoID = "scenery-fixtures/market-demo"

    private func sources() throws -> [MarketSource] { try Fixtures.market("market-add.json").report.sources }

    @Test func freeWithRepo() throws {
        let repos = try sources()
        #expect(repos.map(\.id) == [repoID])
        let items = SidebarItems.items(teamsMode: false, marketplaceVisible: true, repositories: repos)
        #expect(items == [
            .category(.all), .category(.skills), .category(.mcp), .category(.plugins),
            .separator, .category(.archive),
            .sectionHeader("Marketplace"), .repository(id: repoID), .addRepository,
        ])
    }

    @Test func teams() throws {
        let items = SidebarItems.items(teamsMode: true, marketplaceVisible: true, repositories: try sources())
        #expect(items == [
            .category(.all), .category(.skills), .category(.mcp), .category(.plugins),
            .separator, .category(.archive),
        ])
        let hidden = SidebarItems.items(teamsMode: false, marketplaceVisible: false, repositories: try sources())
        #expect(hidden == items)
    }

    @Test func shortName() {
        #expect(SidebarItems.shortRepositoryName(repoID) == "market-demo")
        #expect(SidebarItems.shortRepositoryName("solo") == "solo")
        #expect(SidebarItems.title(.repository(id: repoID)) == "market-demo")
        #expect(SidebarItems.title(.category(.mcp)) == "MCP servers")
        #expect(SidebarItems.title(.addRepository) == "Add repository…")
    }

    @Test func actionNeededIsNotASidebarRow() throws {
        let all = SidebarItems.items(teamsMode: true, marketplaceVisible: true, repositories: try sources())
        #expect(!all.contains(.category(.needsYou)))
        #expect(SidebarItems.item(for: .category(.needsYou)) == nil, "its page highlights no row")
        #expect(SidebarItems.item(for: .category(.all)) == .category(.all))
    }

    @Test func counts() throws {
        let counts: [SidebarCategory: Int] = [.all: 13, .skills: 7]
        func count(_ item: SidebarItem) -> Int? {
            SidebarItems.count(item, categoryCounts: counts, repositories: [])
        }
        #expect(count(.category(.all)) == 13)
        #expect(count(.category(.plugins)) == 0)
        #expect(count(.category(.archive)) == nil)
        #expect(count(.addRepository) == nil)
        let repos = try sources()
        #expect(SidebarItems.count(.repository(id: repoID), categoryCounts: counts, repositories: repos)
            == CatalogPresenter.rows(repos[0]).count)
    }
}
