import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!
private let baseEnv = ["HOME": "/Users/someone", "PATH": "/usr/bin:/bin"]
private let installArgv = ["daemon", "install"]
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

private func stub(_ home: URL, _ executor: CommandExecutor, systemPlist: URL? = nil) -> StubHandoverClient {
    StubHandoverClient(home: home, systemPlist: systemPlist ?? home.appendingPathComponent("no-system.plist"),
                       helper: helper, registry: registry, executor: executor)
}

/// Commands the failure paths must never run.
private func ranRestoreOrUninstall(_ calls: [[String]]) -> Bool {
    calls.contains { $0.first == "uninstall" || $0.first == "local" }
}

struct HandoverDecodingTests {
    @Test func decodes_every_expected_fixture() throws {
        let manifest = try Fixtures.expectedManifest()
        #expect(manifest.count == 6)
        for entry in manifest {
            let data = try Fixtures.expected(entry.file)
            if entry.file.hasPrefix("status-") {
                let s = try RunnerJSON.decoder().decode(RunnerStatus.self, from: data)
                #expect(s.schema == 1, "\(entry.file)")
            } else {
                let r = try RunnerJSON.decoder().decode(AgentRemoval.self, from: data)
                #expect(r.schema == 1, "\(entry.file)")
            }
        }
        let signedIn = try Fixtures.status("status-user-agent-signed-in.json")
        #expect(signedIn.presence == .fullRunner)
        #expect(signedIn.installKind == .userAgent)
        #expect(signedIn.signedIn && signedIn.user == "ada@example.com" && signedIn.org == "Example Co")
        #expect(signedIn.managed == ManagedCounts(skills: 12, plugins: 2, mcp: 4))
        #expect(signedIn.daemonRunning)
        #expect(signedIn.lastSync == "2026-12-02T14:02:00Z")
        let pkg = try Fixtures.status("status-pkg-mdm.json")
        #expect(pkg.installKind == .pkg && pkg.mdmManaged)
        #expect(pkg.signedIn && pkg.user == nil && pkg.org == nil)
        let none = try Fixtures.status("status-none.json")
        #expect(none.presence == .none && none.installKind == nil)
        #expect(try Fixtures.status("status-free-mode.json").presence == .freeMode)
        let refused = try RunnerJSON.decoder().decode(AgentRemoval.self, from: Fixtures.expected("remove-agent-refused.json"))
        #expect(!refused.removed && refused.presence == .fullRunner)
    }

    @Test func unknown_install_kind_decodes_as_unknown() throws {
        let json = #"{"schema":1,"command":"status","presence":"full_runner","signed_in":false,"user":null,"org":null,"registry":null,"daemon_running":false,"install_kind":"msi","mdm_managed":false,"managed":{"skills":0,"plugins":0,"mcp":0},"last_sync":null,"backup_location":null}"#
        let s = try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(json.utf8))
        #expect(s.installKind == .unknown)
    }

    /// A future runner may report a skill the daemon now owns as `synced`:
    /// it decodes and is offered no action.
    @Test func unknown_inventory_state_is_not_actionable() throws {
        let raw = String(decoding: try Fixtures.data("inventory-unmanaged.json"), as: UTF8.self)
            .replacingOccurrences(of: "\"unmanaged\"", with: "\"synced\"")
        let inv = try RunnerJSON.decoder().decode(Inventory.self, from: Data(raw.utf8))
        for item in inv.items where item.kind == .skill {
            #expect(item.state == .unknown)
            #expect(RowPresenter.make(item, managementAllowed: true).actions.isEmpty)
        }
    }
}

struct ProcessHandoverClientTests {
    private func client(_ e: CommandExecutor) -> ProcessHandoverClient {
        ProcessHandoverClient(helper: helper, registry: registry, executor: e, baseEnvironment: baseEnv)
    }

