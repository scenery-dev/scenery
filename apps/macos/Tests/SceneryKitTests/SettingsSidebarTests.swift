import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"

@MainActor
struct SettingsSidebarTests {
    private func model(handover: HandoverClient? = nil, market: Bool = true, home: URL? = nil,
                       folder: AppFolder) async throws -> AppModel {
        let file = "inventory-market.json"
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
        try MarketStore(folder: folder).save(try Fixtures.market("market-add.json").report)
        let m = AppModel(runner: ScriptedRunner([try Fixtures.inventory(file)]),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: handover, home: home ?? folder.url, presentations: steadyCoordinator(),
                         market: market ? try FakeMarketClient() : nil, marketStore: MarketStore(folder: folder))
        await m.start()
        return m
    }

    private var someItem: String { "skill:claude-code:fetcher" }

    // MARK: Sidebar clicks

    @Test func click_on_the_selected_row_leaves_a_detail_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        m.selectSidebar(.category(.skills))
        let id = try #require(m.saved?.snapshot.inventory.items.first { $0.kind == .skill }?.id)
        m.showDetail(id)
        #expect(m.detailPageShowing)
        m.selectSidebar(.category(.skills))  // the row that is already highlighted
        #expect(!m.detailPageShowing && m.sidebarSelection == .skills)
        #expect(m.sidebarTarget == .category(.skills))
    }

    @Test func repository_to_category_and_back() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        m.selectSidebar(.repository(repo))
        #expect(m.marketSourceID == repo && m.sidebarTarget == .repository(repo))
        m.showCatalogDetail("market:\(repo):skill:skills/fetcher")
        #expect(m.catalogDetailShowing)
        m.selectSidebar(.repository(repo))  // already highlighted: back to the catalog table
        #expect(m.marketSourceID == repo && m.catalogDetailItemID == nil)
        m.selectSidebar(.category(.mcp))
        #expect(m.marketSourceID == nil && m.sidebarTarget == .category(.mcp))
        m.selectSidebar(.repository(repo))
        #expect(m.marketSourceID == repo)
    }

    @Test func unknown_repository_is_ignored() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        m.selectSidebar(.repository("nobody/nothing"))
        #expect(m.marketSourceID == nil)
        #expect(m.sidebarTarget == .category(.all))
    }

    @Test func settings_open_their_own_window_and_leave_the_page_alone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        var opened = 0
        m.onOpenSettings = { opened += 1 }
        m.selectSidebar(.category(.skills))
        m.showDetail(try #require(m.saved?.snapshot.inventory.items.first { $0.kind == .skill }?.id))
        #expect(m.canOpenSettings)
        m.openSettings()
        #expect(opened == 1)
        // The main window's page is untouched: Settings is a window, not a page.
        #expect(m.detailPageShowing && m.sidebarTarget == .category(.skills))
        m.openSettings()
        #expect(opened == 2, "every Settings… asks the shell, which brings the one window to the front")
    }

    @Test func clicks_follow_the_route() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(handover: FakeHandoverClient(status: .success(makeStatus())), folder: folder)
        m.openEnable()
        #expect(m.route == .enableSync)
        m.selectSidebar(.category(.skills))  // that screen has its own Close; the sidebar is hidden there
        #expect(m.route == .enableSync)
        m.closeEnable()
        m.showStatus()
        #expect(m.route == .status)
        m.selectSidebar(.category(.plugins))  // leaving Status is safe
        #expect(m.route == .results && m.sidebarSelection == .plugins)
    }

    @Test func nothing_selectable_without_a_saved_scan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = AppModel(runner: ScriptedRunner([try Fixtures.inventory("inventory-market.json")]),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        m.selectSidebar(.category(.skills))
        #expect(m.sidebarTarget == .category(.all))
        // Settings is app-level: it opens whatever the main window shows, once the launch has finished.
        #expect(m.canOpenSettings)
    }

    // MARK: Message and backups

    @Test func setup_message_words() {
        #expect(SetupSummary.message(managed: 12, withFindings: 0, needsChoice: 0)
            == "Scenery now manages 12 skills. The originals are backed up.")
        #expect(SetupSummary.message(managed: 1, withFindings: 0, needsChoice: 0)
            == "Scenery now manages 1 skill. The original is backed up.")
        #expect(SetupSummary.message(managed: 3, withFindings: 2, needsChoice: 1)
            == "Scenery now manages 3 skills. The originals are backed up. 2 have findings. 1 needs your choice.")
        #expect(SetupSummary.message(managed: 0, withFindings: 1, needsChoice: 2)
            == "Scenery checked this Mac. 1 has findings. 2 need your choice.")
        #expect(SetupSummary.message(managed: 0, withFindings: 0, needsChoice: 0) == "Scenery is not managing any skills yet.")
    }

    @Test func settings_message_comes_from_the_saved_scan_not_the_notice() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        #expect(m.adoptionNotice == nil)
        let expected = SetupSummary.message(try #require(m.saved).snapshot.inventory)
        #expect(m.setupMessage == expected)
        m.dismissAdoptionReport()
        #expect(m.setupMessage == expected)
    }

    @Test func backup_folder_falls_back_to_the_known_folder_and_creates_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let home = folder.url.deletingLastPathComponent().appendingPathComponent("home-\(UUID().uuidString)")
        let m = try await model(home: home, folder: folder)
        #expect(m.backupFolderPath == nil && m.backupFolderURL == nil)
        #expect(!FileManager.default.fileExists(atPath: home.path))
        let real = home.appendingPathComponent(String(BackupLocation.defaultFolder.dropFirst(2)))
        try FileManager.default.createDirectory(at: real, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: home) }
        #expect(m.backupFolderPath == BackupLocation.defaultFolder)
        #expect(m.backupFolderURL?.path == real.path)
    }

    // MARK: Item page note

    @Test func detail_note_says_what_scenery_did() {
        let bad = [makeFinding("runs a dangerous command", severity: .critical)]
        let managed = makeItem(client: "shared", name: "a", state: .managed)
        #expect(DetailPresenter.make(managed, managementAllowed: true).sceneryNote == Copy.text(.detailNoteManaged))
        let off = makeItem(client: "shared", name: "b", state: .disabled, status: .findings, worst: .critical, findings: bad)
        // Turned off earlier with a finding: the state says so ("Turned off earlier"); the note says it is managed.
        #expect(DetailPresenter.make(off, managementAllowed: true).stateWords == Copy.text(.detailStateTurnedOffEarlier))
        let waiting = makeItem(name: "c", state: .unmanaged)
        #expect(DetailPresenter.make(waiting, managementAllowed: true).sceneryNote == Copy.text(.detailNoteNeedsChoice))
        let mcp = makeItem(kind: .mcp, name: "gh")
        #expect(DetailPresenter.make(mcp, managementAllowed: true).sceneryNote == nil)
        // Turned off by the user, nothing failed: nothing to explain.
        let quiet = makeItem(client: "shared", name: "d", state: .disabled)
        #expect(DetailPresenter.make(quiet, managementAllowed: true).sceneryNote == nil)
    }

    @Test func teams_lock_text() {
        #expect(Copy.text(.teamsLockHelp) == "A Scenery Teams and Enterprise feature. Contact us for details.")
        // The row still carries the label for the context menu and the upgrade action.
        let r = RowPresenter.make(makeItem(kind: .mcp, name: "gh"), managementAllowed: true)
        #expect(r.actions == [.teamsFeature])
    }
}
