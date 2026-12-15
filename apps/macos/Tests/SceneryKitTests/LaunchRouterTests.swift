import Foundation
import Testing
@testable import SceneryKit

private func savedScan() throws -> SavedScan {
    SavedScan(snapshot: InventorySnapshot(inventory: try Fixtures.inventory("inventory-managed.json"),
                                          raw: try Fixtures.data("inventory-managed.json")),
              fileURL: URL(fileURLWithPath: "/tmp/x.json"))
}

struct LaunchRouterTests {
    @Test func no_install_no_scan_is_welcome() throws {
        #expect(LaunchRouter.route(status: try Fixtures.status("status-none.json"), saved: nil) == .welcome)
        #expect(LaunchRouter.route(status: try Fixtures.status("status-free-mode.json"), saved: nil) == .welcome)
        #expect(LaunchRouter.enableVisible(try Fixtures.status("status-none.json")))
        #expect(LaunchRouter.managementAllowed(try Fixtures.status("status-free-mode.json")))
    }

    @Test func no_install_with_scan_is_results() throws {
        #expect(LaunchRouter.route(status: try Fixtures.status("status-free-mode.json"), saved: try savedScan()) == .results)
    }

    @Test func user_agent_install_is_status_and_hides_enable() throws {
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        #expect(LaunchRouter.route(status: s, saved: nil) == .status)
        #expect(LaunchRouter.route(status: s, saved: try savedScan()) == .status)
        #expect(!LaunchRouter.enableVisible(s))
        #expect(!LaunchRouter.managementAllowed(s))
        #expect(LaunchRouter.restoreOnStatusVisible(s))
        // An agent with no state.db yet (fresh install) still counts.
        let fresh = makeStatus(presence: .none, installKind: .userAgent)
        #expect(LaunchRouter.route(status: fresh, saved: nil) == .status)
        #expect(!LaunchRouter.managementAllowed(fresh))
    }

    @Test func pkg_mdm_hides_restore() throws {
        let s = try pkgMdmStatus()
        #expect(LaunchRouter.route(status: s, saved: nil) == .status)
        #expect(!LaunchRouter.restoreOnStatusVisible(s))
        #expect(!LaunchRouter.enableVisible(s))
    }

    @Test func brew_install_disables_free_mode_actions() {
        let s = makeStatus(presence: .fullRunner, installKind: .brew)
        #expect(!LaunchRouter.managementAllowed(s))
        #expect(!LaunchRouter.enableVisible(s))
        #expect(LaunchRouter.restoreOnStatusVisible(s))
        // Presence alone (an unknown install kind) also counts.
        #expect(!LaunchRouter.managementAllowed(makeStatus(presence: .fullRunner)))
    }

    @Test func status_error_falls_back_to_free_mode() throws {
        #expect(LaunchRouter.route(status: nil, saved: nil) == .welcome)
        #expect(LaunchRouter.route(status: nil, saved: try savedScan()) == .results)
        #expect(LaunchRouter.managementAllowed(nil))
        #expect(LaunchRouter.enableVisible(nil))
    }
}

/// Rows under a full runner: no skill management; Turn on (a tool turned off earlier) still offered.
struct FullRunnerRowTests {
    @Test func skill_management_hidden_plugin_toggle_kept() {
        let unmanaged = RowPresenter.make(makeItem(state: .unmanaged), managementAllowed: false)
        #expect(unmanaged.actions.isEmpty)
        let managed = RowPresenter.make(makeItem(state: .managed), managementAllowed: false)
        #expect(managed.actions.isEmpty)
        let off = RowPresenter.make(makeItem(state: .disabled), managementAllowed: false)
        #expect(off.actions == [.turnOn])
        let plugin = RowPresenter.make(makeItem(kind: .plugin, name: "p@m", enabled: true), managementAllowed: false)
        #expect(plugin.actions.isEmpty)  // Claude Code installed it: no Turn off, no Remove
        let pluginOff = RowPresenter.make(
            makeItem(kind: .plugin, name: "p@m", state: .disabled, enabled: false), managementAllowed: false)
        #expect(pluginOff.actions == [.turnOn])
        let mcp = RowPresenter.make(makeItem(kind: .mcp, name: "github", paidOnly: true), managementAllowed: false,
                                    teamsMode: true)
        #expect(mcp.actions.isEmpty)
    }
}

