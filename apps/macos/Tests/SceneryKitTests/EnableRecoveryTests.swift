import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!
private let installArgv = ["daemon", "install"]
private let loginArgv = ["auth", "login", "--registry-url", "https://app.scenery.dev"]
private let removeArgv = ["daemon", "uninstall", "--json"]
private let statusArgv = ["status", "--json"]
private let bundle = URL(fileURLWithPath: "/Applications/Scenery.app")

private func tempHome() throws -> URL {
    let home = FileManager.default.temporaryDirectory.appendingPathComponent("scenery-home-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    return home
}

private func agentPlist(_ home: URL) -> URL {
    home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist")
}

private func writeAgent(_ home: URL) {
    let url = agentPlist(home)
    try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    try? Data().write(to: url)
}

/// The real client over a helper that answers like the runner for `home`.
private func process(_ home: URL, _ e: CommandExecutor) -> ProcessHandoverClient {
    ProcessHandoverClient(helper: helper, registry: registry, executor: e, baseEnvironment: ["HOME": home.path])
}

struct EnableRecordStoreTests {
    @Test func save_load_clear_and_read_creates_nothing() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let store = EnableRecordStore(folder: folder)
        #expect(store.load() == nil)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
        try store.save(EnableRecord(agentExisted: false))
        #expect(EnableRecordStore(folder: folder).load()?.agentExisted == false)
        try store.clear()
        #expect(store.load() == nil)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
    }
}

@MainActor
struct EnableRecordFlowTests {
    private func model(_ client: HandoverClient, _ store: EnableRecordStore, home: URL) -> EnableModel {
        EnableModel(client: client, bundleURL: bundle, home: home, records: store, signInRetryDelay: 1_000_000)
    }

    @Test func record_is_written_before_install_and_kept_on_success_when_the_app_installed_it() async throws {
        let home = try tempHome()
        let folder = tempFolder()
        defer { try? FileManager.default.removeItem(at: home); cleanUp(folder) }
        let store = EnableRecordStore(folder: folder)
        let seenAtInstall = Counter()
        let e = ScriptedExecutor(runnerAnswering(home: home) { args in
            if args == installArgv, store.load()?.agentExisted == false { _ = seenAtInstall.next() }
            return output(0)
        })
        let m = model(process(home, e), store, home: home)
        await m.signIn()
        #expect(m.phase == .done)
        #expect(seenAtInstall.next() == 1, "the record existed when daemon install ran")
        #expect(store.load()?.agentExisted == false, "kept: it is how sign out knows the app installed the agent")
        #expect(store.load()?.completed == true, "a finished Enable is marked completed")
    }

    @Test func removed_agent_clears_the_record() async throws {
        let home = try tempHome()
        let folder = tempFolder()
        defer { try? FileManager.default.removeItem(at: home); cleanUp(folder) }
        let store = EnableRecordStore(folder: folder)
        let e = ScriptedExecutor(runnerAnswering(home: home) { args in args.first == "auth" ? output(1) : output(0) })
        let m = model(process(home, e), store, home: home)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, loginArgv, removeArgv])
        #expect(store.load() == nil)
    }

    /// The first removal fails (the record stays); the plist the app wrote
    /// is now there. A second try must still treat the agent as the app's.
    @Test func retry_uses_the_record_not_the_plist() async throws {
        let home = try tempHome()
        let folder = tempFolder()
        defer { try? FileManager.default.removeItem(at: home); cleanUp(folder) }
        let store = EnableRecordStore(folder: folder)
        let removals = Counter()
        let e = ScriptedExecutor(runnerAnswering(home: home) { args in
            switch args {
            case installArgv: writeAgent(home); return output(0)
            case loginArgv: return output(1)
            case removeArgv: return removals.next() == 0 ? output(1, stderr: "busy") : output(0)
            default: return output(1)
            }
        })
        let m = model(process(home, e), store, home: home)
        await m.signIn()
        #expect(m.phase == .failed(Copy.text(.enableRemoveFailed)))
        #expect(store.load()?.agentExisted == false)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, loginArgv, removeArgv, installArgv, loginArgv, removeArgv])
        #expect(m.phase == .failed(Copy.text(.enableSignInFailed)))
        #expect(store.load() == nil)
    }

    @Test func agent_that_existed_is_left_and_record_cleared() async throws {
        let home = try tempHome()
        let folder = tempFolder()
        defer { try? FileManager.default.removeItem(at: home); cleanUp(folder) }
        writeAgent(home)
        let store = EnableRecordStore(folder: folder)
        let e = ScriptedExecutor(runnerAnswering(home: home) { args in args.first == "auth" ? output(1) : output(0) })
        let m = model(process(home, e), store, home: home)
        await m.signIn()
        #expect(!e.calls.contains(removeArgv))
        #expect(m.phase == .failed(Copy.text(.enableSignInFailedKept)))
        #expect(store.load() == nil)
    }

    /// `auth login` already exited 0 when Cancel lands: that is a success.
    @Test func cancel_after_login_succeeded_is_success() async throws {
        let home = try tempHome()
        let folder = tempFolder()
        defer { try? FileManager.default.removeItem(at: home); cleanUp(folder) }
        let store = EnableRecordStore(folder: folder)
        let e = ScriptedExecutor(runnerAnswering(home: home) { args in
            guard args.first == "auth" else { return output(0) }
            _ = await untilCancelled()
            return output(0)
        })
        let m = model(process(home, e), store, home: home)
        let running = Task { await m.signIn() }
        #expect(await eventually { m.phase == .waitingForBrowser })
        m.cancel()
        await running.value
        #expect(m.phase == .done)
        #expect(!e.calls.contains(removeArgv))
        #expect(store.load()?.agentExisted == false)
    }
}

