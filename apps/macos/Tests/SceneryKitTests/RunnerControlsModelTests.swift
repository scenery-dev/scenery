import Foundation
import Testing
@testable import SceneryKit

private let bundle = URL(fileURLWithPath: "/Applications/Scenery.app")
private let devRegistry = "https://dev.scenery.dev"

@MainActor
private struct Rig {
    let folder: AppFolder
    let handover: FakeHandoverClient
    let runner: FakeRunnerClient
    let model: AppModel

    init(status file: String, record: EnableRecord? = nil, scan: Bool = false) throws {
        folder = tempFolder()
        if scan {
            _ = try ScanStore(folder: folder).save(InventorySnapshot(
                inventory: try Fixtures.inventory("inventory-unmanaged.json"),
                raw: try Fixtures.data("inventory-unmanaged.json")))
        }
        if let record { try EnableRecordStore(folder: folder).save(record) }
        handover = FakeHandoverClient(status: .success(try Fixtures.status(file)))
        runner = try FakeRunnerClient()
        // The app's own registry differs from the status registry on purpose.
        model = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         registry: URL(string: "https://app.scenery.dev")!, handover: handover, bundleURL: bundle,
                         home: URL(fileURLWithPath: "/Users/ada"), enableRecords: EnableRecordStore(folder: folder))
    }

    /// A second launch over the same app folder.
    func relaunch(status file: String) throws -> (FakeHandoverClient, AppModel) {
        let h = FakeHandoverClient(status: .success(try Fixtures.status(file)))
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: bundle, home: URL(fileURLWithPath: "/Users/ada"),
                         enableRecords: EnableRecordStore(folder: folder))
        return (h, m)
    }

    var records: EnableRecordStore { EnableRecordStore(folder: folder) }
    func statusCalls() -> Int { handover.calls.filter { $0 == .status }.count }
}

private func ok(_ revoked: Bool = true, signedOut: Bool = true, exit: Int32 = 0, message: String = "m") -> SignOutResult {
    SignOutResult(schema: 1, signedOut: signedOut, sessionRevoked: revoked, daemonNotified: true,
                  registry: devRegistry, message: message, exitCode: exit)
}

private func restarted(running: Bool = true, exit: Int32 = 0, message: String = "m") -> RestartResult {
    RestartResult(schema: 1, restarted: true, running: running, reason: .restarted, installKind: .userAgent,
                  message: message, exitCode: exit)
}

@MainActor
struct RunnerControlsModelTests {
    @Test func free_mode_runs_no_runner_command() async throws {
        let r = try Rig(status: "status-none.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        let handoverBefore = r.handover.calls
        await r.model.refreshRunner()
        await r.model.runCheck()
        await r.model.restartRunner()
        await r.model.signOut()
        #expect(r.runner.calls.isEmpty)
        #expect(r.handover.calls == handoverBefore)
        #expect(r.model.runnerSection == nil)
        #expect(!r.model.runnerControlsVisible)
    }

    @Test func check_runs_doctor_with_the_status_registry_then_sync_status() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        r.runner.doctorResult = .success(try Fixtures.doctor("doctor-signed-in.json"))
        r.runner.syncStatusResult = .success(try Fixtures.syncStatus("sync-status-signed-in.json"))
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.runCheck()
        #expect(r.runner.calls.filter { $0 != .inventory } == [.doctor(devRegistry), .syncStatus])
        #expect(r.model.runnerCheck != nil)
        #expect(r.model.runnerSync?.toolErrorCount == 1)
        #expect(r.model.runnerWork == nil)
        #expect(!r.model.isBusy)
    }