    @Test func status_argv() async throws {
        let e = FakeExecutor(exitCode: 0, stdout: try Fixtures.expected("status-user-agent-signed-in.json"))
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
        let json = String(decoding: try Fixtures.expected("status-none.json"), as: UTF8.self)
            .replacingOccurrences(of: "\"schema\":1", with: "\"schema\":2")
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

    @Test func remove_agent_reads_json_for_exit_0_and_2() async throws {
        let ok = FakeExecutor(exitCode: 0, stdout: try Fixtures.expected("remove-agent-removed.json"))
        let removed = try await client(ok).removeAgentAfterFailedSignIn()
        #expect(removed.removed)
        #expect(ok.calls.map(\.arguments) == [["daemon", "uninstall", "--json"]])
        let refusedExec = FakeExecutor(exitCode: 2, stdout: try Fixtures.expected("remove-agent-refused.json"))
        let refused = try await client(refusedExec).removeAgentAfterFailedSignIn()
        #expect(!refused.removed)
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

struct StubHandoverClientTests {
    @Test func stub_status_from_plists() async throws {
        let e = FakeExecutor()
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            let s = try await stub(home, e).status()
            #expect(s.presence == .none && s.installKind == nil && !s.mdmManaged && !s.signedIn)
        }
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            try touch(home.appendingPathComponent("Library/Application Support/Scenery/state.db"))
            let s = try await stub(home, e).status()
            #expect(s.presence == .freeMode && s.installKind == nil)
        }
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            try touch(home.appendingPathComponent("Library/LaunchAgents/com.scenery.agent.plist"))
            let s = try await stub(home, e).status()
            #expect(s.presence == .fullRunner && s.installKind == .userAgent)
        }
        for brew in ["sh.brew.scenery.plist", "homebrew.mxcl.scenery.plist"] {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            try touch(home.appendingPathComponent("Library/LaunchAgents/\(brew)"))
            let s = try await stub(home, e).status()
            #expect(s.presence == .fullRunner && s.installKind == .brew, "\(brew)")
        }
        do {
            let home = try tempHome()
            defer { try? FileManager.default.removeItem(at: home) }
            let system = home.appendingPathComponent("system/dev.scenery.agent.plist")
            try touch(system)
            try touch(home.appendingPathComponent("Library/LaunchAgents/com.scenery.agent.plist"))
            let s = try await stub(home, e, systemPlist: system).status()
            #expect(s.presence == .fullRunner && s.installKind == .pkg && !s.mdmManaged)
        }
        #expect(e.calls.isEmpty, "status runs nothing")
    }

