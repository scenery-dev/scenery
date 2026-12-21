import Foundation
import Testing
@testable import SceneryKit

private final class Clock: @unchecked Sendable {
    var date = Date(timeIntervalSince1970: 2_000_000)
    func advance(_ s: TimeInterval) { date = date.addingTimeInterval(s) }
}

@MainActor
struct RunnerWatchModelTests {
    private func status(running: Bool, kind: InstallKind = .userAgent, signIn: SignInState = .ok) -> RunnerStatus {
        RunnerStatus(schema: 1, presence: .fullRunner, signedIn: signIn == .ok, user: "ada@example.com", org: nil,
                     registry: "https://dev.scenery.dev", daemonRunning: running, installKind: kind, mdmManaged: false,
                     managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                     daemonVersion: "2.9.0", signIn: signIn)
    }

    private func make(_ s: RunnerStatus, _ folder: AppFolder, clock: Clock,
                      restart: Result<RestartResult, RunnerError>) throws -> (AppModel, FakeHandoverClient, FakeRunnerClient) {
        let runner = try FakeRunnerClient()
        runner.restartResult = restart
        let h = FakeHandoverClient(status: .success(s))
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         appVersion: "2.9.0", handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         now: { clock.date })
        return (m, h, runner)
    }

    private func result(running: Bool, exit: Int32 = 0, reason: RestartReason = .restarted) -> RestartResult {
        RestartResult(schema: 1, restarted: exit == 0, running: running, reason: reason, installKind: .userAgent,
                      message: "", exitCode: exit)
    }

    private func restarts(_ r: FakeRunnerClient) -> Int { r.calls.filter { $0 == .restartRunner }.count }

    /// The stale banner: the status was read once while the runner was down; it is up now. A re-check clears it.
    @Test func recheckClearsAStaleStoppedState() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let clock = Clock()
        let (m, h, _) = try make(status(running: false, kind: .brew), folder, clock: clock, restart: .success(result(running: true)))
        await m.start()
        #expect(m.runnerListNotice?.text == Copy.text(.runnerNoticeStopped))
        h.statusResult = .success(status(running: true, kind: .brew))
        await m.checkRunner()
        #expect(m.status?.daemonRunning == true)
        #expect(m.runnerListNotice == nil)
    }

    @Test func downRunnerIsStartedWithBackoffThenBannerShows() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let clock = Clock()
        let (m, _, r) = try make(status(running: false), folder, clock: clock, restart: .success(result(running: false, exit: 1, reason: .failed)))
        await m.start()
        // Not eligible-to-banner while attempts are pending.
        #expect(m.runnerListNotice == nil)
        #expect(await m.checkRunner() == 5)
        #expect(restarts(r) == 0)
        clock.advance(5)
        #expect(await m.checkRunner() == 30)
        #expect(restarts(r) == 1)
        #expect(m.runnerListNotice == nil)
        clock.advance(10)
        await m.checkRunner()
        #expect(restarts(r) == 1)
        clock.advance(30)
        #expect(await m.checkRunner() == 120)
        #expect(restarts(r) == 2)
        clock.advance(120)
        #expect(await m.checkRunner() == 30)
        #expect(restarts(r) == 3)
        #expect(m.runnerListNotice?.text == Copy.text(.runnerNoticeStopped))
        // Gave up: never again.
        clock.advance(10_000)
        await m.checkRunner()
        #expect(restarts(r) == 3)
    }

    @Test func aStartThatWorksHidesEverything() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let clock = Clock()
        let (m, h, r) = try make(status(running: false), folder, clock: clock, restart: .success(result(running: true)))
        await m.start()
        await m.checkRunner()
        clock.advance(5)
        h.statusResult = .success(status(running: true))
        await m.checkRunner()
        #expect(restarts(r) == 0)
        #expect(m.recovery.phase == .running)
        #expect(m.runnerListNotice == nil)
    }

    @Test func neverStartsWhenNotSignedInOrBrewOrFree() async throws {
        for s in [status(running: false, signIn: SignInState.none), status(running: false, kind: .brew)] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let clock = Clock()
            let (m, _, r) = try make(s, folder, clock: clock, restart: .success(result(running: true)))
            await m.start()
            clock.advance(1000)
            await m.checkRunner()
            clock.advance(1000)
            await m.checkRunner()
            #expect(restarts(r) == 0)
        }
    }

    @Test func aRefusedStartStopsAtOnce() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let clock = Clock()
        let (m, _, r) = try make(status(running: false), folder, clock: clock,
                                 restart: .success(result(running: false, exit: 2, reason: .notInstalled)))
        await m.start()
        await m.checkRunner()
        clock.advance(5)
        await m.checkRunner()
        #expect(restarts(r) == 1)
        #expect(m.recovery.phase == .gaveUp)
        #expect(m.runnerListNotice?.text == Copy.text(.runnerNoticeStopped))
    }
}

