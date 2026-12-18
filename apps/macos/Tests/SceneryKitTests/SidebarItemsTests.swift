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
            .category(.all), .category(.needsYou), .category(.skills), .category(.mcp), .category(.plugins),
            .separator, .category(.archive),
            .sectionHeader("Marketplace"), .repository(id: repoID), .addRepository,
        ])
    }

    @Test func teams() throws {
        let items = SidebarItems.items(teamsMode: true, marketplaceVisible: true, repositories: try sources())
        #expect(items == [
            .category(.all), .category(.needsYou), .category(.skills), .category(.mcp), .category(.plugins),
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

    @Test func actionNeededZeroHasNoCount() throws {
        let counts: [SidebarCategory: Int] = [.all: 13, .skills: 7]
        func count(_ item: SidebarItem, needs: Int) -> Int? {
            SidebarItems.count(item, categoryCounts: counts, needsYouCount: needs, repositories: [])
        }
        #expect(count(.category(.needsYou), needs: 0) == nil)
        #expect(count(.category(.needsYou), needs: 3) == 3)
        #expect(count(.category(.all), needs: 3) == 13)
        #expect(count(.category(.plugins), needs: 3) == 0)
        #expect(count(.category(.archive), needs: 3) == nil)
        #expect(count(.addRepository, needs: 3) == nil)
        let repos = try sources()
        #expect(SidebarItems.count(.repository(id: repoID), categoryCounts: counts, needsYouCount: 0, repositories: repos)
            == CatalogPresenter.rows(repos[0]).count)
    }
}