    @Test func check_failure_ends_cleanly_with_a_message() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        r.runner.doctorResult = .failure(.unreadableOutput(exitCode: 1, stderr: "x"))
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.runCheck()
        #expect(r.model.runnerWork == nil && !r.model.isBusy)
        #expect(r.model.runnerMessage == Copy.message(for: .unreadableOutput(exitCode: 1, stderr: "x")))
        #expect(r.model.runnerCheck == nil)
    }

    /// The check runs only against a server `AppConfig.validRegistry` accepts; anything else never reaches the
    /// runner and the page says why.
    @Test func check_never_runs_doctor_with_an_invalid_server() async throws {
        let data = try Fixtures.data("status-user-agent-signed-in.json")
        for bad in ["--help", "https://evil.example.com", "http://dev.scenery.dev", "https://dev.scenery.dev/x?y=1"] {
            let r = try Rig(status: "status-user-agent-signed-in.json")
            defer { cleanUp(r.folder) }
            let text = String(decoding: data, as: UTF8.self)
                .replacingOccurrences(of: "\"https://dev.scenery.dev\"", with: "\"\(bad)\"")
            r.handover.statusResult = .success(try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(text.utf8)))
            r.runner.doctorResult = .success(try Fixtures.doctor("doctor-signed-in.json"))
            await r.model.start()
            await r.model.launchScanTask?.value
            await r.model.runCheck()
            #expect(!r.runner.calls.contains { if case .doctor = $0 { return true } else { return false } }, "\(bad)")
            #expect(r.model.runnerMessage == Copy.text(.runnerCheckNoServer), "\(bad)")
            #expect(r.model.runnerCheck == nil && r.model.runnerWork == nil && !r.model.isBusy)
        }
    }

    @Test func restart_reads_status_after_and_blocks_other_actions() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        let gate = RestartGate()
        r.runner.restartResult = .success(restarted())
        r.runner.restartGate = gate
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        let before = r.statusCalls()
        let task = Task { await r.model.restartRunner() }
        #expect(await eventually { r.model.runnerWork == .restarting })
        #expect(r.model.isBusy)
        await r.model.runCheck()
        #expect(r.runner.calls.filter { $0 != .inventory } == [.restartRunner])
        gate.open()
        await task.value
        #expect(r.statusCalls() == before + 1)
        #expect(r.model.runnerWork == nil && !r.model.isBusy)
        #expect(r.model.runnerMessage == "The runner was restarted.")
    }

    @Test func restart_outcomes_follow_the_exit_code() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        r.runner.restartResult = .success(restarted(running: false))
        await r.model.restartRunner()
        #expect(r.model.runnerMessage == Copy.text(.runnerRestartNotAnswering))
        // A failure is told in the app's own words, never the runner's message.
        for (reason, exit, want) in [
            (RestartReason.failed, Int32(1), Copy.text(.runnerRestartFailedPlain)),
            (.unknown, 1, Copy.text(.runnerRestartFailedPlain)),
            (.notInstalled, 2, Copy.text(.runnerRestartNotInstalled)),
            (.brew, 2, Copy.text(.runnerBrewRestartHint) + " " + Copy.text(.runnerBrewRestartCommand)),
        ] {
            r.runner.restartResult = .success(RestartResult(
                schema: 1, restarted: false, running: false, reason: reason, installKind: .userAgent,
                message: "Scenery could not be restarted. Run scenery daemon install.", exitCode: exit))
            await r.model.restartRunner()
            #expect(r.model.runnerMessage == want, "\(reason)")
            #expect(r.model.runnerMessage?.contains("scenery daemon") == false)
        }
        r.runner.restartResult = .failure(.rootRefused)
        await r.model.restartRunner()
        #expect(r.model.runnerWork == nil)
        #expect(r.model.runnerMessage == Copy.message(for: .rootRefused))
    }

    @Test func restart_hidden_for_brew_does_nothing() async throws {
        let r = try Rig(status: "status-brew-old-daemon.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.restartRunner()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty)
    }

    @Test func sign_out_passes_the_status_registry() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok())
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.signOut()
        #expect(r.runner.calls.filter { $0 != .inventory } == [.signOut(devRegistry)])
        #expect(r.model.launchNotice == Copy.text(.runnerSignedOut), "shown on whichever screen the user lands on")
        #expect(r.model.runnerMessage == nil)
    }

    @Test func sign_out_removes_only_the_agent_the_app_installed() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok())
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.records.load() != nil, "kept while signed in")
        await r.model.signOut()
        #expect(r.handover.calls.contains(.removeAgent))
        #expect(r.records.load() == nil)
        #expect(!r.model.handedOver)
        #expect(r.model.status?.hasRunner == false)
        #expect(r.model.route == LaunchRouter.route(status: r.model.status, saved: r.model.saved, teamsMode: r.model.status?.hasRunner == true))
        #expect(r.model.route == .results)
    }

    /// A runner the app did not install (hand-run `daemon install`) offers no
    /// Sign out: the app could not sign the Mac back in afterwards.
    @Test func sign_out_keeps_an_agent_the_app_did_not_install() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok())
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.runnerSection?.signOutVisible == false)
        r.model.requestSignOut()
        #expect(r.model.presentations.current == nil)
        await r.model.signOut()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty)
        #expect(!r.handover.calls.contains(.removeAgent))
        #expect(r.model.route == .results)
    }

    @Test func brew_signed_out_keeps_runner_section_without_sign_out() async throws {
        let r = try Rig(status: "status-brew-old-daemon.json")
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok())
        let notSignedIn = try JSONSerialization.jsonObject(
            with: try Fixtures.data("status-brew-old-daemon.json")) as! [String: Any]
        var edited = notSignedIn
        edited["signed_in"] = false
        let status = try RunnerJSON.decoder().decode(
            RunnerStatus.self, from: JSONSerialization.data(withJSONObject: edited))
        r.runner.onSignOut = { r.handover.statusResult = .success(status) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.runnerSection?.signOutVisible == false, "Homebrew's runner: no Sign out")
        await r.model.signOut()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty)
        #expect(!r.handover.calls.contains(.removeAgent))
        #expect(r.model.runnerControlsVisible)
        #expect(r.model.runnerSection?.signOutVisible == false)
        #expect(r.model.route == .results)
    }

    @Test func sign_out_offline_says_so() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok(false))
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.signOut()
        #expect(r.model.launchNotice == "Signed out on this Mac. The session on the server ends when it expires.")
    }

    @Test func sign_out_when_not_signed_in_still_finishes() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok(false, signedOut: false))
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.signOut()
        #expect(r.model.launchNotice == Copy.text(.runnerSignedOutNotSignedIn))
        #expect(r.handover.calls.contains(.removeAgent))
    }

    @Test func sign_out_agent_removal_failure_keeps_record() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok())
        r.handover.removeResult = AgentRemoval(schema: 1, removed: false, presence: .fullRunner, message: "x", exitCode: 1)
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.signOut()
        #expect(r.records.load() != nil)
        #expect(r.model.launchNotice == Copy.text(.runnerSignedOutAgentKept))
    }

    @Test func sign_out_that_could_not_read_its_data_changes_nothing() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok(false, signedOut: false, exit: 1, message: "unreadable"))
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        let before = r.handover.calls
        await r.model.signOut()
        #expect(r.handover.calls == before)
        #expect(r.records.load() != nil)
        #expect(r.model.route == .results)
        #expect(r.model.runnerMessage == Copy.format(.runnerSignOutFailed, "unreadable"))
        #expect(r.model.runnerWork == nil)
    }

    @Test func a_sign_out_failure_shows_one_plain_masked_line() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok(false, signedOut: false, exit: 1,
                                              message: "\u{1B}[1mcannot open /Users/ada/Library/db\u{1B}[0m\nsecond line"))
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.signOut()
        #expect(r.model.runnerMessage == Copy.format(.runnerSignOutFailed, "cannot open ~/Library/db"))
        r.runner.signOutResult = .success(ok(false, signedOut: false, exit: 1, message: " \u{1B}[0m\n"))
        await r.model.signOut()
        #expect(r.model.runnerMessage == Copy.text(.runnerSignOutFailedPlain))
    }

    @Test func sign_out_thrown_error_changes_nothing() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .failure(.unreadableOutput(exitCode: 2, stderr: ""))
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        let before = r.handover.calls
        await r.model.signOut()
        #expect(r.handover.calls == before)
        #expect(r.records.load() != nil)
        #expect(r.model.route == .results)
        #expect(r.model.runnerMessage == Copy.message(for: .unreadableOutput(exitCode: 2, stderr: "")))
        #expect(r.model.runnerWork == nil && !r.model.isBusy)
    }

    @Test func sign_out_is_not_runnable_without_a_valid_runner_registry() async throws {
        let base = try Fixtures.status("status-user-agent-signed-in.json")
        func with(_ registry: String?) -> RunnerStatus {
            RunnerStatus(schema: 1, presence: base.presence, signedIn: base.signedIn, user: base.user, org: base.org,
                         registry: registry, daemonRunning: base.daemonRunning, installKind: base.installKind,
                         mdmManaged: false, managed: base.managed, lastSync: base.lastSync, backupLocation: nil,
                         daemonVersion: base.daemonVersion, signIn: base.signIn)
        }
        for registry in ["https://evil.example.com", "http://dev.scenery.dev", "https://scenery.dev.evil.com"] as [String?] {
            let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
            defer { cleanUp(r.folder) }
            r.handover.statusResult = .success(with(registry))
            await r.model.start()
            await r.model.launchScanTask?.value  // the launch scan runs on its own now
            #expect(r.model.runnerSection?.signOutVisible == true)
            #expect(r.model.runnerSection?.signOutNote == Copy.text(.runnerSignOutNoServer), "\(String(describing: registry))")
            r.model.requestSignOut()
            #expect(r.model.presentations.current?.presentation != .signOutConfirm)
            await r.model.signOut()
            #expect(!r.runner.calls.contains { if case .signOut = $0 { return true } else { return false } })
        }
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.runnerSection?.signOutNote == nil)
    }

    @Test func sign_out_confirmation_says_the_runner_is_removed() async throws {
        let mine = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(mine.folder) }
        await mine.model.start()
        await mine.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(mine.model.runnerSection?.signOutVisible == true)
        mine.model.requestSignOut()
        #expect(mine.model.presentations.current?.presentation == .signOutConfirm)
        #expect(mine.model.signOutConfirmation.message == Copy.text(.signOutConfirmBody))
        #expect(mine.model.signOutConfirmation.confirmLabel == Copy.text(.signOutConfirmButton))
    }

    @Test func settings_opens_over_the_main_window() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.route == .results)
        #expect(r.model.canOpenSettings)
        var opened = 0
        r.model.onOpenSettings = { opened += 1 }
        r.model.openSettings()
        // The Settings window opens; the main window stays as it is.
        #expect(opened == 1 && r.model.route == .results)
    }

    @Test func launch_with_kept_record_and_signed_in_writes_nothing() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        func listing() -> [String: Data] {
            let names = (try? FileManager.default.contentsOfDirectory(atPath: r.folder.url.path)) ?? []
            return Dictionary(uniqueKeysWithValues: names.map {
                ($0, (try? Data(contentsOf: r.folder.url.appendingPathComponent($0))) ?? Data())
            })
        }
        let before = listing()
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(listing().filter { $0.key != "last-inventory.json" } == before, "only the first scan's saved list is new")
        #expect(r.records.load()?.agentExisted == false)
        #expect(r.model.route == .results)
    }

    // MARK: Fix round 1

    private func edited(_ file: String, _ change: (inout [String: Any]) -> Void) throws -> RunnerStatus {
        var object = try JSONSerialization.jsonObject(with: try Fixtures.data(file)) as! [String: Any]
        change(&object)
        return try RunnerJSON.decoder().decode(RunnerStatus.self, from: JSONSerialization.data(withJSONObject: object))
    }

    @Test func restore_exit_0_clears_the_record_and_a_relaunch_is_quiet() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false, completed: true))
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.runFullRunnerRestore()
        #expect(r.records.load() == nil)
        let (h, m) = try r.relaunch(status: "status-user-agent-not-signed-in.json")
        await m.start()
        #expect(!h.calls.contains(.removeAgent))
        #expect(m.launchNotice == nil)
    }

    @Test func completed_record_signed_out_elsewhere_removes_the_agent_with_its_own_notice() async throws {
        let r = try Rig(status: "status-user-agent-not-signed-in.json",
                        record: EnableRecord(agentExisted: false, completed: true))
        defer { cleanUp(r.folder) }
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.handover.calls.contains(.removeAgent))
        #expect(r.model.launchNotice == Copy.text(.signedOutElsewhereRemoved))
        #expect(r.model.launchNotice != Copy.text(.enableLeftoverRemoved))
        #expect(r.records.load() == nil)
    }

    @Test func completed_record_with_nothing_to_remove_says_only_signed_out() async throws {
        let r = try Rig(status: "status-user-agent-not-signed-in.json",
                        record: EnableRecord(agentExisted: false, completed: true))
        defer { cleanUp(r.folder) }
        r.handover.removeResult = try Fixtures.removal("remove-agent-nothing.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.launchNotice == Copy.text(.signedOutElsewhereNothing))
    }

    @Test func unfinished_record_keeps_the_old_wording() async throws {
        let r = try Rig(status: "status-user-agent-not-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.launchNotice == Copy.text(.enableLeftoverRemoved))
    }

    @Test func a_record_file_without_completed_still_decodes() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        _ = try folder.write(Data(#"{"schema":1,"agentExisted":false}"#.utf8), to: EnableRecordStore.fileName)
        let record = EnableRecordStore(folder: folder).load()
        #expect(record?.agentExisted == false)
        #expect(record?.completed == false)
    }

    @Test func sign_out_needs_the_runners_registry() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.handover.statusResult = .success(try edited("status-user-agent-signed-in.json") { $0["registry"] = NSNull() })
        r.runner.signOutResult = .success(ok())
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        r.model.requestSignOut()
        #expect(r.model.presentations.current == nil)
        await r.model.signOut()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty)
    }

    @Test func sign_out_is_not_offered_for_the_pkg_runner() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false, completed: true))
        defer { cleanUp(r.folder) }
        r.handover.statusResult = .success(try pkgMdmStatus())
        r.runner.signOutResult = .success(ok())
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.runnerSection?.signOutVisible == false, "the pkg's runner is IT's: no Sign out")
        r.model.requestSignOut()
        #expect(r.model.presentations.current == nil)
        await r.model.signOut()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty)
    }

    @Test func sign_out_landing_on_welcome_leaves_the_text_in_the_app_notice() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(ok())
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.signOut()
        #expect(r.model.route == .results)
        #expect(r.model.launchNotice == Copy.text(.runnerSignedOut))
    }

    @Test func refresh_runner_skips_sync_status_when_not_signed_in() async throws {
        let r = try Rig(status: "status-user-agent-not-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        await r.model.refreshRunner()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty)
    }

    @Test func refresh_runner_alone_in_free_mode_records_no_call() async throws {
        let r = try Rig(status: "status-none.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        let before = r.handover.calls
        await r.model.refreshRunner()
        #expect(r.runner.calls.isEmpty && r.handover.calls == before)
    }
}

@MainActor
struct RunnerViewFacingTests {
    @Test func restart_confirmation_is_routine_and_sign_out_is_destructive() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(r.model.confirmation(for: .restartRunnerConfirm)?.isIrreversible == false)
        #expect(r.model.confirmation(for: .signOutConfirm)?.isIrreversible == true)
        #expect(r.model.confirmation(for: .restoreConfirm)?.isIrreversible == true)
    }

    /// Return confirms a routine action; an irreversible sheet has no default: Return does nothing.
    @Test func return_confirms_restart_and_does_nothing_on_sign_out() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        let restart = try #require(r.model.confirmation(for: .restartRunnerConfirm))
        #expect(restart.defaultChoice == .confirm)
        #expect(restart.choice(for: .returnKey) == .confirm)
        #expect(restart.choice(for: .escape) == .cancel)
        let signOut = try #require(r.model.confirmation(for: .signOutConfirm))
        #expect(signOut.defaultChoice == nil)
        #expect(signOut.choice(for: .returnKey) == nil)
    }

    /// Paid mode: the Teams pitch and the free report are not shown in Settings.
    @Test func teams_and_report_cards_only_in_free_mode() async throws {
        let free = try Rig(status: "status-none.json")
        defer { cleanUp(free.folder) }
        await free.model.start()
        await free.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(free.model.settingsFreeCardsVisible)
        let paid = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(paid.folder) }
        await paid.model.start()
        await paid.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(!paid.model.settingsFreeCardsVisible)
    }

    /// Sync was turned on but the status could not be read: the Runner
    /// section says so and offers Refresh, never the free lock.
    @Test func handed_over_without_a_status_shows_details_unknown() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        r.model.handedOver = true
        r.model.status = nil
        let section = try #require(r.model.runnerSection)
        #expect(section.detailsUnknown == Copy.text(.runnerDetailsUnknown))
        #expect(section.rows.isEmpty)
        #expect(!section.checkVisible && !section.restartVisible && !section.signOutVisible)
        #expect(section.brewRestartCommand == nil)
        await r.model.runCheck()
        #expect(r.runner.calls.filter { $0 != .inventory }.isEmpty, "no check without the runner's own server")
        let before = r.statusCalls()
        await r.model.refreshRunner()
        #expect(r.statusCalls() == before + 1)
    }

    @Test func copy_for_support_sets_copied_and_every_action_clears_it() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        r.runner.doctorResult = .success(try Fixtures.doctor("doctor-signed-in.json"))
        r.runner.restartResult = .success(restarted())
        r.runner.signOutResult = .success(ok())
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        #expect(!r.model.supportCopied)
        func copy() { #expect(r.model.copySupportText() == r.model.supportText); #expect(r.model.supportCopied) }
        copy(); await r.model.refreshRunner(); #expect(!r.model.supportCopied)
        copy(); await r.model.runCheck(); #expect(!r.model.supportCopied)
        copy(); await r.model.restartRunner(); #expect(!r.model.supportCopied)
        copy(); await r.model.signOut(); #expect(!r.model.supportCopied)
    }

    @Test func refresh_shows_its_own_work_while_reading() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.model.start()
        await r.model.launchScanTask?.value  // the launch scan runs on its own now
        r.handover.statusDelay = 400_000_000
        let task = Task { await r.model.refreshRunner() }
        #expect(await eventually { r.model.runnerWork == .refreshing })
        #expect(r.model.isBusy)
        await task.value
        #expect(r.model.runnerWork == nil && !r.model.isBusy)
    }
}
