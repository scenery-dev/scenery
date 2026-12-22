import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!
private let now = RunnerJSON.parseDate("2026-12-02T16:02:00Z")!

private let allCheckIds = [
    "daemon_running", "service_installed", "signed_in", "device_active", "server_reachable", "scan_service",
    "live_updates", "last_sync", "tools_in_sync", "kill_switch_check", "skills_held", "auto_manage", "upload_queue", "sign_in_helper",
    "version_match", "claude_code_port", "claude_code_config", "state_db", "restore_backups",
]

private func client(_ exec: ScriptedExecutor) -> ProcessRunnerClient {
    ProcessRunnerClient(helper: helper, registry: registry, executor: exec, baseEnvironment: ["HOME": "/Users/someone"])
}

private func reply(_ exit: Int32, _ fixture: String) -> ScriptedExecutor {
    ScriptedExecutor { _ in output(exit, stdout: String(decoding: try Fixtures.data(fixture), as: UTF8.self)) }
}

struct RunnerSectionTests {
    @Test func decodes_every_new_fixture() throws {
        #expect(try Fixtures.doctor("doctor-signed-in.json").schema == 1)
        #expect(try Fixtures.syncStatus("sync-status-signed-in.json").schema == 1)
        #expect(try Fixtures.restart("restart-brew.json").schema == 1)
        #expect(try Fixtures.restart("restart-not-installed.json").schema == 1)
        #expect(try Fixtures.signOut("sign-out.json").schema == 1)
        #expect(try Fixtures.signOut("sign-out-not-signed-in.json").schema == 1)
        let d = try Fixtures.doctor("doctor-signed-in.json")
        #expect(d.checks.count == 17)
        #expect(d.stateDir == "~/Library/Application Support/Scenery")
        #expect(try Fixtures.restart("restart-not-installed.json").reason == .notInstalled)
        #expect(try Fixtures.restart("restart-brew.json").installKind == .brew)
        #expect(try Fixtures.syncStatus("sync-status-signed-in.json").toolErrorCount == 1)
    }