/// The status the VM gave with the daemon down (`scenery status --json`): full runner, user agent, daemon not
/// running, and a sign-in the runner could not read.
@MainActor
struct RunnerDownOnVMTests {
    private func vmStatus(signIn: SignInState) -> RunnerStatus {
        RunnerStatus(schema: 1, presence: .fullRunner, signedIn: false, user: nil, org: nil,
                     registry: "https://dev.scenery.dev", daemonRunning: false, installKind: .userAgent,
                     mdmManaged: false, managed: ManagedCounts(skills: 7, plugins: 0, mcp: 0),
                     lastSync: "2026-12-21T15:31:49+00:00", backupLocation: nil, daemonVersion: "2.9.1",
                     signIn: signIn)
    }

    @Test func unreadableSignInWithDaemonDownIsStillEligible() {
        #expect(AppModel.startEligible(vmStatus(signIn: .unreadable)))
        #expect(AppModel.startEligible(vmStatus(signIn: .missing)))
        #expect(!AppModel.startEligible(vmStatus(signIn: SignInState.none)))
    }

    @Test func attemptsRunAndNoSignInNoticeHidesTheStoppedBanner() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let box = ClockBox()
        let runner = try FakeRunnerClient()
        runner.restartResult = .success(RestartResult(schema: 1, restarted: false, running: false, reason: .failed,
                                                      installKind: .userAgent, message: "", exitCode: 1))
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         appVersion: "2.9.1", handover: FakeHandoverClient(status: .success(vmStatus(signIn: .unreadable))),
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(), now: { box.date })
        await m.start()
        #expect(await m.checkRunner() == 5)
        #expect(m.signInNotice == nil)
        box.date = box.date.addingTimeInterval(5)
        #expect(await m.checkRunner() == 30)
        #expect(runner.calls.filter { $0 == .restartRunner }.count == 1)
        #expect(m.runnerListNotice == nil)
        box.date = box.date.addingTimeInterval(30)
        await m.checkRunner()
        box.date = box.date.addingTimeInterval(120)
        await m.checkRunner()
        #expect(runner.calls.filter { $0 == .restartRunner }.count == 3)
        #expect(m.runnerListNotice?.text == Copy.text(.runnerNoticeStopped))
    }
}

private final class ClockBox: @unchecked Sendable { var date = Date(timeIntervalSince1970: 3_000_000) }

@MainActor
struct RunnerRefreshHookTests {
    /// The toolbar Refresh starts a new cycle after the app gave up, and asks for a check.
    @Test func refreshResetsAGivenUpCycleAndRequestsACheck() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = try FakeRunnerClient()
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: FakeHandoverClient(status: .failure(.helperMissing)),
                         presentations: steadyCoordinator())
        var asked = 0
        m.onRunnerRefresh = { asked += 1 }
        _ = m.recovery.observe(now: Date(), running: false, eligible: true)
        #expect(m.recovery.phase == .starting(attempt: 1))
        m.userRefreshedRunner()
        #expect(m.recovery.phase == .running && asked == 1)
    }
}
