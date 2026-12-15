import Foundation
import Testing
@testable import SceneryKit

/// The server ended the runner's session (`sign_in: "ended"`): the app pushes "Sign in again" for every install
/// kind, keeps the Mac on Teams and never removes its own agent for it. A deliberate sign-out (`none`) stays as it was,
/// except that a pkg or Homebrew runner gets "Sign in again" in Settings.
@MainActor
struct SignInEndedTests {
    private let ended = "status-user-agent-sign-in-ended.json"

    /// The ended fixture with another install kind, registry or sign-in state.
    private func status(_ kind: InstallKind? = .userAgent, registry: String? = "https://dev.scenery.dev",
                        signIn: SignInState = .ended) throws -> RunnerStatus {
        let s = try Fixtures.status(ended)
        return RunnerStatus(schema: 1, presence: s.presence, signedIn: false, user: nil, org: nil, registry: registry,
                            daemonRunning: true, installKind: kind, mdmManaged: false, managed: s.managed,
                            lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: signIn)
    }

    private func model(_ h: FakeHandoverClient, record: EnableRecord? = nil, folder: AppFolder,
                       runner: FakeRunnerClient? = nil, loginItem: LoginItemControlling = NoLoginItem())
        async throws -> (AppModel, FakeRunnerClient) {
        if let record { try EnableRecordStore(folder: folder).save(record) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let f = try runner ?? FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         registry: URL(string: "https://app.scenery.dev")!, handover: h,
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), enableRecords: EnableRecordStore(folder: folder),
                         presentations: steadyCoordinator(), loginItem: loginItem)
        await m.start()
        return (m, f)
    }

    // MARK: Decoding and presentation

    @Test func the_runner_fixture_decodes_as_ended_and_needs_a_sign_in() throws {
        let s = try Fixtures.status(ended)
        #expect(s.signIn == .ended)
        #expect(s.signInEnded && !s.signedIn && !s.signInUnreadable)
        #expect(s.hasRunner)
        #expect(s.registry == "https://dev.scenery.dev")
        #expect(SignInState.ended.needsSignInAgain)
        #expect(SignInState.unreadable.needsSignInAgain && SignInState.missing.needsSignInAgain)
        #expect(!SignInState.locked.needsSignInAgain && !SignInState.none.needsSignInAgain && !SignInState.ok.needsSignInAgain)
    }

    @Test func the_notice_says_the_mac_was_signed_out_and_opens_settings() throws {
        let n = try #require(SignInNotice.make(.ended))
        #expect(n.text == "Scenery was signed out on this Mac. Sign in again to keep syncing.")
        #expect(n.opensSettings)
        // A deliberate sign-out says nothing.
        #expect(SignInNotice.make(SignInState.none) == nil)
    }

    @Test func settings_offers_sign_in_again_for_every_install_kind() throws {
        for kind in [InstallKind.userAgent, .pkg, .brew] {
            for agent in [true, false] {
                let p = RunnerSectionPresentation.make(try status(kind), appInstalledAgent: agent, toolErrors: nil, now: Date())
                #expect(p.signInAgainVisible, "\(kind) \(agent)")
                #expect(p.signInAgainNote == nil)
                // Sign out (back to free mode) stays offered for the app's own agent only.
                #expect(p.signOutVisible == (agent && kind == .userAgent), "\(kind) \(agent)")
            }
        }
        // No server known: the existing note instead of the button.
        let unknown = RunnerSectionPresentation.make(try status(registry: nil), appInstalledAgent: true, toolErrors: nil, now: Date())
        #expect(!unknown.signInAgainVisible)
        #expect(unknown.signInAgainNote == Copy.text(.runnerSignInAgainNoServer))
    }

    @Test func a_pkg_or_brew_runner_that_is_not_signed_in_gets_the_button_only() async throws {
        for kind in [InstallKind.pkg, .brew] {
            let s = try status(kind, signIn: .none)
            let p = RunnerSectionPresentation.make(s, appInstalledAgent: false, toolErrors: nil, now: Date())
            #expect(p.signInAgainVisible, "\(kind)")
            #expect(!p.signOutVisible)
            let folder = tempFolder(); defer { cleanUp(folder) }
            let (m, _) = try await model(FakeHandoverClient(status: .success(s)), folder: folder)
            #expect(m.isTeamsMode)
            #expect(m.signInNotice == nil, "no banner for a deliberate sign-out")
            #expect(m.runnerSection?.signInAgainVisible == true)
        }
        // The per-user agent signed out on purpose: as before, no button.
        let p = RunnerSectionPresentation.make(try status(.userAgent, signIn: .none), appInstalledAgent: true,
                                               toolErrors: nil, now: Date())
        #expect(!p.signInAgainVisible && !p.signOutVisible)
    }

    // MARK: Launch keeps the Mac on Teams

    @Test func launch_keeps_the_apps_own_agent_and_stays_on_teams() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status(ended)))
        let record = EnableRecord(agentExisted: false, completed: true)
        let (m, _) = try await model(h, record: record, folder: folder)
        #expect(!h.calls.contains(.removeAgent))
        #expect(EnableRecordStore(folder: folder).load() == record, "the record stays: Sign out reads it")
        #expect(m.launchNotice == nil)
        #expect(m.isTeamsMode && m.runnerStatusKnown)
        #expect(m.signInNotice?.text == Copy.text(.signInNoticeEnded))
        #expect(m.runnerSection?.signInAgainVisible == true)
        #expect(m.runnerSection?.signOutVisible == true)
        // The menu bar item and start at login stay.
        #expect(AppLifecyclePolicy.launchOutcome(launchedAsLoginItem: true, isTeamsMode: m.isTeamsMode,
                                                 statusKnown: m.runnerStatusKnown) == .menuBarOnly)
        #expect(!AppLifecyclePolicy.shouldUnregisterLoginItem(isTeamsMode: m.isTeamsMode, statusKnown: m.runnerStatusKnown,
                                                               loginItemRegistered: true))
    }

    @Test func a_deliberate_sign_out_still_removes_the_apps_agent_at_launch() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-not-signed-in.json")))
        h.statusAfterRemove = try Fixtures.status("status-none.json")
        let (m, _) = try await model(h, record: EnableRecord(agentExisted: false, completed: true), folder: folder)
        #expect(h.calls.contains(.removeAgent))
        #expect(m.launchNotice == Copy.text(.signedOutElsewhereRemoved))
    }

    // MARK: Sign in again

    @Test func sign_in_again_signs_in_to_the_runners_own_server_for_every_install_kind() async throws {
        for kind in [InstallKind.userAgent, .pkg, .brew] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let h = FakeHandoverClient(status: .success(try status(kind)))
            h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
            let (m, _) = try await model(h, folder: folder)
            await m.signInAgain()
            #expect(h.signInRegistries == [URL(string: "https://dev.scenery.dev")!], "\(kind)")
            #expect(!h.calls.contains(.removeAgent) && !h.calls.contains(.installAgent))
            #expect(m.status?.signIn == .ok)
            #expect(m.signInNotice == nil)
            #expect(m.runnerMessage == nil)
        }
    }

    @Test func a_failed_sign_in_again_shows_the_failure_and_keeps_the_notice() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status(ended)))
        h.signInExit = 1
        let (m, _) = try await model(h, record: EnableRecord(agentExisted: false, completed: true), folder: folder)
        await m.signInAgain()
        #expect(m.runnerMessage == Copy.text(.runnerSignInAgainFailed))
        #expect(m.signInNotice?.text == Copy.text(.signInNoticeEnded))
        #expect(!h.calls.contains(.removeAgent))
    }

    // MARK: Sign out still leaves

    @Test func sign_out_after_the_session_ended_removes_the_apps_agent() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status(ended)))
        h.statusAfterRemove = try Fixtures.status("status-none.json")
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        // `auth logout` with no session left: exit 0, nothing signed out.
        f.signOutResult = .success(try Fixtures.signOut("sign-out-not-signed-in.json"))
        let (m, _) = try await model(h, record: EnableRecord(agentExisted: false, completed: true), folder: folder, runner: f)
        await m.signOut()
        #expect(f.calls.contains(.signOut("https://dev.scenery.dev")))
        #expect(h.calls.contains(.removeAgent))
        #expect(EnableRecordStore(folder: folder).load() == nil)
        #expect(m.launchNotice == Copy.text(.runnerSignedOutNotSignedIn))
        #expect(m.status?.hasRunner == false)
        #expect(!m.isTeamsMode)
    }
}
