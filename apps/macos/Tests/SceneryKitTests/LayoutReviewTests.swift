import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"

/// The Apple-HIG layout review: confirmation buttons in Mac order with their roles, the Settings window, the
/// window title and toolbar per section, kind labels, the catalog's marks, and launching still doing nothing.
@MainActor
struct LayoutReviewTests {
    private func model(handover: HandoverClient? = nil, runner: ScriptedRunner? = nil,
                       folder: AppFolder) async throws -> AppModel {
        let file = "inventory-market.json"
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
        try MarketStore(folder: folder).save(try Fixtures.market("market-add.json").report)
        let fallback = ScriptedRunner([try Fixtures.inventory(file)])
        let m = AppModel(runner: runner ?? fallback,
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: handover, home: folder.url, presentations: steadyCoordinator(),
                         market: try FakeMarketClient(), marketStore: MarketStore(folder: folder))
        await m.start()
        return m
    }

    // MARK: Confirmation sheets

    /// Cancel first (leading, the cancel role), the confirm last (trailing); a destructive confirm is never
    /// the Return default, a routine one is.
    private func expectMacOrder(_ c: SceneryKit.Confirmation, destructive: Bool, _ comment: Comment) {
        let buttons = c.buttons
        #expect(buttons.count == 2, comment)
        #expect(buttons.first?.role == .cancel && buttons.first?.choice == .cancel, comment)
        #expect(buttons.last?.choice == .confirm, comment)
        #expect(c.choice(for: .escape) == .cancel, comment)
        if destructive {
            #expect(buttons.last?.role == .destructive, comment)
            #expect(buttons.last?.isDefault == false, comment)
            #expect(c.choice(for: .returnKey) == .cancel, comment)
        } else {
            #expect(buttons.last?.role == .confirm, comment)
        }
        #expect(buttons.filter(\.isDefault).count == 1, comment)
    }

