import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!
private let baseEnv = ["HOME": "/Users/someone", "PATH": "/usr/bin:/bin"]
private let installArgv = ["daemon", "install"]
private let statusArgv = ["status", "--json"]
private let removeArgv = ["daemon", "uninstall", "--json"]
private let loginArgv = ["auth", "login", "--registry-url", "https://app.scenery.dev"]
private let goodBundle = URL(fileURLWithPath: "/Applications/Scenery.app")

/// A throwaway home with the folders the stub looks at.
private func tempHome() throws -> URL {
    let home = FileManager.default.temporaryDirectory.appendingPathComponent("scenery-home-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    return home
}

private func touch(_ url: URL) throws {
    try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    try Data().write(to: url)
}

private func fallback(_ home: URL, systemPlist: URL? = nil) -> PlistStatusFallback {
    PlistStatusFallback(home: home, systemPlist: systemPlist ?? home.appendingPathComponent("no-system.plist"))
}

/// The real client over a helper that answers like the runner for `home`.
private func process(_ home: URL, _ e: CommandExecutor) -> ProcessHandoverClient {
    ProcessHandoverClient(helper: helper, registry: registry, executor: e, baseEnvironment: baseEnv)
}

private func scripted(_ home: URL, _ other: @escaping ScriptedExecutor.Reply) -> ScriptedExecutor {
    ScriptedExecutor(runnerAnswering(home: home, other))
}

/// Commands the failure paths must never run.
private func ranRestoreOrUninstall(_ calls: [[String]]) -> Bool {
    calls.contains { $0.first == "uninstall" || $0.first == "local" }
}

struct HandoverDecodingTests {
    @Test func decodes_every_generated_status_and_removal() throws {
        let entries = try Fixtures.manifest().filter { $0.argv == HandoverCommands.status || $0.argv == HandoverCommands.removeAgent }
        #expect(entries.count == 10)
        let signedIn = try Fixtures.status("status-user-agent-signed-in.json")
        #expect(signedIn.presence == .fullRunner)
        #expect(signedIn.installKind == .userAgent)
        #expect(signedIn.signedIn && signedIn.user == "ada@example.com" && signedIn.org == "Example Co")
        #expect(signedIn.registry == "https://dev.scenery.dev")
        #expect(signedIn.managed == ManagedCounts(skills: 1, plugins: 0, mcp: 1))
        #expect(!signedIn.daemonRunning)
        #expect(signedIn.lastSync == "2026-12-02T14:02:00+00:00")
        #expect(RunnerJSON.parseDate(signedIn.lastSync!) == RunnerJSON.parseDate("2026-12-02T14:02:00Z"))
        #expect(signedIn.backupLocation == "~/Library/Application Support/Scenery/restore-backups")
        #expect(signedIn.daemonVersion == "2.9.0")
        let brew = try Fixtures.status("status-brew-old-daemon.json")
        #expect(brew.installKind == .brew && brew.presence == .fullRunner)
        #expect(brew.signedIn && brew.user == nil && brew.org == nil && brew.daemonVersion == nil)
        let notSignedIn = try Fixtures.status("status-user-agent-not-signed-in.json")
        #expect(notSignedIn.presence == .fullRunner && !notSignedIn.signedIn && notSignedIn.installKind == .userAgent)
        let none = try Fixtures.status("status-none.json")
        #expect(none.presence == .none && none.installKind == nil && !none.signedIn)
        let free = try Fixtures.status("status-free-mode.json")
        #expect(free.presence == .freeMode && free.managed.skills == 3 && free.installKind == nil)
        let pkg = try pkgMdmStatus()
        #expect(pkg.installKind == .pkg && pkg.mdmManaged)

        let removed = try Fixtures.removal("remove-agent-removed.json")
        #expect(removed.removed && removed.outcome == .removed && removed.presence == .freeMode)
        let nothing = try Fixtures.removal("remove-agent-nothing.json")
        #expect(!nothing.removed && nothing.outcome == .nothingToRemove)
        let refused = try Fixtures.removal("remove-agent-refused.json")
        #expect(!refused.removed && refused.outcome == .refused && refused.presence == .fullRunner)
        #expect(try Fixtures.entry("remove-agent-refused.json").exit == 2)
    }

    @Test func extra_keys_are_ignored_and_daemon_version_may_be_missing() throws {
        let json = #"{"schema":1,"command":"status","presence":"none","signed_in":false,"user":null,"org":null,"registry":null,"daemon_running":false,"install_kind":null,"mdm_managed":false,"managed":{"skills":0,"plugins":0,"mcp":0,"agents":7},"last_sync":null,"backup_location":null,"future_field":{"x":1}}"#
        let s = try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(json.utf8))
        #expect(s.daemonVersion == nil && s.presence == .none)
    }

    @Test func unknown_install_kind_decodes_as_unknown() throws {
        let json = #"{"schema":1,"command":"status","presence":"full_runner","signed_in":false,"user":null,"org":null,"registry":null,"daemon_running":false,"install_kind":"msi","mdm_managed":false,"managed":{"skills":0,"plugins":0,"mcp":0},"last_sync":null,"backup_location":null}"#
        let s = try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(json.utf8))
        #expect(s.installKind == .unknown)
    }

    /// A skill handed over to sync reads `synced`: managed by Scenery sync,
    /// no action in the app. A state this app does not know decodes as unknown.
    @Test func synced_skill_is_managed_by_sync_and_not_actionable() throws {
        let raw = String(decoding: try Fixtures.data("inventory-unmanaged.json"), as: UTF8.self)
        for (word, want) in [("synced", ItemState.synced), ("adopted", ItemState.unknown)] {
            let inv = try RunnerJSON.decoder().decode(
                Inventory.self, from: Data(raw.replacingOccurrences(of: "\"unmanaged\"", with: "\"\(word)\"").utf8))
            for item in inv.items where item.kind == .skill {
                #expect(item.state == want)
                for allowed in [true, false] {
                    #expect(RowPresenter.make(item, managementAllowed: allowed).actions.isEmpty)
                }
                if want == .synced {
                    #expect(RowPresenter.make(item, managementAllowed: true).stateText == "managed by Scenery sync")
                }
            }
        }
    }
}