@MainActor
struct EnableLaunchRecoveryTests {
    private func model(_ h: FakeHandoverClient, _ folder: AppFolder, fallback: RunnerStatusSource? = nil,
                       timeout: UInt64 = 5_000_000_000) -> AppModel {
        AppModel(runner: try! FakeRunnerClient(), scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 handover: h, bundleURL: bundle, home: URL(fileURLWithPath: "/Users/ada"),
                 enableRecords: EnableRecordStore(folder: folder), fallbackStatus: fallback, statusTimeout: timeout)
    }

    private func saveScan(_ folder: AppFolder) throws {
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-unmanaged.json"), raw: try Fixtures.data("inventory-unmanaged.json")))
    }

    @Test func leftover_record_not_signed_in_removes_agent_and_stays_free() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try saveScan(folder)
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .userAgent)))
        h.statusAfterRemove = makeStatus(presence: .freeMode)
        let m = model(h, folder)
        await m.start()
        #expect(h.calls == [.status, .removeAgent, .status])
        #expect(m.route == .results)
        #expect(m.managementAllowed && m.enableVisible)
        #expect(m.launchNotice == Copy.text(.enableLeftoverRemoved))
        #expect(EnableRecordStore(folder: folder).load() == nil)
        #expect(!h.calls.contains(.fullUninstall))
    }

    @Test func leftover_record_removal_fails_still_free_mode() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .userAgent)))
        h.removeResult = AgentRemoval(schema: 1, removed: false, presence: .fullRunner, message: "failed", exitCode: 1)
        let m = model(h, folder)
        await m.start()
        #expect(m.route == .welcome)
        #expect(m.managementAllowed && m.enableVisible)
        #expect(m.launchNotice == Copy.text(.enableLeftoverNotRemoved))
        #expect(EnableRecordStore(folder: folder).load() != nil, "kept to try again next launch")
    }

    /// Exit 1 with presence `free_mode` (plist gone, job still loaded) is a
    /// failure: the record stays, the notice says so, the next launch retries.
    @Test func leftover_removal_exit_1_keeps_the_record_whatever_presence_says() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-not-signed-in.json")))
        h.removeResult = try RunnerJSON.decoder().decode(AgentRemoval.self, from: Data(failedRemovalJSON.utf8))
        h.removeResult.exitCode = 1
        let m = model(h, folder)
        await m.start()
        #expect(h.calls == [.status, .removeAgent])
        #expect(m.launchNotice == Copy.text(.enableLeftoverNotRemoved))
        #expect(EnableRecordStore(folder: folder).load() != nil)
        // Next launch tries again.
        let again = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-not-signed-in.json")))
        again.removeResult = try Fixtures.removal("remove-agent-removed.json")
        await model(again, folder).start()
        #expect(again.calls.contains(.removeAgent))
        #expect(EnableRecordStore(folder: folder).load() == nil)
    }

    @Test func leftover_nothing_to_remove_says_so() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-not-signed-in.json")))
        h.removeResult = try Fixtures.removal("remove-agent-nothing.json")
        let m = model(h, folder)
        await m.start()
        #expect(m.launchNotice == Copy.text(.enableLeftoverNothing))
        #expect(m.launchNotice != Copy.text(.enableLeftoverRemoved))
        #expect(EnableRecordStore(folder: folder).load() == nil)
    }

    /// Exit 2: the agent is not the app's (pkg or brew). The record goes, no removal is claimed.
    @Test func leftover_refused_clears_without_claiming() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-not-signed-in.json")))
        h.removeResult = try Fixtures.removal("remove-agent-refused.json")
        #expect(h.removeResult.exitCode == 2)
        let m = model(h, folder)
        await m.start()
        #expect(h.calls == [.status, .removeAgent])
        #expect(m.launchNotice == nil)
        #expect(EnableRecordStore(folder: folder).load() == nil)
    }

    @Test func leftover_record_signed_in_is_kept_and_shows_status() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = model(h, folder)
        await m.start()
        #expect(h.calls == [.status])
        #expect(m.route == .results)
        #expect(m.launchNotice == nil)
        #expect(EnableRecordStore(folder: folder).load()?.agentExisted == false)
    }

    @Test func leftover_record_for_an_existing_agent_removes_nothing() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: true))
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let m = model(h, folder)
        await m.start()
        #expect(h.calls == [.status])
        #expect(m.route == .results)
        #expect(EnableRecordStore(folder: folder).load() == nil)
    }

    @Test func slow_status_falls_back_to_the_plist_answer() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let slow = FakeHandoverClient(status: .success(makeStatus(presence: .none)))
        slow.statusDelay = 3_000_000_000
        let fallback = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let m = model(slow, folder, fallback: fallback, timeout: 50_000_000)
        let start = Date()
        await m.start()
        #expect(Date().timeIntervalSince(start) < 2)
        #expect(fallback.calls == [.status])
        #expect(m.route == .results)
    }

    /// The runner's status is too slow: the plist fallback routes the
    /// launch, but it does not know whether the runner is signed in, so the
    /// agent is left alone and the record kept for the next launch.
    @Test func leftover_record_with_slow_status_removes_nothing() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let slow = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .userAgent)))
        slow.statusDelay = 3_000_000_000
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        writeAgent(home)
        let fallback = PlistStatusFallback(home: home, systemPlist: home.appendingPathComponent("none.plist"))
        let m = model(slow, folder, fallback: fallback, timeout: 50_000_000)
        await m.start()
        #expect(!slow.calls.contains(.removeAgent))
        #expect(m.status?.detailsKnown == false)
        #expect(m.launchNotice == nil)
        #expect(EnableRecordStore(folder: folder).load() != nil, "kept for the next launch")
    }

    /// `status` fails outright: the same, through the fallback.
    @Test func leftover_record_with_failed_status_removes_nothing() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try EnableRecordStore(folder: folder).save(EnableRecord(agentExisted: false))
        let failing = FakeHandoverClient(status: .failure(.unreadableOutput(exitCode: 1, stderr: "boom")))
        let fallback = FakeHandoverClient(status: .success(
            RunnerStatus(schema: 1, presence: .fullRunner, signedIn: false, user: nil, org: nil, registry: nil,
                         daemonRunning: false, installKind: .userAgent, mdmManaged: false,
                         managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                         detailsKnown: false)))
        let m = model(failing, folder, fallback: fallback)
        await m.start()
        #expect(failing.calls == [.status])
        #expect(fallback.calls == [.status])
        #expect(m.route == .results)
        #expect(EnableRecordStore(folder: folder).load() != nil)

        // Next launch, the runner answers: not signed in, so the agent goes.
        let next = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-not-signed-in.json")))
        next.statusAfterRemove = try Fixtures.status("status-free-mode.json")
        let m2 = model(next, folder)
        await m2.start()
        #expect(next.calls == [.status, .removeAgent, .status])
        #expect(m2.launchNotice == Copy.text(.enableLeftoverRemoved))
        #expect(EnableRecordStore(folder: folder).load() == nil)
    }

    @Test func starting_state_is_shown_until_status_is_known() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = model(FakeHandoverClient(status: .success(makeStatus())), folder)
        #expect(m.isStarting)
        #expect(Copy.text(.checkingThisMac) == "Checking this Mac…")
        await m.start()
        #expect(!m.isStarting)
    }

    /// Quit while the browser sign-in waits: `auth login` is stopped and
    /// the agent the app installed is removed before the app exits.
    @Test func quit_during_sign_in_undoes() async throws {
        let home = try tempHome()
        let folder = tempFolder()
        defer { try? FileManager.default.removeItem(at: home); cleanUp(folder) }
        try saveScan(folder)
        let e = ScriptedExecutor(runnerAnswering(home: home) { args in args.first == "auth" ? await untilCancelled() : output(0) })
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder), handover: process(home, e), bundleURL: bundle,
                         home: home, enableRecords: EnableRecordStore(folder: folder))
        await m.start()
        m.openEnable()
        let running = Task { await m.signInForSync() }
        #expect(await eventually { m.enable?.phase == .waitingForBrowser })
        let finished = await m.prepareToQuit(enableTimeout: 3, commandTimeout: 3)
        #expect(finished)
        await running.value
        #expect(e.calls == [statusArgv, statusArgv, installArgv, loginArgv, removeArgv, statusArgv])
        #expect(EnableRecordStore(folder: folder).load() == nil)
    }

    @Test func quit_with_nothing_running_returns_at_once() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = model(FakeHandoverClient(status: .success(makeStatus())), folder)
        await m.start()
        #expect(await m.prepareToQuit(enableTimeout: 3, commandTimeout: 3))
    }
}