@MainActor
struct HandoverAppModelTests {
    private func model(_ runner: FakeRunnerClient, _ handover: FakeHandoverClient?, _ folder: AppFolder,
                       bundle: URL = URL(fileURLWithPath: "/Applications/Scenery.app")) -> AppModel {
        AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 handover: handover, bundleURL: bundle, home: URL(fileURLWithPath: "/Users/ada"),
                 presentations: steadyCoordinator())
    }

    private func saveScan(_ folder: AppFolder, _ file: String = "inventory-unmanaged.json") throws {
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
    }

    @Test func start_asks_status_first_and_routes_to_status() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let runner = try FakeRunnerClient()
        let m = model(runner, h, folder)
        await m.start()
        #expect(h.calls == [.status])
        #expect(runner.calls.isEmpty)
        #expect(m.route == .status)
        #expect(m.status?.user == "ada@example.com")
        #expect(!m.managementAllowed)
        #expect(!m.enableVisible)
        #expect(!m.restoreAvailable)
    }

    @Test func status_error_is_free_mode() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let m = model(try FakeRunnerClient(), FakeHandoverClient(status: .failure(.helperMissing)), folder)
        await m.start()
        #expect(m.route == .results)
        #expect(m.status == nil)
        #expect(m.managementAllowed && m.enableVisible)
    }

    @Test func full_runner_blocks_skill_actions() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let runner = try FakeRunnerClient()
        let m = model(runner, FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew))),
                      folder)
        await m.start()
        let skills = try #require(m.saved).snapshot.inventory.items.filter { $0.kind == .skill }.map(\.id)
        #expect(!skills.isEmpty)
        await m.perform(.manage, on: skills)
        await m.perform(.remove, on: skills)
        await m.manage(ids: skills)
        await m.adoptAll()  // under a full runner Refresh is only a scan
        #expect(runner.calls == [.inventory])
        #expect(!runner.calls.contains { if case .manage = $0 { return true } else { return false } })
        #expect(!runner.calls.contains { if case .remove = $0 { return true } else { return false } })
        #expect(!runner.calls.contains { if case .disable = $0 { return true } else { return false } })
    }

    @Test func success_routes_to_status() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .freeMode)))
        h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        #expect(m.route == .results)
        m.openEnable()
        #expect(m.route == .enableSync)
        await m.signInForSync()
        #expect(m.enable?.phase == .done)
        #expect(m.route == .status)
        #expect(m.status?.signedIn == true)
        #expect(!m.managementAllowed)
        #expect(h.calls == [.status, .status, .installAgent, .signIn, .status])
        // The saved scan is kept.
        #expect(ScanStore(folder: folder).load() != nil)
    }

    @Test func success_clears_a_signed_out_notice() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .freeMode)))
        h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        m.launchNotice = Copy.text(.runnerSignedOutOffline)
        m.openEnable()
        await m.signInForSync()
        #expect(m.route == .status)
        #expect(m.launchNotice == nil)
    }

    @Test func failed_sign_in_keeps_free_mode() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .freeMode)))
        h.signInExit = 1
        let runner = try FakeRunnerClient()
        let m = model(runner, h, folder)
        await m.start()
        m.openEnable()
        await m.signInForSync()
        #expect(m.enable?.phase == .failed(Copy.text(.enableSignInFailed)))
        #expect(m.route == .enableSync)
        #expect(!h.calls.contains(.fullUninstall))
        #expect(runner.calls.isEmpty, "no local restore")
        #expect(ScanStore(folder: folder).load() != nil)
        m.closeEnable()
        #expect(m.route == .results)
        #expect(m.managementAllowed)
    }

    /// Signed in to Teams: the MCP row has no lock and nothing opens the upgrade sheet.
    @Test func teams_mode_mcp_row_offers_no_upgrade() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        #expect(m.isTeamsMode)
        let mcp = "mcp:claude-code:github"
        m.showDetail(mcp)
        #expect(m.detail?.actions.contains(.teamsFeature) == false)
        #expect(m.detail?.stateWords.isEmpty == true)
        await m.perform(.teamsFeature, on: [mcp])
        #expect(m.upgradePrompt == nil)
    }

    @Test func free_mode_is_not_teams_mode() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let m = model(try FakeRunnerClient(), FakeHandoverClient(status: .success(makeStatus())), folder)
        await m.start()
        #expect(!m.isTeamsMode)
        await m.perform(.teamsFeature, on: ["mcp:claude-code:github"])
        #expect(m.upgradePrompt == .mcp(name: "github"))
    }

    private func teamsModel(_ statusFile: String = "status-user-agent-signed-in.json",
                            inventory: String = "inventory-teams.json",
                            folder: AppFolder) async throws -> AppModel {
        try saveScan(folder, inventory)
        let h = FakeHandoverClient(status: .success(try Fixtures.status(statusFile)))
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        return m
    }

    @Test func teams_mode_hides_the_basic_check_footer() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let teams = try await teamsModel(folder: folder)
        #expect(teams.isTeamsMode)
        #expect(!teams.basicCheckFooterVisible)
        teams.showDetail("skill:shared:mine")
        #expect(teams.detail?.scopeNote == "")
        let folder2 = tempFolder()
        defer { cleanUp(folder2) }
        try saveScan(folder2)
        let free = model(try FakeRunnerClient(), FakeHandoverClient(status: .success(makeStatus())), folder2)
        await free.start()
        #expect(free.basicCheckFooterVisible)
        free.showDetail("skill:claude-code:notes")
        #expect(free.detail?.scopeNote == Copy.text(.basicCheckScope))
    }

    @Test func teams_attention_line_says_choose_a_copy() {
        #expect(Copy.text(.attentionNeedsChoiceTeams)
            == "Needs your choice (its copies differ, so open it and choose the one to keep):")
        #expect(Copy.text(.attentionNeedsChoice).contains("pick one to add to Scenery"))
    }

    @Test func sync_unavailable_shows_a_notice() async throws {
        #expect(Copy.text(.syncStateUnavailable) == "Scenery couldn't read the runner's state. Refresh to try again.")
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let ok = try await teamsModel(folder: folder)
        #expect(!ok.syncUnavailableNoticeVisible)
        let folder2 = tempFolder()
        defer { cleanUp(folder2) }
        var object = try #require(JSONSerialization.jsonObject(
            with: Fixtures.data("inventory-teams.json")) as? [String: Any])
        object["sync_unavailable"] = true
        // The runner sends no per-item state when it could not read it.
        object["items"] = (object["items"] as? [[String: Any]])?.map { var i = $0; i["sync"] = nil; return i }
        let data = try JSONSerialization.data(withJSONObject: object)
        let inv = try RunnerJSON.decoder().decode(Inventory.self, from: data)
        _ = try ScanStore(folder: folder2).save(InventorySnapshot(inventory: inv, raw: data))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = model(try FakeRunnerClient(), h, folder2)
        await m.start()
        #expect(m.isTeamsMode && m.syncUnavailableNoticeVisible)
        let rows = ResultsSections.rows(inv, managementAllowed: false, teamsMode: true)
        #expect(rows.allSatisfy { $0.stateText.isEmpty })
    }

    @Test func see_whats_on_this_mac_shows_the_list() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = try await teamsModel(folder: folder)
        m.selectSidebar(.category(.skills))
        m.showStatus()
        #expect(m.route == .status)
        m.closeStatus()
        #expect(m.route == .results)
    }

    @Test func unreadable_sign_in_shows_a_notice_that_opens_runner_settings() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = try await teamsModel("status-user-agent-sign-in-unreadable.json", folder: folder)
        let notice = try #require(m.signInNotice)
        #expect(notice.text == "Scenery can't read its sign-in on this Mac. Sign in again to keep syncing.")
        #expect(notice.opensSettings)
        m.closeStatus()
        var opened = 0
        m.onOpenSettings = { opened += 1 }
        m.openSignInNotice()
        #expect(opened == 1 && m.route == .results)
        for state in [SignInState.unreadable, .missing] {
            #expect(SignInNotice.make(state)?.text == Copy.text(.signInNoticeUnreadable))
            #expect(SignInNotice.make(state)?.opensSettings == true)
        }
        // The Settings window open: the text stays, the button goes.
        #expect(m.signInNoticeButtonVisible)
        m.settingsWindowChanged(open: true, key: true)
        #expect(m.signInNoticeButtonVisible == false)
        m.settingsWindowChanged(open: false, key: false)
        #expect(m.signInNoticeButtonVisible)
    }

    private func status(_ file: String, signedIn: Bool? = nil, signIn: SignInState?) throws -> RunnerStatus {
        let s = try Fixtures.status(file)
        return RunnerStatus(schema: s.schema, presence: s.presence, signedIn: signedIn ?? s.signedIn, user: s.user,
                            org: s.org, registry: s.registry, daemonRunning: s.daemonRunning, installKind: s.installKind,
                            mdmManaged: s.mdmManaged, managed: s.managed, lastSync: s.lastSync,
                            backupLocation: s.backupLocation, daemonVersion: s.daemonVersion, signIn: signIn)
    }

    private func launch(_ status: RunnerStatus, folder: AppFolder) async throws -> (AppModel, FakeHandoverClient) {
        try saveScan(folder, "inventory-teams.json")
        let records = EnableRecordStore(folder: folder)
        try records.save(EnableRecord(agentExisted: false, completed: true))
        let h = FakeHandoverClient(status: .success(status))
        h.removeResult = try Fixtures.removal("remove-agent-removed.json")
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder), handover: h,
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), enableRecords: records,
                         presentations: steadyCoordinator())
        await m.start()
        return (m, h)
    }

    @Test func unreadable_sign_in_at_launch_keeps_the_runner_and_teams_mode() async throws {
        for state in [SignInState.unreadable, .missing] {
            let folder = tempFolder()
            defer { cleanUp(folder) }
            let s = try status("status-user-agent-sign-in-unreadable.json", signedIn: false, signIn: state)
            let (m, h) = try await launch(s, folder: folder)
            #expect(!h.calls.contains(.removeAgent) && !h.calls.contains(.fullUninstall), "\(state)")
            #expect(m.launchNotice == nil, "\(state)")
            #expect(m.isTeamsMode && m.runnerSection != nil, "\(state)")
            #expect(m.signInNotice?.text == Copy.text(.signInNoticeUnreadable), "\(state)")
            #expect(EnableRecordStore(folder: folder).load() != nil, "\(state)")
        }
    }

    @Test func signed_out_elsewhere_still_removes_the_agent() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let s = try status("status-user-agent-not-signed-in.json", signIn: SignInState.none)
        let (m, h) = try await launch(s, folder: folder)
        #expect(h.calls.contains(.removeAgent))
        #expect(m.launchNotice == Copy.text(.signedOutElsewhereRemoved))
    }

    @Test func locked_status_keeps_the_signed_in_line_and_adds_the_locked_line() throws {
        let locked = StatusPresentation.make(try Fixtures.status("status-user-agent-sign-in-locked.json"))
        #expect(locked.account.hasPrefix("Signed in"))
        #expect(locked.signInNote == "The Mac's keychain is locked")
        for state in [SignInState.unreadable, .missing] {
            let p = StatusPresentation.make(try status("status-user-agent-sign-in-unreadable.json", signIn: state))
            #expect(p.account == "Sign-in can't be read", "\(state)")
            #expect(p.signInNote == nil)
        }
        let ok = StatusPresentation.make(try Fixtures.status("status-user-agent-signed-in.json"))
        #expect(ok.signInNote == nil)
    }

    @Test func sync_unavailable_with_sync_still_present_shows_no_states() async throws {
        var object = try #require(JSONSerialization.jsonObject(
            with: Fixtures.data("inventory-teams.json")) as? [String: Any])
        object["sync_unavailable"] = true  // items keep their `sync`
        let data = try JSONSerialization.data(withJSONObject: object)
        let inv = try RunnerJSON.decoder().decode(Inventory.self, from: data)
        #expect(inv.items.contains { $0.sync != nil })
        let rows = ResultsSections.rows(inv, managementAllowed: false, teamsMode: true)
        #expect(rows.allSatisfy { $0.stateText.isEmpty && $0.sync == nil })
        // The path the results page takes (a sidebar category, protected items left out).
        for category in [SidebarCategory.all, .skills, .mcp] {
            let shown = ResultsSections.rows(inv, category: category, managementAllowed: false, teamsMode: true)
            #expect(!shown.isEmpty && shown.allSatisfy { $0.stateText.isEmpty && $0.sync == nil }, "\(category)")
        }
        let held = ResultsSections.copies(of: "skill:shared:notes", in: inv)
        let d = try #require(DetailPresenter.make(copies: held, managementAllowed: false, teamsMode: true,
                                                  syncUnavailable: true))
        #expect(d.holdLines.isEmpty && !d.stateRowVisible)
        let folder = tempFolder()
        defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inv, raw: data))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        #expect(m.syncUnavailableNoticeVisible)
        m.closeStatus()
        m.showDetail("skill:shared:notes")
        #expect(m.detail?.holdLines.isEmpty == true && m.detail?.stateRowVisible == false)
        #expect(m.syncUnavailableNoticeVisible)
    }

    @Test func locked_sign_in_says_the_keychain_is_locked_with_no_button() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = try await teamsModel("status-user-agent-sign-in-locked.json", folder: folder)
        let notice = try #require(m.signInNotice)
        #expect(notice.text == "The Mac's keychain is locked. Sync resumes when it is unlocked.")
        #expect(!notice.opensSettings)
    }

    @Test func no_notice_when_sign_in_is_fine_or_unreported() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = try await teamsModel(folder: folder)
        #expect(m.signInNotice == nil)
        for state in [SignInState.ok, .none, .unknown] { #expect(SignInNotice.make(state) == nil) }
        #expect(SignInNotice.make(nil) == nil)
    }

    @Test func status_screen_does_not_say_signed_in_when_unreadable() throws {
        for file in ["status-user-agent-sign-in-unreadable.json"] {
            let s = try Fixtures.status(file)
            let account = StatusPresentation.make(s).account
            #expect(!account.hasPrefix("Signed in"), "\(file): \(account)")
        }
        // Even when the runner still reports signed_in true.
        var s = try Fixtures.status("status-user-agent-signed-in.json")
        s = RunnerStatus(schema: s.schema, presence: s.presence, signedIn: true, user: "ada@example.com", org: nil,
                         registry: s.registry, daemonRunning: true, installKind: s.installKind, mdmManaged: false,
                         managed: s.managed, lastSync: nil, backupLocation: nil, signIn: .unreadable)
        #expect(!StatusPresentation.make(s).account.hasPrefix("Signed in"))
    }

    @Test func upgrade_sheet_enable_opens_the_enable_screen() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let m = model(try FakeRunnerClient(), FakeHandoverClient(status: .success(makeStatus())), folder)
        await m.start()
        m.presentations.present(.upgrade(.mcp(name: "github")))
        m.enableFromUpgrade()
        #expect(m.upgradePrompt == nil)
        viewReportsDismissed(m.presentations)
        #expect(m.route == .enableSync)
    }

    @Test func status_restore_runs_full_uninstall_and_clears_on_exit_0() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        try AppStateStore(folder: folder).save(AppState())
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let runner = try FakeRunnerClient()
        let m = model(runner, h, folder)
        await m.start()
        #expect(m.restoreOnStatusVisible)
        await m.runStatusRestore()
        #expect(h.calls.contains(.fullUninstall))
        #expect(runner.calls.isEmpty, "never local restore")
        #expect(m.uninstallOutcome?.exitCode == 0)
        #expect(m.uninstallOutcome?.text.contains("Scenery uninstalled.") == true)
        #expect(ScanStore(folder: folder).load() == nil)
        #expect(!FileManager.default.fileExists(atPath: folder.url.appendingPathComponent("app-state.json").path))
    }

    @Test func status_restore_failure_keeps_scan() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        h.uninstallResult = .success(output(1, stdout: "partial", stderr: "boom"))
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        await m.runStatusRestore()
        #expect(m.uninstallOutcome?.exitCode == 1)
        #expect(m.uninstallOutcome?.text.contains("boom") == true)
        #expect(ScanStore(folder: folder).load() != nil)
    }

    @Test func mdm_hides_status_restore_and_refuses_it() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try pkgMdmStatus()))
        let m = model(try FakeRunnerClient(), h, folder)
        await m.start()
        #expect(!m.restoreOnStatusVisible)
        await m.runStatusRestore()
        #expect(!h.calls.contains(.fullUninstall))
    }
}