struct ProcessHandoverClientTests {
    private func client(_ e: CommandExecutor) -> ProcessHandoverClient {
        ProcessHandoverClient(helper: helper, registry: registry, executor: e, baseEnvironment: baseEnv)
    }

    @Test func status_argv() async throws {
        let e = FakeExecutor(exitCode: 0, stdout: try Fixtures.data("status-user-agent-signed-in.json"))
        let s = try await client(e).status()
        #expect(s.installKind == .userAgent)
        let call = try #require(e.calls.first)
        #expect(call.arguments == ["status", "--json"])
        #expect(call.arguments == HandoverCommands.status)
        #expect(call.executable == helper)
        #expect(call.environment["SCENERY_REGISTRY_URL"] == "https://app.scenery.dev")
        #expect(call.environment["HOME"] == "/Users/someone")
    }

    @Test func status_schema_2_rejected() async throws {
        let json = String(decoding: try Fixtures.data("status-none.json"), as: UTF8.self)
            .replacingOccurrences(of: "\"schema\": 1", with: "\"schema\": 2")
        let e = FakeExecutor(exitCode: 0, stdout: Data(json.utf8))
        await #expect(throws: RunnerError.incompatibleSchema(2)) { try await client(e).status() }
    }

    @Test func status_root_and_garbage() async throws {
        await #expect(throws: RunnerError.rootRefused) { try await client(FakeExecutor(exitCode: 2)).status() }
        await #expect(throws: RunnerError.self) {
            try await client(FakeExecutor(exitCode: 0, stdout: Data("hello".utf8))).status()
        }
        await #expect(throws: RunnerError.self) {
            try await client(FakeExecutor(exitCode: 15, signal: true)).status()
        }
    }

    @Test func commands_match_the_contract() {
        #expect(HandoverCommands.status == ["status", "--json"])
        #expect(HandoverCommands.removeAgent == ["daemon", "uninstall", "--json"])
        #expect(HandoverCommands.installAgent == ["daemon", "install"])
        #expect(HandoverCommands.signIn(registry: registry) == loginArgv)
        #expect(HandoverCommands.fullUninstall == ["uninstall", "--yes"])
    }

    @Test func remove_agent_reads_json_for_exit_0_1_and_2() async throws {
        let ok = FakeExecutor(exitCode: 0, stdout: try Fixtures.data("remove-agent-removed.json"))
        let removed = try await client(ok).removeAgentAfterFailedSignIn()
        #expect(removed.removed)
        #expect(ok.calls.map(\.arguments) == [["daemon", "uninstall", "--json"]])
        let nothing = FakeExecutor(exitCode: 0, stdout: try Fixtures.data("remove-agent-nothing.json"))
        #expect(try await client(nothing).removeAgentAfterFailedSignIn().outcome == .nothingToRemove)
        let refusedExec = FakeExecutor(exitCode: 2, stdout: try Fixtures.data("remove-agent-refused.json"))
        let refused = try await client(refusedExec).removeAgentAfterFailedSignIn()
        #expect(!refused.removed && refused.outcome == .refused && refused.exitCode == 2)
        // Exit 1 is a failure whatever presence says (free_mode once the plist is gone).
        let failedExec = FakeExecutor(exitCode: 1, stdout: Data(failedRemovalJSON.utf8))
        let failed = try await client(failedExec).removeAgentAfterFailedSignIn()
        #expect(failed.outcome == .failed && failed.presence == .freeMode)
        await #expect(throws: RunnerError.self) {
            try await client(FakeExecutor(exitCode: 3, stdout: try Fixtures.data("remove-agent-removed.json")))
                .removeAgentAfterFailedSignIn()
        }
    }

    @Test func status_root_prints_json_and_exit_2() async throws {
        let json = #"{"schema": 1, "command": "status", "error": "run_as_root"}"#
        await #expect(throws: RunnerError.rootRefused) {
            try await client(FakeExecutor(exitCode: 2, stdout: Data(json.utf8))).status()
        }
    }

    @Test func full_uninstall_and_install_are_plain_text() async throws {
        let e = FakeExecutor(exitCode: 0, stdout: Data("done".utf8))
        let out = try await client(e).fullUninstall()
        #expect(out.exitCode == 0)
        _ = try await client(e).installAgent()
        #expect(e.calls.map(\.arguments) == [["uninstall", "--yes"], ["daemon", "install"]])
    }

    @Test func sign_in_cancel_stops_the_command() async throws {
        let e = ScriptedExecutor { _ in await untilCancelled() }
        let handle = try client(e).signIn()
        try await Task.sleep(nanoseconds: 20_000_000)
        handle.cancel()
        let code = await handle.wait()
        #expect(code != 0)
        #expect(e.calls == [loginArgv])
        #expect(e.environments.first?["SCENERY_REGISTRY_URL"] == "https://app.scenery.dev")
    }
}