@MainActor
struct FullRunnerRestoreFailureTests {
    @Test func non_zero_exit_rechecks_status_rescans_and_explains() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-unmanaged.json"), raw: try Fixtures.data("inventory-unmanaged.json")))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        h.uninstallResult = .success(output(1, stdout: "Restored 3 skills.", stderr: "failed to stop the daemon"))
        let runner = try FakeRunnerClient()
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: bundle, home: URL(fileURLWithPath: "/Users/ada"))
        await m.start()
        await m.runFullRunnerRestore()
        #expect(h.calls.filter { $0 == .status }.count == 2)
        #expect(runner.calls == [.inventory])
        #expect(m.actionMessage == "Restore original setup did not finish. The list is updated.")
        // The runner's own words and exit code stay on screen (the details are open on a failure).
        let outcome = try #require(m.uninstallOutcome)
        #expect(outcome.text.contains("failed to stop the daemon") && outcome.exitCode == 1)
    }
}

struct PkgStatusTests {
    @Test func pkg_without_mdm_hides_restore() {
        let s = makeStatus(presence: .fullRunner, installKind: .pkg, mdm: false)
        #expect(!LaunchRouter.restoreOnFullRunnerVisible(s))
        #expect(LaunchRouter.restoreOnFullRunnerVisible(makeStatus(presence: .fullRunner, installKind: .userAgent)))
        #expect(Copy.text(.statusManagedByIT) == "IT controls Scenery on this Mac. To remove it, ask IT.")
        #expect(Copy.text(.statusRestoreConfirmBody).contains("data folder"))
    }
}