    @Test func every_check_id_has_a_label() {
        #expect(allCheckIds.count == 19)
        for id in allCheckIds { #expect(DoctorPresentation.label(for: id) != nil, "\(id)") }
        #expect(DoctorPresentation.label(for: "daemon_running") == "Runner running")
        #expect(DoctorPresentation.label(for: "kill_switch_check") == "Blocked-tools check")
        #expect(DoctorPresentation.label(for: "new_thing") == nil)
    }

    @Test func doctor_rows_follow_the_report() throws {
        let rows = DoctorPresentation.rows(try Fixtures.doctor("doctor-signed-in.json"))
        #expect(rows.count == 17)
        #expect(rows[0] == CheckRow(label: "Runner running", status: .fail, detail: "not running"))
    }

    @Test func unknown_check_id_uses_detail() throws {
        let r = DoctorReport(schema: 1, runnerVersion: "1", registry: "r",
                             checks: [DoctorCheck(id: "new_thing", status: .warn, detail: "x is odd")])
        #expect(DoctorPresentation.rows(r) == [CheckRow(label: "x is odd", status: .warn, detail: nil)])
        let json = #"{"id":"a","status":"strange","detail":"d"}"#
        #expect(try JSONDecoder().decode(DoctorCheck.self, from: Data(json.utf8)).status == .unknown)
    }

    @Test func stopped_runner_shows_stopped() throws {
        let p = RunnerSectionPresentation.make(try Fixtures.status("status-user-agent-signed-in.json"),
                                               appInstalledAgent: false, toolErrors: nil, now: now,
                                               locale: Locale(identifier: "en_US"))
        func row(_ l: String) -> String? { p.rows.first { $0.label == l }?.value }
        #expect(p.state == StatusWord(word: "Stopped", tone: .bad))
        #expect(row("Server") == nil && row("Account") == nil, "the account and the server are the Account pane's")
        #expect(row("Version") == "2.9.0")
        #expect(row("Last sync")?.contains("2 hours ago") == true)
        #expect(row("Installed by") == "The scenery command")
        #expect(p.detailsUnknown == nil)
    }

    @Test func app_installed_agent_is_named() throws {
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        let p = RunnerSectionPresentation.make(s, appInstalledAgent: true, toolErrors: nil, now: now)
        #expect(p.rows.first { $0.label == "Installed by" }?.value == "This app")
    }

    @Test func never_synced_and_unknown_version() throws {
        let p = RunnerSectionPresentation.make(try Fixtures.status("status-brew-old-daemon.json"),
                                               appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(p.rows.first { $0.label == "Last sync" }?.value == "Not yet")
    }

    @Test func brew_hides_restart_and_names_the_command() throws {
        let p = RunnerSectionPresentation.make(try Fixtures.status("status-brew-old-daemon.json"),
                                               appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(!p.restartVisible)
        #expect(p.brewRestartCommand == "brew services restart scenery")
        #expect(p.rows.first { $0.label == "Version" }?.value == "Not known")
        #expect(p.rows.first { $0.label == "Installed by" }?.value == "Homebrew")
    }

    @Test func pkg_and_user_agent_offer_restart() throws {
        let pkg = RunnerSectionPresentation.make(try pkgMdmStatus(), appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(pkg.restartVisible && pkg.brewRestartCommand == nil)
        #expect(pkg.rows.first { $0.label == "Installed by" }?.value == "Your IT department")
        let user = RunnerSectionPresentation.make(try Fixtures.status("status-user-agent-signed-in.json"),
                                                  appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(user.restartVisible && user.brewRestartCommand == nil)
        let none = RunnerSectionPresentation.make(makeStatus(presence: .fullRunner, signedIn: true),
                                                  appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(!none.restartVisible && none.brewRestartCommand == nil)
    }

    /// Sign out only for a signed-in runner the app installed itself.
    @Test func sign_out_visible_only_for_the_apps_signed_in_agent() throws {
        func visible(_ s: RunnerStatus, app: Bool) -> Bool {
            RunnerSectionPresentation.make(s, appInstalledAgent: app, toolErrors: nil, now: now).signOutVisible
        }
        let signedIn = try Fixtures.status("status-user-agent-signed-in.json")
        #expect(visible(signedIn, app: true))
        #expect(!visible(signedIn, app: false))
        #expect(!visible(try Fixtures.status("status-user-agent-not-signed-in.json"), app: true))
        #expect(!visible(try Fixtures.status("status-brew-old-daemon.json"), app: true))
        #expect(!visible(try pkgMdmStatus(), app: true))
    }

    /// Mono only for values that are code: a real version.
    @Test func only_the_version_row_is_code() throws {
        let p = RunnerSectionPresentation.make(try Fixtures.status("status-user-agent-signed-in.json"),
                                               appInstalledAgent: true, toolErrors: 2, now: now)
        let code = Dictionary(uniqueKeysWithValues: p.rows.map { ($0.label, $0.isCode) })
        #expect(code == ["Last sync": false, "Version": true, "Installed by": false, "Tools with errors": false])
        let old = RunnerSectionPresentation.make(try Fixtures.status("status-brew-old-daemon.json"),
                                                 appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(old.rows.first { $0.label == "Version" }?.isCode == false, "Not known is a word")
    }

    @Test func the_unknown_section_offers_only_refresh() {
        let p = RunnerSectionPresentation.unknown
        #expect(p.rows.isEmpty)
        #expect(p.detailsUnknown == "Scenery could not read the runner's details. Try Refresh.")
        #expect(!p.checkVisible && !p.restartVisible && !p.signOutVisible && p.brewRestartCommand == nil)
        let known = RunnerSectionPresentation.make(try! Fixtures.status("status-user-agent-signed-in.json"),
                                                   appInstalledAgent: false, toolErrors: nil, now: now)
        #expect(known.checkVisible)
    }

    @Test func tool_errors_row_only_when_nonzero() throws {
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        func has(_ n: Int?) -> Bool {
            RunnerSectionPresentation.make(s, appInstalledAgent: false, toolErrors: n, now: now).rows
                .contains { $0.label == "Tools with errors" }
        }
        #expect(!has(nil) && !has(0))
        #expect(has(2))
        let p = RunnerSectionPresentation.make(s, appInstalledAgent: false, toolErrors: 2, now: now)
        #expect(p.rows.first { $0.label == "Tools with errors" }?.value == "2")
    }

    @Test func fallback_status_says_details_unknown() {
        var s = makeStatus(presence: .fullRunner, installKind: .brew, signedIn: true)
        s.detailsKnown = false
        let p = RunnerSectionPresentation.make(s, appInstalledAgent: false, toolErrors: 3, now: now)
        #expect(p.rows == [RunnerRow(label: "Installed by", value: "Homebrew")])
        #expect(p.detailsUnknown == "Scenery could not read the runner's details. Try Refresh.")
        #expect(!p.signOutVisible)
    }

    @Test func support_text_lists_every_check() throws {
        let d = try Fixtures.doctor("doctor-signed-in.json")
        let text = RunnerSupportText.make(
            appVersion: "9.9.9", status: try Fixtures.status("status-user-agent-signed-in.json"), check: d,
            sync: try Fixtures.syncStatus("sync-status-signed-in.json"))
        #expect(text.contains("9.9.9"))
        for c in d.checks { #expect(text.contains("\(c.id): \(c.status.rawValue): \(c.detail)"), "\(c.id)") }
        #expect(text.contains("~/Library/Application Support/Scenery"))
        #expect(!text.contains(NSHomeDirectory()))
        #expect(!text.contains("ada@example.com"))
        let bare = RunnerSupportText.make(appVersion: "1.0", status: nil, check: nil, sync: nil)
        #expect(bare.contains("1.0"))
    }

    // MARK: Process client

    @Test func process_client_argv() async throws {
        let exec = reply(0, "doctor-signed-in.json")
        _ = try await client(exec).doctor(registry: "https://dev.scenery.dev")
        _ = try await client(exec).doctor(registry: nil)
        #expect(exec.calls == [["doctor", "--registry-url", "https://dev.scenery.dev", "--json"], ["doctor", "--json"]])

        let sync = reply(0, "sync-status-signed-in.json")
        _ = try await client(sync).syncStatus()
        #expect(sync.calls == [["sync", "status", "--json"]])

        let restart = reply(0, "restart-brew.json")
        _ = try await client(restart).restartRunner()
        #expect(restart.calls == [["daemon", "restart", "--json"]])

        let out = reply(0, "sign-out.json")
        let r = try await client(out).signOut(registry: nil)
        #expect(out.calls == [["auth", "logout", "--json"]])
        #expect(r.signedOut && r.exitCode == 0)
        let out2 = reply(0, "sign-out.json")
        _ = try await client(out2).signOut(registry: "https://dev.scenery.dev")
        #expect(out2.calls == [["auth", "logout", "--registry-url", "https://dev.scenery.dev", "--json"]])
    }

    @Test func restart_decodes_every_exit_code() async throws {
        for code: Int32 in [0, 1, 2] {
            let r = try await client(reply(code, "restart-not-installed.json")).restartRunner()
            #expect(r.exitCode == code)
            #expect(r.reason == .notInstalled)
        }
        let r = try await client(reply(1, "restart-not-installed.json")).restartRunner()
        #expect(r.message == "Scenery's background agent is not installed. Run `scenery daemon install` first.")
        await expectThrows(.unreadableOutput(exitCode: 3, stderr: "")) {
            _ = try await client(reply(3, "restart-brew.json")).restartRunner()
        }
    }

    @Test func sign_out_decodes_exit_one() async throws {
        let json = #"{"schema":1,"command":"sign_out","signed_out":false,"session_revoked":false,"daemon_notified":false,"registry":"r","message":"Scenery could not read its data on this Mac."}"#
        let r = try await client(ScriptedExecutor { _ in output(1, stdout: json) }).signOut(registry: nil)
        #expect(r.exitCode == 1 && !r.signedOut)
        let np = try await client(reply(0, "sign-out-not-signed-in.json")).signOut(registry: nil)
        #expect(!np.signedOut && np.exitCode == 0)
        await expectThrows(.rootRefused) {
            _ = try await client(ScriptedExecutor { _ in
                output(2, stdout: #"{"schema":1,"command":"sign_out","error":"run_as_root"}"#)
            }).signOut(registry: nil)
        }
    }

    @Test func exit_two_is_root_only_with_the_root_error() async {
        let root = ScriptedExecutor { _ in output(2, stdout: #"{"schema":1,"command":"x","error":"run_as_root"}"#) }
        let usage = ScriptedExecutor { _ in output(2, stderr: "error: unrecognized subcommand 'status'\n") }
        let want = RunnerError.unreadableOutput(exitCode: 2, stderr: "error: unrecognized subcommand 'status'")
        await expectThrows(.rootRefused) { _ = try await client(root).doctor(registry: nil) }
        await expectThrows(.rootRefused) { _ = try await client(root).syncStatus() }
        await expectThrows(.rootRefused) { _ = try await client(root).signOut(registry: nil) }
        await expectThrows(want) { _ = try await client(usage).doctor(registry: nil) }
        await expectThrows(want) { _ = try await client(usage).syncStatus() }
        await expectThrows(want) { _ = try await client(usage).signOut(registry: nil) }
        await expectThrows(want) { _ = try await client(usage).restartRunner() }
    }

    @Test func sync_state_values_of_any_type_are_ignored() throws {
        let json = #"{"schema":1,"command":"sync_status","sync_state":{"a":1,"b":true,"c":null},"installations":[{"installation_id":null,"installed_at":"x","skill_id":"s","source":"local","status":"error","version":"1"}]}"#
        let r = try RunnerJSON.decoder().decode(SyncStatusReport.self, from: Data(json.utf8))
        #expect(r.toolErrorCount == 1)
    }

    @Test func doctor_ignores_unknown_fields_and_tolerates_missing_checks() throws {
        let json = #"{"schema":1,"command":"doctor","runner_version":"1","registry":"r","future":{"a":1},"checks":[{"id":"daemon_running","status":"ok","detail":"d","extra":5}]}"#
        let r = try RunnerJSON.decoder().decode(DoctorReport.self, from: Data(json.utf8))
        #expect(r.checks.count == 1 && r.stateDir == nil)
        let ids = Set(try Fixtures.doctor("doctor-signed-in.json").checks.map(\.id))
        #expect(!ids.contains("claude_code_port") && !ids.contains("claude_code_config"))
        #expect(DoctorPresentation.rows(try Fixtures.doctor("doctor-signed-in.json")).count == 17)
    }

    @Test func restart_reason_unknown_and_not_answering() async throws {
        let odd = #"{"schema":1,"command":"restart","restarted":false,"running":false,"reason":"brand_new","install_kind":null,"message":"m"}"#
        #expect(try RunnerJSON.decoder().decode(RestartResult.self, from: Data(odd.utf8)).reason == .unknown)
        let slow = #"{"schema":1,"command":"restart","restarted":true,"running":false,"reason":"restarted","install_kind":"user_agent","message":"m"}"#
        let r = try await client(ScriptedExecutor { _ in output(0, stdout: slow) }).restartRunner()
        #expect(r.restarted && !r.running && r.reason == .restarted && r.exitCode == 0)
    }

    @Test func support_text_masks_the_home_folder() {
        let d = DoctorReport(schema: 1, runnerVersion: "1", registry: "r",
                             checks: [DoctorCheck(id: "state_db", status: .ok, detail: "at /Users/zed/Library/x")],
                             stateDir: "/Users/zed/Library")
        let t = RunnerSupportText.make(appVersion: "1", status: nil, check: d, sync: nil, home: "/Users/zed")
        #expect(!t.contains("/Users/zed"))
        #expect(t.contains("state_db: ok: at ~/Library/x"))
    }

    @Test func sync_status_failure_is_a_runner_error() async {
        let exec = ScriptedExecutor { _ in output(1, stderr: "Scenery's data is locked.\n") }
        await expectThrows(.unreadableOutput(exitCode: 1, stderr: "Scenery's data is locked.")) {
            _ = try await client(exec).syncStatus()
        }
    }

    @Test func schema_two_is_incompatible() async {
        let two = ScriptedExecutor { _ in output(0, stdout: #"{"schema":2}"#) }
        await expectThrows(.incompatibleSchema(2)) { _ = try await client(two).doctor(registry: nil) }
        await expectThrows(.incompatibleSchema(2)) { _ = try await client(two).syncStatus() }
        await expectThrows(.incompatibleSchema(2)) { _ = try await client(two).restartRunner() }
        await expectThrows(.incompatibleSchema(2)) { _ = try await client(two).signOut(registry: nil) }
    }

    @Test func fake_clients_still_compile() async {
        struct Old: RunnerClient {
            func inventory() async throws -> InventorySnapshot { throw RunnerError.helperMissing }
            func manage(from inventoryFile: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
            func disable(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
            func enable(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
            func remove(_ ids: [String]) async throws -> LocalCommandResult { throw RunnerError.helperMissing }
            func restore() async throws -> LocalCommandResult { throw RunnerError.helperMissing }
        }
        await expectThrows(.helperMissing) { _ = try await Old().doctor(registry: nil) }
        await expectThrows(.helperMissing) { _ = try await Old().syncStatus() }
        await expectThrows(.helperMissing) { _ = try await Old().restartRunner() }
        await expectThrows(.helperMissing) { _ = try await Old().signOut(registry: nil) }
    }
}

private func expectThrows(_ want: RunnerError, _ body: () async throws -> Void,
                          sourceLocation: SourceLocation = #_sourceLocation) async {
    do {
        try await body()
        Issue.record("expected \(want), got success", sourceLocation: sourceLocation)
    } catch let e as RunnerError {
        #expect(e == want, sourceLocation: sourceLocation)
    } catch {
        Issue.record("expected \(want), got \(error)", sourceLocation: sourceLocation)
    }
}