struct PlistStatusFallbackTests {
    @Test func fallback_status_from_plists() async throws {
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            let s = try await fallback(home).status()
            #expect(s.presence == .none && s.installKind == nil && !s.mdmManaged && !s.signedIn)
        }
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            try touch(home.appendingPathComponent("Library/Application Support/Scenery/state.db"))
            let s = try await fallback(home).status()
            #expect(s.presence == .freeMode && s.installKind == nil)
        }
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            try touch(home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist"))
            let s = try await fallback(home).status()
            #expect(s.presence == .fullRunner && s.installKind == .userAgent)
        }
        for brew in ["sh.brew.scenery.plist", "homebrew.mxcl.scenery.plist"] {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            try touch(home.appendingPathComponent("Library/LaunchAgents/\(brew)"))
            let s = try await fallback(home).status()
            #expect(s.presence == .fullRunner && s.installKind == .brew, "\(brew)")
        }
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            let system = home.appendingPathComponent("system/dev.scenery.agent.plist")
            try touch(system)
            try touch(home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist"))
            let s = try await fallback(home, systemPlist: system).status()
            #expect(s.presence == .fullRunner && s.installKind == .pkg && !s.mdmManaged)
        }
    }
}

struct BundleLocationTests {
    private let home = URL(fileURLWithPath: "/Users/ada")