struct RegistryOverrideTests {
    @Test func only_scenery_dev_hosts_are_accepted() {
        #expect(AppConfig.registry(override: "https://dev.scenery.dev").absoluteString == "https://dev.scenery.dev")
        #expect(AppConfig.registry(override: "https://scenery.dev").absoluteString == "https://scenery.dev")
        #expect(AppConfig.registry(override: "https://demo.scenery.dev/").host == "demo.scenery.dev")
        for hostile in ["https://scenery.dev.evil.com", "https://evil.com/?scenery.dev", "http://dev.scenery.dev",
                        "https://app.scenery.dev@evil.com", "https://user:pw@app.scenery.dev",
                        "https://dev.scenery.dev:8443", "https://18.189.88.187", "https://evilscenery.dev",
                        "https://evil.com#.scenery.dev", "https://evil.com%2F.scenery.dev", "https://a..scenery.dev", "https://dev.scenery.dev/evil?x=1", "https://dev.scenery.dev.",
                        "HTTPS://evil.com"] {
            #expect(AppConfig.registry(override: hostile) == AppConfig.defaultRegistry, "\(hostile)")
        }
    }

    @MainActor
    @Test func non_prod_registry_is_named() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let dev = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                           appState: AppStateStore(folder: folder), registry: URL(string: "https://dev.scenery.dev")!)
        #expect(dev.registryNotice == "Uses https://dev.scenery.dev")
        let prod = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                            appState: AppStateStore(folder: folder))
        #expect(prod.registryNotice == nil)
    }
}