    @Test func stub_remove_agent_runs_todays_daemon_uninstall() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let ok = FakeExecutor(exitCode: 0, stdout: Data("Scenery daemon uninstalled.".utf8))
        let r = try await stub(home, ok).removeAgentAfterFailedSignIn()
        #expect(r.removed && r.presence == .none && r.schema == 1)
        #expect(ok.calls.map(\.arguments) == [["daemon", "uninstall"]])
        let bad = FakeExecutor(exitCode: 1, stderr: "failed")
        let r2 = try await stub(home, bad).removeAgentAfterFailedSignIn()
        #expect(!r2.removed)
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
        let e = ScriptedExecutor { _ in output(0) }
        let m = model(stub(home, e), home: home)
        #expect(m.phase == .explaining)
        await m.signIn()
        #expect(e.calls == [installArgv, loginArgv])
        #expect(m.phase == .done)
        #expect(e.environments.allSatisfy { $0["SCENERY_REGISTRY_URL"] == "https://app.scenery.dev" })
    }

    @Test func enable_refuses_translocated_bundle() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = ScriptedExecutor { _ in output(0) }
        let m = model(stub(home, e), bundle: URL(fileURLWithPath: "/private/var/folders/x/AppTranslocation/ABC/d/Scenery.app"),
                      home: home)
        await m.signIn()
        #expect(m.phase == .failed(Copy.text(.enableMoveToApplications)))
        #expect(e.calls.isEmpty)
    }

    @Test func enable_refuses_outside_applications() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = ScriptedExecutor { _ in output(0) }
        let m = model(stub(home, e), bundle: home.appendingPathComponent("Downloads/Scenery.app"), home: home)
        await m.signIn()
        #expect(m.phase == .failed("Move Scenery to Applications first, then open it again."))
        #expect(e.calls.isEmpty)
    }

    @Test func enable_allows_applications() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        for bundle in [goodBundle, home.appendingPathComponent("Applications/Scenery.app")] {
            let e = ScriptedExecutor { _ in output(0) }
            let m = model(stub(home, e), bundle: bundle, home: home)
            await m.signIn()
            #expect(m.phase == .done, "\(bundle.path)")
            #expect(e.calls == [installArgv, loginArgv])
        }
    }

    @Test func failed_login_removes_only_the_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = ScriptedExecutor { args in args.first == "auth" ? output(1) : output(0) }
        let m = model(stub(home, e), home: home)
        await m.signIn()
        #expect(e.calls == [installArgv, loginArgv, ["daemon", "uninstall"]])
        #expect(!ranRestoreOrUninstall(e.calls))
        #expect(m.phase == .failed(Copy.text(.enableSignInFailed)))
        #expect(Copy.text(.enableSignInFailed)
            == "Sign-in didn't finish. Scenery removed the background agent it had set up, and the skills and plugins on this Mac were not changed.")
    }

    @Test func failed_login_with_the_future_runner_uses_remove_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let status = try Fixtures.expected("status-none.json")
        let removed = try Fixtures.expected("remove-agent-removed.json")
        let e = ScriptedExecutor { args in
            switch args.first {
            case "status": return CommandOutput(exitCode: 0, terminatedBySignal: false, stdout: status, stderr: Data())
            case "auth": return output(1)
            case "daemon" where args.contains("--json"):
                return CommandOutput(exitCode: 0, terminatedBySignal: false, stdout: removed, stderr: Data())
            default: return output(0)
            }
        }
        let client = ProcessHandoverClient(helper: helper, registry: registry, executor: e, baseEnvironment: baseEnv)
        let m = model(client, home: home)
        await m.signIn()
        #expect(e.calls == [["status", "--json"], installArgv, loginArgv, ["daemon", "uninstall", "--json"]])
        #expect(m.phase == .failed(Copy.text(.enableSignInFailed)))
    }

    @Test func cancel_removes_only_the_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = ScriptedExecutor { args in args.first == "auth" ? await untilCancelled() : output(0) }
        let m = model(stub(home, e), home: home)
        let running = Task { await m.signIn() }
        #expect(await eventually { m.phase == .waitingForBrowser })
        m.cancel()
        await running.value
        #expect(m.phase == .cancelled)
        #expect(e.calls == [installArgv, loginArgv, ["daemon", "uninstall"]])
        #expect(!ranRestoreOrUninstall(e.calls))
    }

    /// `daemon install` can fail after writing its plist (bootstrap), so a
    /// failed install also runs the agent removal (a no-op when nothing was
    /// written), and nothing else.
    @Test func install_failure_removes_only_the_agent() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        let e = ScriptedExecutor { args in
            args == installArgv ? output(1, stderr: "daemon install failed: no LaunchAgents") : output(0)
        }
        let m = model(stub(home, e), home: home)
        await m.signIn()
        #expect(e.calls == [installArgv, ["daemon", "uninstall"]])
        #expect(!ranRestoreOrUninstall(e.calls))
        #expect(m.phase == .failed("daemon install failed: no LaunchAgents"))
    }

    @Test func an_agent_that_was_already_there_is_never_removed() async throws {
        let home = try tempHome()
        defer { try? FileManager.default.removeItem(at: home) }
        try touch(home.appendingPathComponent("Library/LaunchAgents/com.scenery.agent.plist"))
        let e = ScriptedExecutor { args in args.first == "auth" ? output(1) : output(0) }
        let m = model(stub(home, e), home: home)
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
        let e = ScriptedExecutor { args in
            guard args.first == "auth" else { return output(0) }
            return tries.next() < 3 ? output(2, stderr: "requires the running daemon") : output(0)
        }
        let m = model(stub(home, e), home: home)
        await m.signIn()
        #expect(m.phase == .done)
        #expect(e.calls == [installArgv, loginArgv, loginArgv, loginArgv, loginArgv])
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