struct StatusPresentationTests {
    private let now = RunnerJSON.parseDate("2026-12-02T16:02:00Z")!

    @Test func signed_in_lines() throws {
        let p = StatusPresentation.make(try Fixtures.status("status-user-agent-signed-in.json"), now: now)
        #expect(p.account == "Signed in as ada@example.com · Example Co")
        #expect(p.notice == nil)
        #expect(p.managed == "Managed by Scenery: 1 skill · 0 plugins · 1 MCP server")
        #expect(p.backups == "Backups: ~/Library/Application Support/Scenery/restore-backups")
    }

    @Test func signed_in_without_a_name() throws {
        let p = StatusPresentation.make(try pkgMdmStatus(), now: now)
        #expect(p.account == "Signed in")
        #expect(p.backups == nil)
        let brew = StatusPresentation.make(try Fixtures.status("status-brew-old-daemon.json"), now: now)
        #expect(brew.account == "Signed in")
        let userOnly = StatusPresentation.make(makeStatus(presence: .fullRunner, signedIn: true, user: "a@b.co"), now: now)
        #expect(userOnly.account == "Signed in as a@b.co")
    }

    /// A value the runner did not give is not shown.
    @Test func unknown_values_are_not_shown() throws {
        let p = StatusPresentation.make(try Fixtures.status("status-user-agent-not-signed-in.json"), now: now)
        #expect(p.account == "Not signed in")
        #expect(p.backups == nil)
    }

