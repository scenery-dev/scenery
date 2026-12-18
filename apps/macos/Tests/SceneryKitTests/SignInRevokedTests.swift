import Foundation
import Testing
@testable import SceneryKit

/// IT revoked this Mac (`sign_in: "revoked"`): the app pushes "Pair this Mac again" for every install kind, keeps
/// the Mac on Teams and never removes its own agent for it. Pairing runs `scenery auth pair` with the code from the
/// portal against the runner's own server; it also signs in, so the app goes on like "Sign in again".
@MainActor
struct SignInRevokedTests {
    private let revoked = "status-user-agent-sign-in-revoked.json"
    private let dev = URL(string: "https://dev.scenery.dev")!

    /// The revoked fixture with another install kind or registry.
    private func status(_ kind: InstallKind? = .userAgent, registry: String? = "https://dev.scenery.dev")
        throws -> RunnerStatus {
        let s = try Fixtures.status(revoked)
        return RunnerStatus(schema: 1, presence: s.presence, signedIn: false, user: nil, org: nil, registry: registry,
                            daemonRunning: true, installKind: kind, mdmManaged: false, managed: s.managed,
                            lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: .revoked)
    }

    private final class Opened: @unchecked Sendable { var urls: [URL] = [] }

    private func model(_ h: FakeHandoverClient, record: EnableRecord? = nil, folder: AppFolder,
                       opened: Opened = Opened(), loginItem: LoginItemControlling = NoLoginItem())
        async throws -> (AppModel, FakeRunnerClient) {
        if let record { try EnableRecordStore(folder: folder).save(record) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         registry: URL(string: "https://app.scenery.dev")!, handover: h,
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), enableRecords: EnableRecordStore(folder: folder),
                         presentations: steadyCoordinator(), urlOpener: { opened.urls.append($0) },
                         loginItem: loginItem)
        await m.start()
        return (m, f)
    }

    // MARK: Decoding and presentation

    @Test func the_runner_fixture_decodes_as_revoked_and_needs_a_pairing() throws {
        let s = try Fixtures.status(revoked)
        #expect(s.signIn == .revoked)
        #expect(s.signInRevoked && !s.signedIn && !s.signInEnded && !s.signInUnreadable)
        #expect(s.hasRunner)
        #expect(s.registry == "https://dev.scenery.dev")
        #expect(SignInState.revoked.needsPairAgain && !SignInState.revoked.needsSignInAgain)
        #expect(!SignInState.ended.needsPairAgain && !SignInState.ok.needsPairAgain)
        #expect(StatusPresentation.accountText(s) == "Signed out by IT")
    }

    @Test func the_notice_says_it_signed_this_mac_out_and_opens_settings() throws {
        let n = try #require(SignInNotice.make(.revoked))
        #expect(n.text == "IT signed this Mac out of Scenery. Pair it again to keep syncing.")
        #expect(n.opensSettings)
    }

    @Test func settings_offers_pair_again_not_sign_in_again_for_every_install_kind() throws {
        for kind in [InstallKind.userAgent, .pkg, .brew] {
            for agent in [true, false] {
                let p = RunnerSectionPresentation.make(try status(kind), appInstalledAgent: agent, toolErrors: nil,
                                                       now: Date())
                #expect(p.pairAgainVisible, "\(kind) \(agent)")
                #expect(p.pairAgainNote == nil)
                #expect(!p.signInAgainVisible && p.signInAgainNote == nil, "a sign-in cannot bring it back")
                // Sign out (back to free mode) stays offered for the app's own agent only.
                #expect(p.signOutVisible == (agent && kind == .userAgent), "\(kind) \(agent)")
            }
        }
        // No server known: a note instead of the button (never a fallback server).
        let unknown = RunnerSectionPresentation.make(try status(registry: nil), appInstalledAgent: true,
                                                     toolErrors: nil, now: Date())
        #expect(!unknown.pairAgainVisible)
        #expect(unknown.pairAgainNote == Copy.text(.runnerPairAgainNoServer))
        // Any other state offers no pairing.
        let ended = RunnerSectionPresentation.make(try Fixtures.status("status-user-agent-sign-in-ended.json"),
                                                   appInstalledAgent: true, toolErrors: nil, now: Date())
        #expect(!ended.pairAgainVisible && ended.pairAgainNote == nil)
    }

    @Test func the_portal_link_is_the_pairing_page_on_the_runners_own_server() {
        #expect(PortalLinks.url(for: .pairDevice, registry: dev).absoluteString
                == "https://dev.scenery.dev/portal/devices?pair=1")
    }

    // MARK: Launch keeps the Mac on Teams

    @Test func launch_keeps_the_apps_own_agent_and_stays_on_teams() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status(revoked)))
        let record = EnableRecord(agentExisted: false, completed: true)
        let (m, _) = try await model(h, record: record, folder: folder)
        #expect(!h.calls.contains(.removeAgent))
        #expect(EnableRecordStore(folder: folder).load() == record, "the record stays: Sign out reads it")
        #expect(m.launchNotice == nil)
        #expect(m.isTeamsMode && m.runnerStatusKnown)
        #expect(m.signInNotice?.text == Copy.text(.signInNoticeRevoked))
        #expect(m.runnerSection?.pairAgainVisible == true)
        #expect(m.runnerSection?.signOutVisible == true)
        #expect(AppLifecyclePolicy.launchOutcome(launchedAsLoginItem: true, isTeamsMode: m.isTeamsMode,
                                                 statusKnown: m.runnerStatusKnown) == .menuBarOnly)
        #expect(!AppLifecyclePolicy.shouldUnregisterLoginItem(isTeamsMode: m.isTeamsMode, statusKnown: m.runnerStatusKnown,
                                                               loginItemRegistered: true))
    }

    // MARK: The sheet

    @Test func the_sheet_opens_and_its_link_opens_the_pairing_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let opened = Opened()
        let (m, _) = try await model(FakeHandoverClient(status: .success(try status())), folder: folder, opened: opened)
        m.requestPairAgain()
        #expect(m.presentations.current?.presentation == .pairAgain)
        #expect(m.pairingPageURL?.absoluteString == "https://dev.scenery.dev/portal/devices?pair=1")
        m.openPairingPage()
        #expect(opened.urls.map(\.absoluteString) == ["https://dev.scenery.dev/portal/devices?pair=1"])
        m.cancelPairAgain()
        #expect(m.presentations.current == nil || m.presentations.closingID != nil)
    }

    @Test func the_sheet_is_not_offered_for_any_other_state() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-sign-in-ended.json")))
        let (m, _) = try await model(h, folder: folder)
        m.requestPairAgain()
        #expect(m.presentations.current == nil)
        await m.pairAgain(code: "SCN-7X4K-9M2P")
        #expect(!h.calls.contains(.pair))
    }

    @Test func pairing_uses_the_runners_own_server_and_goes_on_like_sign_in_again() async throws {
        for kind in [InstallKind.userAgent, .pkg, .brew] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let h = FakeHandoverClient(status: .success(try status(kind)))
            h.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
            let login = FakeLoginItem()
            let (m, f) = try await model(h, folder: folder, loginItem: login)
            m.requestPairAgain()
            let inventoryReads = f.calls.filter { $0 == .inventory }.count
            await m.pairAgain(code: "  SCN-7X4K-9M2P \n")
            #expect(h.pairRequests.map(\.0) == [dev], "\(kind)")
            #expect(h.pairRequests.map(\.1) == ["SCN-7X4K-9M2P"], "trimmed")
            #expect(!h.calls.contains(.removeAgent) && !h.calls.contains(.installAgent) && !h.calls.contains(.signIn))
            #expect(m.status?.signIn == .ok)
            #expect(m.signInNotice == nil)
            #expect(m.pairError == nil && m.runnerMessage == nil)
            #expect(!m.pairRunning && !m.isBusy)
            #expect(m.presentations.current == nil || m.presentations.closingID != nil, "the sheet closes")
            #expect(f.calls.filter { $0 == .inventory }.count == inventoryReads + 1, "inventory read again")
            #expect(login.calls.last == true, "start at login is on again")
        }
    }

    @Test func an_empty_code_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try status()))
        let (m, _) = try await model(h, folder: folder)
        m.requestPairAgain()
        await m.pairAgain(code: "   ")
        #expect(!h.calls.contains(.pair))
        #expect(m.presentations.current?.presentation == .pairAgain)
    }

    @Test func a_failure_stays_in_the_sheet_with_the_runners_words() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try Fixtures.status(revoked)))
        h.pairResult = PairResult(exitCode: 1,
                                  message: "Pairing code not found. Make sure you copied it correctly from the portal.")
        let (m, _) = try await model(h, record: EnableRecord(agentExisted: false, completed: true), folder: folder)
        m.requestPairAgain()
        await m.pairAgain(code: "SCN-NOPE")
        #expect(m.pairError == "Pairing code not found. Make sure you copied it correctly from the portal.")
        #expect(m.presentations.current?.presentation == .pairAgain, "the sheet stays")
        #expect(m.signInNotice?.text == Copy.text(.signInNoticeRevoked))
        #expect(m.runnerMessage == nil)
        #expect(!h.calls.contains(.removeAgent))
        // Runner words are one plain, masked line: colour codes and a second line never reach the sheet.
        h.pairResult = PairResult(exitCode: 1, message: "\u{1B}[31mscenery: error: no code\u{1B}[0m\ntrace at /Users/ada/x")
        await m.pairAgain(code: "SCN-NOPE")
        #expect(m.pairError == "scenery: error: no code")
        // No words from the runner: the app's own.
        h.pairResult = PairResult(exitCode: 1, message: "")
        await m.pairAgain(code: "SCN-NOPE")
        #expect(m.pairError == Copy.text(.pairSheetFailed))
        // Cancel closes it and forgets the failure.
        m.cancelPairAgain()
        #expect(m.pairError == nil)
    }

    @Test func cancel_stops_a_running_pairing_and_reports_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try status()))
        let blocking = BlockingPair()
        h.pairHandle = { blocking }
        let (m, _) = try await model(h, folder: folder)
        m.requestPairAgain()
        let run = Task { await m.pairAgain(code: "SCN-7X4K-9M2P") }
        while !m.pairRunning { await Task.yield() }
        #expect(m.isBusy && m.runnerWork == .pairing)
        m.cancelPairAgain()
        await run.value
        #expect(blocking.cancelCount == 1)
        #expect(m.pairError == nil && m.runnerMessage == nil)
        #expect(!m.pairRunning && !m.isBusy)
        #expect(m.status?.signIn == .revoked, "nothing changed")
    }

    /// A user IT revoked and then reinstated: `auth pair` saves a fresh sign-in, so once paired the status reads
    /// `ok` and no "Sign in again" is needed. Had the runner still read `ended` (or `none`), "Sign in again" takes
    /// over from there.
    @Test func after_pairing_an_ended_session_is_left_to_sign_in_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try status()))
        h.statusAfterSignIn = try Fixtures.status("status-user-agent-sign-in-ended.json")
        let (m, _) = try await model(h, folder: folder)
        m.requestPairAgain()
        await m.pairAgain(code: "SCN-7X4K-9M2P")
        #expect(m.status?.signIn == .ended)
        #expect(m.signInNotice?.text == Copy.text(.signInNoticeEnded))
        #expect(m.runnerSection?.signInAgainVisible == true)
        #expect(m.runnerSection?.pairAgainVisible == false)
    }

    // MARK: The helper call

    @Test func the_helper_gets_the_code_in_its_environment_never_in_argv() async throws {
        let e = FakeExecutor(exitCode: 0, stdout: Data("Paired successfully.\n".utf8))
        let client = ProcessHandoverClient(helper: URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery"),
                                           registry: URL(string: "https://app.scenery.dev")!, executor: e,
                                           baseEnvironment: ["HOME": "/Users/ada"])
        let result = await (try client.pair(registry: dev, code: "SCN-7X4K-9M2P")).wait()
        #expect(result == PairResult(exitCode: 0, message: ""))
        let call = try #require(e.calls.first)
        #expect(call.arguments == ["auth", "pair", "--registry-url", "https://dev.scenery.dev"])
        #expect(!call.arguments.contains { $0.contains("SCN-7X4K-9M2P") })
        #expect(call.environment["SCN_PAIR_CODE"] == "SCN-7X4K-9M2P")
        #expect(call.environment["SCENERY_REGISTRY_URL"] == "https://dev.scenery.dev")
        #expect(call.timeout == 120)
    }

    @Test func a_failed_pairing_reports_the_runners_error_line() async throws {
        let stderr = "warning: something minor\nscenery: error: Pairing code has expired or was already used. "
            + "Return to the portal to generate a new one.\n"
        let e = FakeExecutor(exitCode: 1, stderr: stderr)
        let client = ProcessHandoverClient(helper: URL(fileURLWithPath: "/x/scenery"), registry: dev, executor: e,
                                           baseEnvironment: [:])
        let result = await (try client.pair(registry: dev, code: "SCN-OLD")).wait()
        #expect(result.exitCode == 1)
        #expect(result.message == "Pairing code has expired or was already used. Return to the portal to generate a new one.")
        #expect(PairResult.message(fromStderr: "  plain words \n") == "plain words")
    }
}