    @Test func every_confirmation_has_mac_button_order_and_roles() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        let destructive: [(Presentation, String)] = [
            (.removeConfirm(["skill:shared:fetcher"]), "remove one"),
            (.removeConfirm(["skill:shared:fetcher", "skill:shared:proofread"]), "remove many"),
            (.restoreConfirm, "restore"), (.statusRestoreConfirm, "full restore"),
            (.signOutConfirm, "sign out"), (.removeRepositoryConfirm(repo), "remove repository"),
        ]
        for (p, name) in destructive {
            let c = try #require(m.confirmation(for: p), "\(name)")
            expectMacOrder(c, destructive: true, "\(name)")
        }
        let restart = try #require(m.confirmation(for: .restartRunnerConfirm))
        expectMacOrder(restart, destructive: false, "restart")
        #expect(restart.buttons.last?.isDefault == true, "a routine confirm is the Return default")
        #expect(restart.choice(for: .returnKey) == .confirm)
    }

    @Test func confirmation_titles_name_the_thing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        let one = try #require(m.confirmation(for: .removeConfirm(["skill:shared:fetcher"])))
        #expect(one.title == "Remove fetcher?")
        #expect(one.message == "It disappears from every AI client. You can install it again from the Marketplace."
            || one.message == "It disappears from every AI client. It goes to the Archive, where you can add it back.")
        #expect(!one.message.contains("Remove fetcher?"), "the message does not repeat the title")
        let many = try #require(m.confirmation(for: .removeConfirm(["skill:shared:fetcher", "skill:shared:proofread"])))
        #expect(many.title == "Remove 2 tools?")
        #expect(m.confirmation(for: .removeRepositoryConfirm(repo))?.title == "Remove \(repo)?")
        #expect(m.confirmation(for: .restoreConfirm)?.title == "Restore original setup?")
        #expect(Copy.format(.removeTitleOneTeams, "github") == "Remove github from this Mac?")
        #expect(Copy.format(.removeTitleManyTeams, 3) == "Remove 3 tools from this Mac?")
    }

    @Test func buttons_that_ask_first_end_with_an_ellipsis() {
        for key: CopyKey in [.removeEllipsis, .chooseCopy, .actionChooseCopy, .restoreButton, .runnerRestart,
                             .runnerSignOut, .requestDemo, .getReport, .openSettings, .addRepository,
                             .removeRepositoryMenu, .useCopy, .manageEllipsis, .turnOnEllipsis,
                             .removeDuplicateEllipsis, .catalogUpdateEllipsis, .catalogUninstallEllipsis] {
            #expect(Copy.text(key).hasSuffix("\u{2026}"), "\(key)")
        }
        #expect(Copy.format(.bulkTitle, Copy.text(.remove), 2) == "Remove (2)\u{2026}")
        #expect(Copy.format(.catalogInstallManyAsk, 2) == "Install (2)\u{2026}")
        // The sheets' confirm buttons are named after the action, with no ellipsis; Undo and Install run at once.
        for key: CopyKey in [.removeDuplicate, .manage, .enable, .catalogUpdate, .catalogUninstall, .undo,
                             .catalogInstall, .archiveAddBack] {
            #expect(!Copy.text(key).hasSuffix("\u{2026}"), "\(key)")
        }
    }

    // MARK: Settings window

    @Test func settings_window_is_made_once_and_brought_to_the_front_after() {
        final class Window {}
        var made = 0
        var shows: [Bool] = []
        let slot = SingleWindowSlot<Window>(make: { made += 1; return Window() },
                                            show: { _, first in shows.append(first) })
        slot.open()
        let first = slot.window
        slot.open()
        slot.open()
        #expect(made == 1 && shows == [true, false, false])
        #expect(slot.window === first)
    }

    @Test func restore_is_reachable_from_settings_and_asks_in_that_window() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        #expect(m.settingsRestore == .free)
        // The Settings window is the key window: its confirmation shows there.
        m.settingsWindowChanged(open: true, key: true)
        m.requestSettingsRestore()
        #expect(m.presentations.current?.presentation == .restoreConfirm)
        #expect(m.presentations.current?.window == .settings)
        // Cancel closes it and nothing runs.
        await m.answer(.cancel, to: .restoreConfirm)
        #expect(m.presentations.current == nil)
    }

    @Test func restore_from_settings_brings_the_main_window_forward_for_its_result() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        var mainShown = 0
        m.onShowMainWindow = { mainShown += 1 }
        m.settingsWindowChanged(open: true, key: true)
        m.requestSettingsRestore()
        await m.answer(.confirm, to: .restoreConfirm)
        #expect(mainShown == 1)
        #expect(m.route == .restoreReport || m.route == .welcome || m.error != nil)
    }

    @Test func a_sheet_asked_for_from_the_main_window_stays_there() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        // Settings open but not key: the main window asked.
        m.settingsWindowChanged(open: true, key: false)
        m.requestRestore()
        #expect(m.presentations.current?.window == .main)
        await m.answer(.cancel, to: .restoreConfirm)
        viewReportsDismissed(m.presentations)
        // Settings key, but Remove is never a Settings sheet.
        m.settingsWindowChanged(open: true, key: true)
        await m.requestRemove(["skill:shared:fetcher"])
        #expect(m.presentations.current?.window == .main)
    }

    @Test func settings_restore_follows_the_runner() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let brew = makeStatus(presence: .fullRunner, installKind: .brew, signedIn: true)
        let m = try await model(handover: FakeHandoverClient(status: .success(brew)), folder: folder)
        #expect(m.settingsRestore == .full || m.settingsRestore == .managedByIT)
        #expect(m.settingsRestore != .free, "a full runner never gets the free-mode restore")
    }

    // MARK: Window title and toolbar

    @Test func window_title_is_the_current_sections_name() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        #expect(m.windowTitle == "All tools")
        m.selectSidebar(.category(.needsYou))
        #expect(m.windowTitle == "Action needed")
        m.selectSidebar(.category(.archive))
        #expect(m.windowTitle == "Archive")
        m.selectSidebar(.category(.skills))
        #expect(m.windowTitle == "Skills")
        m.showDetail("skill:shared:fetcher")
        #expect(m.windowTitle == "fetcher", "a tool's page is titled with its name")
        m.selectSidebar(.marketplace)
        #expect(m.windowTitle == "Marketplace")
        m.selectSidebar(.repository(repo))
        #expect(m.windowTitle == repo)
        m.showStatus()
        #expect(m.windowTitle == "Status")
    }

    @Test func toolbar_shows_each_pages_own_actions() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        #expect(m.toolbarActions == [.refresh])
        #expect(m.toolbarActionEnabled(.refresh))
        m.showDetail("skill:shared:fetcher")
        #expect(m.toolbarActions == [.refresh])
        m.selectSidebar(.marketplace)
        #expect(m.toolbarActions == [.addRepository])
        m.selectSidebar(.repository(repo))
        #expect(m.toolbarActions == [.refreshRepository, .repositoryMenu])
        m.isBusy = true
        #expect(!m.toolbarActionEnabled(.refreshRepository), "disabled while a command runs, as its menu item")
        m.isBusy = false
        m.showStatus()
        #expect(m.toolbarActions.isEmpty, "Status has its own buttons")
    }

    // MARK: Labels and marks

    @Test func kind_labels_are_capitalised_everywhere() async throws {
        #expect(RowPresenter.kindLabel(.skill) == "Skill")
        #expect(RowPresenter.kindLabel(.plugin) == "Plugin")
        #expect(RowPresenter.kindLabel(.mcp) == "MCP server")
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder: folder)
        let inventory = try #require(m.saved?.snapshot.inventory)
        let rows = ResultsSections.rows(inventory, managementAllowed: true)
        #expect(rows.allSatisfy { $0.kindLabel.first?.isUppercase == true })
        #expect(m.actionNeededRows.allSatisfy { $0.kindLabel.first?.isUppercase == true })
        #expect(m.catalogRowsFor(repo).allSatisfy { $0.kindLabel.first?.isUppercase == true })
        #expect(ResultsModel.scannedText(inventory).first?.isUppercase == true)
    }

    @Test func catalog_findings_use_the_apps_marks() throws {
        func row(failing: Bool, worst: Severity?) -> CatalogRow {
            CatalogRow(id: "x", name: "x", kindLabel: "Skill", description: nil, inPlugin: nil, reason: nil,
                       button: .install, failing: failing, worst: worst, selectable: true)
        }
        #expect(row(failing: true, worst: .critical).mark == .critical)
        #expect(row(failing: true, worst: .high).mark == .warning)
        #expect(row(failing: true, worst: nil).mark == .warning)
        #expect(row(failing: false, worst: nil).mark == .none)
        #expect(row(failing: true, worst: .critical).markHelp == Copy.text(.catalogFindingCritical))
    }

    @Test func the_check_list_shows_no_mark_for_a_passing_check() {
        #expect(CheckRow(label: "a", status: .ok, detail: nil).mark == .none)
        #expect(CheckRow(label: "a", status: .warn, detail: nil).mark == .warning)
        #expect(CheckRow(label: "a", status: .fail, detail: nil).mark == .critical)
    }

    // MARK: Launch

    @Test func launching_runs_no_runner_command_and_writes_nothing_with_settings_wired() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let file = "inventory-market.json"
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
        let before = try FileManager.default.contentsOfDirectory(atPath: folder.url.path).sorted()
        let runner = ScriptedRunner([try Fixtures.inventory(file)])
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         home: folder.url, presentations: steadyCoordinator())
        var opened = 0
        m.onOpenSettings = { opened += 1 }
        await m.start()
        #expect(runner.calls.isEmpty)
        #expect(opened == 0, "the Settings window is never opened at launch")
        #expect(!m.settingsWindowOpen)
        #expect(try FileManager.default.contentsOfDirectory(atPath: folder.url.path).sorted() == before)
    }
}

private extension AppModel {
    func catalogRowsFor(_ id: String) -> [CatalogRow] {
        marketReport?.sources.first { $0.id == id }.map(CatalogPresenter.rows) ?? []
    }
}
