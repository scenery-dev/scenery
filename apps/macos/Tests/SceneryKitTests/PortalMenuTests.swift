import Foundation
import Testing
@testable import SceneryKit

/// The toolbar's Portal menu and search (Teams and free), and the pure name filter behind the search.
@MainActor
struct PortalMenuTests {
    private func model(teams: Bool, folder: AppFolder, opened: OpenedURLs? = nil) async throws -> AppModel {
        _ = try ScanStore(folder: folder).save(try TeamsMarks.snapshot())
        let status = teams ? "status-user-agent-signed-in.json" : "status-free-mode.json"
        let h = FakeHandoverClient(status: .success(try Fixtures.status(status)))
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder), handover: h,
                         presentations: steadyCoordinator(), urlOpener: { opened?.urls.append($0) })
        await m.start()
        return m
    }

    @MainActor final class OpenedURLs { var urls: [URL] = [] }

    @Test func teamsToolbar() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: true, folder: folder)
        #expect(m.isTeamsMode)
        for page in [SidebarCategory.all, .skills, .plugins, .mcp] {
            m.sidebarSelection = page
            #expect(m.toolbarActions == [.refresh, .portalMenu], "\(page)")
        }
        #expect(m.portalMenuAvailable)
        // Every Teams page of the main window has the Portal menu: Action needed, Archive and a tool's page too.
        m.sidebarSelection = .needsYou
        #expect(m.toolbarActions == [.refresh, .portalMenu])
        m.sidebarSelection = .archive
        #expect(m.toolbarActions == [.refresh, .portalMenu])
        m.sidebarSelection = .all
        m.showDetail("skill:shared:db-admin")
        #expect(m.toolbarActions == [.refresh, .portalMenu])
        #expect(m.portalMenuAvailable)
    }

    @Test func freeToolbar() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: false, folder: folder)
        #expect(!m.isTeamsMode)
        #expect(m.toolbarActions == [.refresh])
        #expect(!m.portalMenuAvailable)
    }

    @Test func portalItems() {
        #expect(PortalMenu.title == "Portal")
        #expect(PortalMenu.items.map(\.title) == ["Open My tools", "Share a tool\u{2026}", "Request an MCP server\u{2026}"])
        #expect(PortalMenu.items.allSatisfy { $0.symbol == "arrow.up.right" })
        #expect(PortalMenu.items.map(\.page) == [.mySkills, .shareSkills, .requestMcp])
    }

    @Test func statusIsNoLongerAToolbarAction() {
        #expect(ToolbarAction.allCases == [.refresh, .portalMenu, .refreshRepository, .repositoryMenu])
    }

    // MARK: Search

    @Test func searchFiltersByName() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: true, folder: folder)
        let rows = m.listedRows
        #expect(ResultsSections.filter(rows, query: "").count == rows.count)
        #expect(ResultsSections.filter(rows, query: "  ").count == rows.count)
        #expect(ResultsSections.filter(rows, query: "DB-ad").map(\.name) == ["db-admin"])
        #expect(ResultsSections.filter(rows, query: " notes ").map(\.name).allSatisfy { $0.contains("notes") })
        #expect(ResultsSections.filter(rows, query: "no such tool").isEmpty)
        // Order is the rows' own.
        let all = ResultsSections.filter(rows, query: "e").map(\.name)
        #expect(all == rows.map(\.name).filter { $0.lowercased().contains("e") })
    }

    @Test func theQueryFiltersEveryTablePageAndAEmptyResultNamesTheQuery() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: true, folder: folder)
        m.setSearchQuery("db-adm")
        #expect(m.listedRows.map(\.name) == ["db-admin"])
        #expect(m.shownListRows.map(\.name) == ["db-admin"])
        m.sidebarSelection = .needsYou
        #expect(m.searchQuery == "", "a new page starts with no query")
        m.setSearchQuery("db-adm")
        #expect(m.shownActionNeededRows.map(\.name) == ["db-admin"])
        #expect(m.actionNeededRows.count == 2, "the sidebar and menu bar number never follow the query")
        m.setSearchQuery("zzz")
        #expect(m.shownActionNeededRows.isEmpty && m.searchActive)
        #expect(m.searchNoMatchLine == "Nothing matches \u{201C}zzz\u{201D}")
        m.sidebarSelection = .archive
        #expect(!m.searchActive)
    }

    /// A selection never acts on rows that are not showing; clearing the query does not bring them back.
    @Test func narrowingTheQueryDropsTheHiddenSelectionAndClearingKeepsItDropped() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: true, folder: folder)
        m.sidebarSelection = .all
        m.selectAllRows()
        #expect(m.selection.count == m.listedRows.count && m.selection.count > 2)
        m.setSearchQuery("db-adm")
        #expect(m.selection == ["skill:shared:db-admin"])
        #expect(m.selectedRows.map(\.name) == ["db-admin"])
        #expect(m.toolMenuEnabled)
        m.setSearchQuery("")
        #expect(m.selection == ["skill:shared:db-admin"], "clearing does not select what was hidden")
        m.setSearchQuery("zzz")
        #expect(m.selection.isEmpty && m.selectedRows.isEmpty)
        #expect(!m.toolMenuEnabled && !m.toolRowsMenuEnabled && !m.toolRemoveEnabled, "nothing showing, nothing to act on")
        m.setSearchQuery("")
        m.selectAllRows()
        m.setSearchQuery("notes")
        m.selectAllRows()
        #expect(Set(m.selectedRows.map(\.name)) == Set(m.listedRows.map(\.name)))
        #expect(m.selection.count == m.listedRows.count, "Select All takes the showing rows only")
    }

    @Test func theSearchFieldIsOnTablePagesOnly() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: true, folder: folder)
        #expect(m.showsSearch)
        m.showDetail("skill:shared:db-admin")
        #expect(!m.showsSearch)
        m.closeDetail()
        #expect(m.showsSearch)
        // The Archive has no table until it lists something: no field.
        m.sidebarSelection = .archive
        #expect(!m.showsSearch)
    }

    @Test func noTableNoSearchFieldAndBackKeepsTheQuery() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(teams: true, folder: folder)
        m.setSearchQuery("db")
        m.showDetail("skill:shared:db-admin")
        #expect(!m.showsSearch)
        m.closeDetail()
        #expect(m.searchQuery == "db" && m.showsSearch, "the query and the field are back")
        // Nothing waits: the empty Action needed page has no field.
        let done = tempFolder(); defer { cleanUp(done) }
        _ = try ScanStore(folder: done).save(try TeamsMarks.snapshot(dropping: ["db-admin", "notes"]))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let n = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: done),
                         appState: AppStateStore(folder: done), handover: h, presentations: steadyCoordinator())
        await n.start()
        n.sidebarSelection = .needsYou
        #expect(n.needsYouCount == 0 && !n.showsSearch)
        n.sidebarSelection = .all
        #expect(n.showsSearch)
    }

    // MARK: Runner text

    @Test func runnerTextIsOneShortMaskedLine() {
        let home = URL(fileURLWithPath: "/Users/ada")
        #expect(RunnerText.detail("first line\nsecond line", home: home) == "first line")
        #expect(RunnerText.detail("\n  \n  real words  \nmore", home: home) == "real words")
        #expect(RunnerText.detail("cannot open /Users/ada/Library/x: denied", home: home) == "cannot open ~/Library/x: denied")
        let long = String(repeating: "a", count: 300)
        let cut = RunnerText.detail(long, home: home)
        #expect(cut?.count == 120 && cut?.hasSuffix("\u{2026}") == true)
        #expect(RunnerText.detail("", home: home) == nil)
        #expect(RunnerText.detail(" \n\t\n", home: home) == nil)
        #expect(RunnerText.detail("/Users/ada", home: home) == "~")
    }
}
