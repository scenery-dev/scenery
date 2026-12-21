import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct SettingsFixRound1Tests {
    private func model(_ status: RunnerStatus, _ folder: AppFolder, handover: FakeHandoverClient? = nil,
                       scan: Bool = false, appVersion: String = "2.9.0") throws -> AppModel {
        if scan {
            _ = try ScanStore(folder: folder).save(InventorySnapshot(
                inventory: try Fixtures.inventory("inventory-managed.json"), raw: try Fixtures.data("inventory-managed.json")))
        }
        return AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                        appState: AppStateStore(folder: folder), appVersion: appVersion,
                        handover: handover ?? FakeHandoverClient(status: .success(status)),
                        bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                        home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
    }

    private func runnerStatus(signIn: SignInState = .ok, running: Bool = true, version: String? = "2.9.0",
                              kind: InstallKind = .userAgent) -> RunnerStatus {
        RunnerStatus(schema: 1, presence: .fullRunner, signedIn: signIn == .ok, user: "ada@example.com", org: nil,
                     registry: "https://dev.scenery.dev", daemonRunning: running, installKind: kind, mdmManaged: false,
                     managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                     daemonVersion: version, signIn: signIn)
    }

    // MARK: F1 restore flow

    @Test func restoreShowsItsOwnPageWhileRunning() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        h.uninstallDelay = 400_000_000
        let m = try model(try Fixtures.status("status-user-agent-signed-in.json"), folder, handover: h, scan: true)
        await m.start()
        let run = Task { await m.runFullRunnerRestore() }
        try await Task.sleep(nanoseconds: 100_000_000)
        #expect(m.route == .uninstallOutcome && m.restoreRunning && m.isBusy)
        #expect(m.windowTitle == "Restore original setup")
        await run.value
        #expect(!m.restoreRunning && m.uninstallOutcome != nil)
    }

    @Test func restoreThatThrowsReturnsWhereTheUserWasWithTheError() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        h.uninstallResult = .failure(.launchFailed("boom"))
        let m = try model(try Fixtures.status("status-user-agent-signed-in.json"), folder, handover: h, scan: true)
        await m.start()
        await m.runFullRunnerRestore()
        #expect(m.route == .results && m.uninstallOutcome == nil && !m.restoreRunning)
        #expect(m.error == .launchFailed("boom"))
        #expect(m.saved != nil)
    }

    @Test func restoreThatThrowsWithNoScanReturnsToWelcome() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .freeMode)))
        h.uninstallResult = .failure(.launchFailed("boom"))
        let m = try model(try Fixtures.status("status-user-agent-signed-in.json"), folder, handover: h)
        await m.start()
        m.route = .welcome
        await m.runFullRunnerRestore()
        #expect(m.route == .welcome && m.error == .launchFailed("boom"))
    }

    // MARK: F2 Teams launch

    @Test(arguments: ["status-user-agent-signed-in.json", "status-user-agent-sign-in-revoked.json",
                      "status-user-agent-sign-in-ended.json", "status-user-agent-sign-in-unreadable.json"])
    func teamsWithoutAScanOpensTheListAndScans(file: String) async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try model(try Fixtures.status(file), folder)
        await m.start()
        await m.launchScanTask?.value
        #expect(m.route == .results)
        #expect(m.saved != nil, "the first scan ran by itself")
        #expect(!m.isBusy)
    }

    @Test func routerTakesTheMode() throws {
        #expect(LaunchRouter.route(status: nil, saved: nil, teamsMode: true) == .results)
        #expect(LaunchRouter.route(status: nil, saved: nil, teamsMode: false) == .welcome)
    }

    @Test func freeWithoutAScanStaysOnWelcome() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try model(makeStatus(presence: .none), folder)
        await m.start()
        #expect(m.route == .welcome && m.saved == nil)
    }

    // MARK: F3 notices

    @Test func outdatedRunnerNoticeOpensRunnerPane() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try model(try Fixtures.status("status-brew-old-daemon.json"), folder, scan: true)
        await m.start()
        let n = try #require(m.runnerListNotice)
        #expect(n.pane == .runner && n.buttonTitle == "Open Runner settings")
        #expect(n.text == Copy.text(.statusRunnerVersionUnknown))
        var opened = 0
        m.onOpenSettings = { opened += 1 }
        m.openRunnerNotice()
        #expect(opened == 1 && m.requestedSettingsPane == .runner)
    }

    @Test func notSignedInNoticeOpensAccountPane() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try model(runnerStatus(signIn: SignInState.none, kind: .brew), folder, scan: true)
        await m.start()
        let n = try #require(m.runnerListNotice)
        #expect(n.pane == .account && n.buttonTitle == "Open Account settings")
        #expect(n.text == Copy.text(.runnerNoticeNotSignedIn))
    }

    @Test func stoppedRunnerNoticeOpensRunnerPane() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // A Homebrew service is not started by the app: the notice shows at once.
        let m = try model(runnerStatus(running: false, kind: .brew), folder, scan: true)
        await m.start()
        let n = try #require(m.runnerListNotice)
        #expect(n.pane == .runner && n.text == Copy.text(.runnerNoticeStopped))
    }

    @Test func noticePriorityAndSilence() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // Outdated beats stopped.
        let both = try model(runnerStatus(running: false, version: "2.0.0"), folder, scan: true)
        await both.start()
        #expect(both.runnerListNotice?.text == Copy.text(.statusRunnerOutdated))
        // The existing sign-in notice comes first: no second notice.
        let folder2 = tempFolder(); defer { cleanUp(folder2) }
        let ended = try model(runnerStatus(signIn: .ended, running: false), folder2, scan: true)
        await ended.start()
        #expect(ended.signInNotice != nil && ended.runnerListNotice == nil)
        // A running, current, signed-in runner says nothing.
        let folder3 = tempFolder(); defer { cleanUp(folder3) }
        let fine = try model(runnerStatus(), folder3, scan: true)
        await fine.start()
        #expect(fine.runnerListNotice == nil)
    }

    @Test func noNoticeInFreeMode() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try model(makeStatus(presence: .none), folder, scan: true)
        await m.start()
        #expect(m.runnerListNotice == nil)
    }

    // MARK: F4 shortcuts, F5 capitals, F6 wording

    @Test func shortcutsMapToThePanesOfTheMode() {
        #expect(SettingsPanes.pane(forShortcut: 1, teamsMode: false) == .general)
        #expect(SettingsPanes.pane(forShortcut: 2, teamsMode: false) == .teamsOffer)
        #expect(SettingsPanes.pane(forShortcut: 3, teamsMode: false) == nil)
        #expect(SettingsPanes.pane(forShortcut: 2, teamsMode: true) == .account)
        #expect(SettingsPanes.pane(forShortcut: 3, teamsMode: true) == .runner)
        #expect(SettingsPanes.pane(forShortcut: 4, teamsMode: true) == nil)
        #expect(SettingsPanes.pane(forShortcut: 0, teamsMode: true) == nil)
    }

    @Test func checkDetailsStartWithACapital() {
        let rows = [CheckRow(label: "a", status: .fail, detail: "not running"),
                    CheckRow(label: "b", status: .warn, detail: "could not connect"),
                    CheckRow(label: "c", status: .warn, detail: nil)]
        let lines = RunnerChecks.summarize(rows).lines
        #expect(lines.map(\.detail) == ["Not running", "Could not connect", nil])
    }

    @Test func paneStringsAvoidBannedWords() {
        let prefixes = ["settings", "account", "runner", "check", "status", "connect", "signIn", "pair", "restore"]
        for key in CopyKey.allCases where prefixes.contains(where: { key.rawValue.hasPrefix($0) }) {
            let text = Copy.text(key).lowercased()
            let bad = text.contains("manage") || text.contains("disable") || text.contains("enable")
            #expect(!bad, "\(key): \(text)")
        }
    }

    @Test func signInAgainIsNotADialog() {
        #expect(Copy.text(.runnerSignInAgain) == "Sign in again")
    }
}