    @Test func old_daemon_notice() throws {
        let brew = try Fixtures.status("status-brew-old-daemon.json")
        let p = StatusPresentation.make(brew, bundledRunnerVersion: "2.9.0", now: now)
        // No version: it may be older or not started yet; "older" is not claimed.
        #expect(p.notice == Copy.text(.statusRunnerVersionUnknown))
        #expect(!(p.notice ?? "").contains("on this Mac is older than this app"))
        let free = StatusPresentation.make(try Fixtures.status("status-free-mode.json"), now: now)
        #expect(free.managed == "Managed by Scenery: 3 skills · 0 plugins · 0 MCP servers")
        let signedIn = try Fixtures.status("status-user-agent-signed-in.json")
        #expect(StatusPresentation.make(signedIn, bundledRunnerVersion: "2.9.0", now: now).notice == nil)
        #expect(StatusPresentation.make(signedIn, bundledRunnerVersion: "2.10.0", now: now).notice
            == Copy.text(.statusRunnerOutdated))
        #expect(StatusPresentation.make(signedIn, now: now).notice == nil, "no version given, no check")
    }

    /// The plist fallback only knows that a runner is installed: the screen
    /// says so and claims nothing about sign-in or sync.
    @Test func fallback_status_claims_nothing_it_does_not_know() async throws {
        let home = FileManager.default.temporaryDirectory.appendingPathComponent("scenery-home-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: home) }
        let plist = home.appendingPathComponent("Library/LaunchAgents/sh.brew.scenery.plist")
        try FileManager.default.createDirectory(at: plist.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data().write(to: plist)
        let s = try await PlistStatusFallback(home: home, systemPlist: home.appendingPathComponent("none.plist")).status()
        #expect(!s.detailsKnown)
        let p = StatusPresentation.make(s, bundledRunnerVersion: "2.9.0", now: now)
        #expect(p.account == "Scenery is set up on this Mac (installed with Homebrew).")
        #expect(p.notice == nil, "a guessed status says nothing about the daemon's version")
        #expect(p.managed == nil && p.backups == nil)
    }
}

struct ProcessExecutorCancelTests {
    @Test func cancel_terminates_the_child() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let pidFile = dir.appendingPathComponent("pid")
        let script = "echo $$ > '\(pidFile.path)'; exec sleep 30"
        let start = Date()
        let task = Task {
            try await ProcessExecutor().run(URL(fileURLWithPath: "/bin/sh"), ["-c", script],
                                            environment: ["PATH": "/usr/bin:/bin"], timeout: 60)
        }
        for _ in 0..<200 where !FileManager.default.fileExists(atPath: pidFile.path) {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        try await Task.sleep(nanoseconds: 50_000_000)
        task.cancel()
        let out = try await task.value
        #expect(out.terminatedBySignal)
        #expect(Date().timeIntervalSince(start) < 10)
        let text = try String(contentsOf: pidFile, encoding: .utf8)
        let pid = try #require(pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines)))
        #expect(kill(pid, 0) == -1 && errno == ESRCH, "the child still runs")
    }
}

struct HandoverCopyTests {
    @Test func enable_screen_copy() {
        #expect(Copy.text(.enableStep1) == "Sign in")
        #expect(Copy.text(.enableLine1) == "Your browser opens so you can sign in to Scenery.")
        #expect(Copy.text(.enableLine2) == "The originals on this Mac are backed up before anything is managed.")
        #expect(Copy.text(.enableLine3) == "Scenery then manages the AI tools counted above.")
        #expect(Copy.text(.enableLine4) == "Restore original setup puts everything back and stops Scenery.")
        #expect(Copy.text(.enableForTeams) == "For people whose company already uses Scenery.")
        #expect(Copy.text(.enableSignIn) == "Sign in")
        #expect(Copy.text(.enableWaiting) == "Finish signing in in your browser.")
        #expect(Copy.text(.enableMoveToApplications) == "Move Scenery to Applications first, then open it again.")
    }
}