    @Test func enable_allows_applications() {
        #expect(BundleLocation.canEnable(bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"), home: home))
        #expect(BundleLocation.canEnable(bundleURL: URL(fileURLWithPath: "/Users/ada/Applications/Scenery.app"), home: home))
        #expect(BundleLocation.canEnable(bundleURL: URL(fileURLWithPath: "/Applications/Tools/Scenery.app"), home: home))
    }

    @Test func enable_refuses_outside_applications_paths() {
        for path in ["/Users/ada/Downloads/Scenery.app", "/ApplicationsX/Scenery.app", "/Users/bob/Applications/Scenery.app",
                     "/private/var/folders/x/AppTranslocation/ABC/d/Scenery.app",
                     "/Applications/../Users/ada/Downloads/Scenery.app", "/Applications", "/Volumes/Scenery/Scenery.app"] {
            #expect(!BundleLocation.canEnable(bundleURL: URL(fileURLWithPath: path), home: home), "\(path)")
        }
    }
}

@MainActor
struct EnableModelTests {
    private func model(_ client: HandoverClient, bundle: URL = goodBundle, home: URL) -> EnableModel {
        EnableModel(client: client, bundleURL: bundle, home: home, signInRetryDelay: 1_000_000)
    }

    @Test func enable_runs_install_then_login() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { _ in output(0) }
        let m = model(process(home, e), home: home)
        #expect(m.phase == .explaining)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, loginArgv, statusArgv])
        #expect(m.phase == .done)
        #expect(e.environments.allSatisfy { $0["SCENERY_REGISTRY_URL"] == "https://app.scenery.dev" })
    }

    @Test func enable_refuses_translocated_bundle() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { _ in output(0) }
        let m = model(process(home, e), bundle: URL(fileURLWithPath: "/private/var/folders/x/AppTranslocation/ABC/d/Scenery.app"),
                      home: home)
        await m.signIn()
        #expect(m.phase == .failed(Copy.text(.enableMoveToApplications)))
        #expect(e.calls.isEmpty)
    }

    @Test func enable_refuses_outside_applications() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { _ in output(0) }
        let m = model(process(home, e), bundle: home.appendingPathComponent("Downloads/Scenery.app"), home: home)
        await m.signIn()
        #expect(m.phase == .failed("Move Scenery to Applications first, then open it again."))
        #expect(e.calls.isEmpty)
    }

    @Test func enable_allows_applications() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        for bundle in [goodBundle, home.appendingPathComponent("Applications/Scenery.app")] {
            let e = scripted(home) { _ in output(0) }
            let m = model(process(home, e), bundle: bundle, home: home)
            await m.signIn()
            #expect(m.phase == .done, "\(bundle.path)")
            #expect(e.calls == [statusArgv, installArgv, loginArgv, statusArgv])
        }
    }

    @Test func failed_login_removes_only_the_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { args in args.first == "auth" ? output(1) : output(0) }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, loginArgv, removeArgv])
        #expect(!ranRestoreOrUninstall(e.calls))
        #expect(m.phase == .failed(Copy.text(.enableSignInFailed)))
        #expect(!FileManager.default.fileExists(atPath: home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist").path))
        #expect(Copy.text(.enableSignInFailed)
            == "Sign-in didn't finish. Scenery removed the background agent it had set up. Your skills, plugins and AI client settings were not changed.")
    }

    /// A removal that fails (exit 1, JSON still printed) says so.
    @Test func failed_removal_says_so() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { args in
            switch args {
            case loginArgv: return output(1)
            case removeArgv: return output(1)
            default: return output(0)
            }
        }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, loginArgv, removeArgv])
        #expect(m.phase == .failed(Copy.text(.enableRemoveFailed)))
    }

    /// A refusal (exit 2) claims nothing was removed.
    @Test func refused_removal_claims_nothing() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { args in
            switch args {
            case loginArgv: return output(1)
            case removeArgv: return output(2)
            default: return output(0)
            }
        }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(m.phase == .failed(Copy.text(.enableSignInFailedKept)))
    }

    /// The agent was already gone (exit 0, nothing to remove): not "removed".
    @Test func nothing_to_remove_is_not_called_removed() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let plist = home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist")
        let e = scripted(home) { args in
            if args == loginArgv {
                try? FileManager.default.removeItem(at: plist)
                return output(1)
            }
            return output(0)
        }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, loginArgv, removeArgv])
        #expect(m.phase == .failed(Copy.text(.enableSignInFailedNothing)))
        #expect(!Copy.text(.enableSignInFailedNothing).contains("removed the"))
    }

    @Test func cancel_removes_only_the_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { args in args.first == "auth" ? await untilCancelled() : output(0) }
        let m = model(process(home, e), home: home)
        let running = Task { await m.signIn() }
        #expect(await eventually { m.phase == .waitingForBrowser })
        m.cancel()
        await running.value
        #expect(m.phase == .cancelled)
        #expect(e.calls == [statusArgv, installArgv, loginArgv, removeArgv])
        #expect(!ranRestoreOrUninstall(e.calls))
    }

    /// `daemon install` can fail after writing its plist (bootstrap), so a
    /// failed install also runs the agent removal (a no-op when nothing was
    /// written), and nothing else.
    @Test func install_failure_removes_only_the_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = scripted(home) { args in
            args == installArgv ? output(1, stderr: "daemon install failed: no LaunchAgents") : output(0)
        }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(e.calls == [statusArgv, installArgv, removeArgv])
        #expect(!ranRestoreOrUninstall(e.calls))
        #expect(m.phase == .failed("daemon install failed: no LaunchAgents"))
    }

    @Test func an_agent_that_was_already_there_is_never_removed() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        try touch(home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist"))
        let e = scripted(home) { args in args.first == "auth" ? output(1) : output(0) }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(!e.calls.contains { $0.first == "daemon" && $0.contains("uninstall") })
        #expect(!ranRestoreOrUninstall(e.calls))
        #expect(m.phase == .failed(Copy.text(.enableSignInFailedKept)))
    }

    /// `auth login` exits 2 at once when the daemon just installed is not
    /// listening yet (before any browser opens): it is tried again.
    @Test func login_is_retried_while_the_daemon_starts() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let tries = Counter()
        let e = scripted(home) { args in
            guard args.first == "auth" else { return output(0) }
            return tries.next() < 3 ? output(2, stderr: "requires the running daemon") : output(0)
        }
        let m = model(process(home, e), home: home)
        await m.signIn()
        #expect(m.phase == .done)
        #expect(e.calls == [statusArgv, installArgv, loginArgv, loginArgv, loginArgv, loginArgv, statusArgv])
    }

    @Test func status_error_before_install_runs_nothing() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let fake = FakeHandoverClient(status: .failure(.timedOut(command: "status")))
        let m = model(fake, home: home)
        await m.signIn()
        #expect(fake.calls == [.status])
        #expect(m.phase == .failed(Copy.text(.enableStatusFailed)))
    }
}

final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var n = 0
    func next() -> Int {
        lock.lock()
        defer { lock.unlock() }
        let v = n
        n += 1
        return v
    }
}
