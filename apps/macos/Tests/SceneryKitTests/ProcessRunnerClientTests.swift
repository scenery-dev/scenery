import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!
private let baseEnv = ["HOME": "/Users/someone", "PATH": "/usr/bin:/bin", "LANG": "en_US.UTF-8"]

private func client(_ executor: FakeExecutor) -> ProcessRunnerClient {
    ProcessRunnerClient(helper: helper, registry: registry, executor: executor, baseEnvironment: baseEnv)
}

private func expectError(_ want: RunnerError, _ body: () async throws -> Void,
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

struct ProcessRunnerClientTests {
    @Test func inventory_argv_and_env() async throws {
        let exec = try FakeExecutor(fixture: "inventory-unmanaged.json")
        let snap = try await client(exec).inventory()
        let call = try #require(exec.calls.first)
        #expect(exec.calls.count == 1)
        #expect(call.executable == helper)
        #expect(call.arguments == ["inventory", "--json"])
        #expect(call.environment["HOME"] == baseEnv["HOME"])
        #expect(call.environment["PATH"] == baseEnv["PATH"])
        #expect(call.environment["LANG"] == baseEnv["LANG"])
        #expect(call.environment["SCENERY_REGISTRY_URL"] == "https://app.scenery.dev")
        #expect(call.timeout == 120)
        #expect(snap.raw == (try Fixtures.data("inventory-unmanaged.json")))
        #expect(snap.inventory == (try Fixtures.inventory("inventory-unmanaged.json")))
    }

    @Test func manage_all_argv() async throws {
        let exec = try FakeExecutor(fixture: "local-manage-conflict.json")
        let file = URL(fileURLWithPath: "/tmp/scan dir/inventory.json")
        _ = try await client(exec).manage(from: file, selection: .all, keep: [])
        #expect(exec.calls.first?.arguments == ["local", "manage", "--from", file.path, "--all", "--json"])
        #expect(exec.calls.first?.timeout == 300)
        #expect(exec.calls.first?.environment["SCENERY_REGISTRY_URL"] == "https://app.scenery.dev")
    }

    @Test func manage_ids_with_keep_argv() async throws {
        let exec = try FakeExecutor(fixture: "local-manage-keep.json")
        let p = "/tmp/inventory.json"
        _ = try await client(exec).manage(from: URL(fileURLWithPath: p), selection: .ids(["skill:a:x", "skill:b:x"]), keep: ["skill:b:x"])
        #expect(exec.calls.first?.arguments == ["local", "manage", "--from", p, "--id=skill:a:x", "--id=skill:b:x", "--keep=skill:b:x", "--json"])
    }

    @Test func disable_enable_remove_restore_argv() async throws {
        let exec = try FakeExecutor(fixture: "local-disable.json")
        let c = client(exec)
        _ = try await c.disable(["skill:shared:a", "plugin:claude-code:p@m"])
        _ = try await c.enable(["skill:shared:a"])
        _ = try await c.remove(["skill:shared:a", "skill:shared:b"])
        _ = try await c.restore()
        #expect(exec.calls.map(\.arguments) == [
            ["local", "disable", "--json", "--", "skill:shared:a", "plugin:claude-code:p@m"],
            ["local", "enable", "--json", "--", "skill:shared:a"],
            ["local", "remove", "--json", "--", "skill:shared:a", "skill:shared:b"],
            ["local", "restore", "--json"],
        ])
        #expect(exec.calls.allSatisfy { $0.timeout == 300 })
    }

    @Test func exit_code_is_carried() async throws {
        let exec = try FakeExecutor(fixture: "local-manage-conflict.json")
        let result = try await client(exec).manage(from: URL(fileURLWithPath: "/tmp/i.json"), selection: .all, keep: [])
        #expect(result.exitCode == 3)
        #expect(result.report == (try Fixtures.report("local-manage-conflict.json")))
    }

    @Test func every_local_fixture_exit_code_gives_a_report() async throws {
        for entry in try Fixtures.manifest() where entry.argv.first == "local" {
            let exec = try FakeExecutor(fixture: entry.file)
            if entry.argv.prefix(2) == ["local", "archive"] {
                // The list has its own shape (exit 0 only).
                let list = try await client(exec).archive()
                #expect(list == (try Fixtures.archive(entry.file)), "\(entry.file)")
                continue
            }
            if entry.argv.prefix(2) == ["local", "compare"] {
                // The comparison has its own report shape (see CopyDiffTests).
                let r = try await client(exec).compareLocalCopy(id: entry.argv[2])
                #expect(r.exitCode == entry.exit, "\(entry.file)")
                continue
            }
            let result = try await client(exec).restore()
            #expect(result.exitCode == entry.exit, "\(entry.file)")
        }
    }

    @Test func archive_and_restore_one_run_the_local_commands() async throws {
        let exec = try FakeExecutor(fixture: "local-archive.json")
        let list = try await client(exec).archive()
        #expect(list.items.map(\.id) == ["skill:shared:notes"])
        #expect(exec.calls.last?.arguments == ["local", "archive", "--json"])

        let taken = try FakeExecutor(fixture: "local-restore-one-name-taken.json")
        let r = try await client(taken).restoreOne(["skill:shared:notes"])
        #expect(r.exitCode == 3 && r.report.results.map(\.result) == [.nameTaken])
        #expect(taken.calls.last?.arguments == ["local", "restore-one", "--json", "--", "skill:shared:notes"])
    }

    @Test func archive_exit_1_is_unreadable_output() async throws {
        let exec = FakeExecutor(exitCode: 1, stdout: Data(), stderr: "state.db is locked")
        await expectError(.unreadableOutput(exitCode: 1, stderr: "state.db is locked")) {
            _ = try await client(exec).archive()
        }
    }

    @Test func rejects_schema_2() async throws {
        let body = Data(#"{"schema": 2, "items": []}"#.utf8)
        await expectError(.incompatibleSchema(2)) {
            _ = try await client(FakeExecutor(stdout: body)).inventory()
        }
        await expectError(.incompatibleSchema(2)) {
            _ = try await client(FakeExecutor(stdout: body)).restore()
        }
        await expectError(.incompatibleSchema(nil)) {
            _ = try await client(FakeExecutor(stdout: Data(#"{"items": []}"#.utf8))).inventory()
        }
    }

    @Test func non_json_is_unreadable_output() async throws {
        let exec = FakeExecutor(exitCode: 1, stdout: Data("Segmentation fault\n".utf8), stderr: "boom")
        await expectError(.unreadableOutput(exitCode: 1, stderr: "boom")) {
            _ = try await client(exec).inventory()
        }
        let half = Data(#"{"schema": 1, "command": "manage""#.utf8)
        await expectError(.unreadableOutput(exitCode: 0, stderr: "")) {
            _ = try await client(FakeExecutor(stdout: half)).restore()
        }
    }

    @Test func signal_exit_is_unreadable_output() async throws {
        let body = try Fixtures.data("local-restore.json")
        let exec = FakeExecutor(exitCode: 9, signal: true, stdout: body, stderr: "")
        await expectError(.unreadableOutput(exitCode: 9, stderr: "")) {
            _ = try await client(exec).restore()
        }
        await expectError(.unreadableOutput(exitCode: 9, stderr: "")) {
            _ = try await client(exec).inventory()
        }
    }

    @Test func usage_error_has_no_json() async throws {
        let exec = FakeExecutor(exitCode: 2, stderr: "error: the following required arguments were not provided\n")
        await expectError(.usage(stderr: "error: the following required arguments were not provided")) {
            _ = try await client(exec).disable([])
        }
    }

    @Test func inventory_exit_2_is_root_refused() async throws {
        let exec = FakeExecutor(exitCode: 2, stderr: "scenery inventory: refusing to run as root")
        await expectError(.rootRefused) {
            _ = try await client(exec).inventory()
        }
    }

    @Test func executor_errors_pass_through() async throws {
        let exec = FakeExecutor(reply: { throw RunnerError.timedOut(command: "scenery inventory --json") })
        await expectError(.timedOut(command: "scenery inventory --json")) {
            _ = try await client(exec).inventory()
        }
    }
}

/// The real `ProcessExecutor`, driven with `/bin/sh -c` scripts.
struct ProcessExecutorTests {
    private let sh = URL(fileURLWithPath: "/bin/sh")

    @Test func large_output_does_not_deadlock() async throws {
        let script = "head -c 5242880 /dev/zero | tr '\\0' a; head -c 1048576 /dev/zero | tr '\\0' b >&2"
        let out = try await ProcessExecutor().run(sh, ["-c", script], environment: ["PATH": "/usr/bin:/bin"], timeout: 30)
        #expect(out.exitCode == 0)
        #expect(!out.terminatedBySignal)
        #expect(out.stdout.count == 5_242_880)
        #expect(out.stderr.count == 1_048_576)
        #expect(out.stdout.allSatisfy { $0 == UInt8(ascii: "a") })
    }

    @Test func passes_environment_and_exit_code() async throws {
        let out = try await ProcessExecutor().run(
            sh, ["-c", "printf '%s' \"$SCENERY_X\"; exit 3"], environment: ["SCENERY_X": "hello"], timeout: 10)
        #expect(out.exitCode == 3)
        #expect(String(decoding: out.stdout, as: UTF8.self) == "hello")
    }

    @Test func signal_is_reported() async throws {
        let out = try await ProcessExecutor().run(sh, ["-c", "kill -9 $$"], environment: [:], timeout: 10)
        #expect(out.terminatedBySignal)
        #expect(out.exitCode == 9)
    }

    @Test func hang_times_out() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let pidFile = dir.appendingPathComponent("pid")
        let script = "echo $$ > '\(pidFile.path)'; exec sleep 30"
        let start = Date()
        do {
            _ = try await ProcessExecutor().run(sh, ["-c", script], environment: ["PATH": "/usr/bin:/bin"], timeout: 0.5)
            Issue.record("expected a timeout")
        } catch let e as RunnerError {
            guard case .timedOut = e else {
                Issue.record("expected timedOut, got \(e)")
                return
            }
        }
        #expect(Date().timeIntervalSince(start) < 10)
        let text = try String(contentsOf: pidFile, encoding: .utf8)
        let pid = try #require(pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines)))
        #expect(kill(pid, 0) == -1 && errno == ESRCH, "the child still runs")
    }

    /// The helper exits but a child it started still holds the pipes: the
    /// call must still end at the timeout.
    @Test func child_holding_the_pipes_times_out() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let pidFile = dir.appendingPathComponent("pid")
        let script = "sleep 30 & echo $! > '\(pidFile.path)'; echo done"
        let start = Date()
        var timedOut = false
        do {
            _ = try await ProcessExecutor().run(sh, ["-c", script], environment: ["PATH": "/usr/bin:/bin"], timeout: 0.5)
        } catch RunnerError.timedOut {
            timedOut = true
        }
        let pidText = try String(contentsOf: pidFile, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
        if let pid = pid_t(pidText) { kill(pid, SIGKILL) }
        #expect(timedOut)
        #expect(Date().timeIntervalSince(start) < 10)
    }

    /// Still running at the timeout, exits normally on SIGTERM while a child
    /// keeps stdout open: the call must still end.
    @Test func term_trapping_helper_with_child_holding_pipes_times_out() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let pidFile = dir.appendingPathComponent("pid")
        let script = "trap 'exit 0' TERM; (trap '' TERM; exec sleep 30) & echo $! > '\(pidFile.path)'; while :; do sleep 0.1; done"
        let start = Date()
        var timedOut = false
        do {
            _ = try await ProcessExecutor().run(sh, ["-c", script], environment: ["PATH": "/usr/bin:/bin"], timeout: 0.5)
        } catch RunnerError.timedOut {
            timedOut = true
        }
        if let text = try? String(contentsOf: pidFile, encoding: .utf8),
           let pid = pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines)) { kill(pid, SIGKILL) }
        #expect(timedOut)
        #expect(Date().timeIntervalSince(start) < 15)
    }

    /// Only a process we killed for the timeout counts as timed out; one that
    /// exited by itself keeps its output even if the timer fired meanwhile.
    @Test func timeout_applies_only_to_a_process_we_killed() {
        #expect(ProcessExecutor.wasKilledForTimeout(timedOut: true, bySignal: true, status: SIGTERM))
        #expect(ProcessExecutor.wasKilledForTimeout(timedOut: true, bySignal: true, status: SIGKILL))
        #expect(!ProcessExecutor.wasKilledForTimeout(timedOut: true, bySignal: false, status: 0))
        #expect(!ProcessExecutor.wasKilledForTimeout(timedOut: true, bySignal: true, status: SIGSEGV))
        #expect(!ProcessExecutor.wasKilledForTimeout(timedOut: false, bySignal: true, status: SIGTERM))
    }

    @Test func missing_executable_is_launch_failed() async throws {
        do {
            _ = try await ProcessExecutor().run(
                URL(fileURLWithPath: "/nonexistent/scenery"), ["inventory", "--json"], environment: [:], timeout: 5)
            Issue.record("expected launchFailed")
        } catch let e as RunnerError {
            guard case .launchFailed = e else {
                Issue.record("expected launchFailed, got \(e)")
                return
            }
        }
    }
}
