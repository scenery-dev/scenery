import Foundation
import Testing
@testable import SceneryKit

struct MarketClientTests {
    private let helper = URL(fileURLWithPath: "/x/scenery")
    private let registry = URL(string: "https://dev.scenery.dev")!

    private func client(_ executor: CommandExecutor) -> ProcessRunnerClient {
        ProcessRunnerClient(helper: helper, registry: registry, executor: executor, baseEnvironment: [:])
    }

    /// The fixture's stdout for any call, recording argv and timeout.
    private final class Recorder: CommandExecutor, @unchecked Sendable {
        var args: [[String]] = []
        var timeouts: [TimeInterval] = []
        let out: CommandOutput
        init(_ out: CommandOutput) { self.out = out }
        func run(_ executable: URL, _ arguments: [String], environment: [String: String],
                 timeout: TimeInterval) async throws -> CommandOutput {
            args.append(arguments)
            timeouts.append(timeout)
            return out
        }
    }

    private func fixtureOutput(_ file: String) throws -> CommandOutput {
        CommandOutput(exitCode: try Fixtures.entry(file).exit, terminatedBySignal: false,
                      stdout: try Fixtures.data(file), stderr: Data())
    }

    @Test func install_argv_with_accept() async throws {
        let rec = Recorder(try fixtureOutput("market-install-accepted.json"))
        _ = try await client(rec).marketInstall(["market:o/r:skill:a", "market:o/r:skill:b"], acceptFindings: true)
        #expect(rec.args == [["market", "install", "--accept-findings", "--json", "--", "market:o/r:skill:a", "market:o/r:skill:b"]])
        #expect(rec.timeouts == [300])
        _ = try await client(rec).marketInstall(["market:o/r:skill:a"], acceptFindings: false)
        #expect(rec.args[1] == ["market", "install", "--json", "--", "market:o/r:skill:a"])
    }

    @Test func add_uses_fetch_timeout() async throws {
        let rec = Recorder(try fixtureOutput("market-add.json"))
        _ = try await client(rec).marketAdd("owner/repo")
        _ = try await client(rec).marketRefresh("owner/repo")
        #expect(rec.args == [["market", "add", "--json", "--", "owner/repo"], ["market", "refresh", "--json", "--", "owner/repo"]])
        #expect(rec.timeouts == [600, 600])
    }

    @Test func user_text_never_reads_as_a_flag() async throws {
        let rec = Recorder(try fixtureOutput("market-add.json"))
        _ = try await client(rec).marketAdd("-h")
        _ = try await client(rec).marketRefresh("--json")
        // Flags come first and `--` ends them, so the text is a plain value.
        #expect(rec.args == [["market", "add", "--json", "--", "-h"], ["market", "refresh", "--json", "--", "--json"]])
    }

    @Test func other_commands_use_local_timeout() async throws {
        let rec = Recorder(try fixtureOutput("market-add.json"))
        let c = client(rec)
        _ = try await c.marketList()
        _ = try await c.marketRemove("o/r")
        _ = try await c.marketUpdate(["market:o/r:skill:i"], acceptFindings: true)
        _ = try await c.marketUninstall(["market:o/r:skill:i", "market:o/r:skill:j"])
        #expect(rec.args == [["market", "list", "--json"], ["market", "remove", "--json", "--", "o/r"],
                             ["market", "update", "--accept-findings", "--json", "--", "market:o/r:skill:i"],
                             ["market", "uninstall", "--json", "--", "market:o/r:skill:i", "market:o/r:skill:j"]])
        #expect(rec.timeouts == [300, 300, 300, 300])
    }

    @Test func exit_codes_0_to_3_carry_reports() async throws {
        for (file, exit) in [("market-install-findings.json", Int32(3)), ("market-add-not-found.json", 1),
                             ("market-refused.json", 2), ("market-install.json", 0)] {
            let result = try await client(Recorder(try fixtureOutput(file))).marketInstall(["market:o/r:skill:x"], acceptFindings: false)
            #expect(result.exitCode == exit, "\(file)")
            #expect(result.report.schema == 1)
        }
    }

    @Test func exit_2_blank_stdout_is_usage() async throws {
        let rec = Recorder(CommandOutput(exitCode: 2, terminatedBySignal: false, stdout: Data(),
                                         stderr: Data("bad".utf8)))
        await #expect(throws: RunnerError.usage(stderr: "bad")) { try await client(rec).marketList() }
    }

    @Test func signal_and_other_schema_are_errors() async throws {
        let killed = Recorder(CommandOutput(exitCode: 15, terminatedBySignal: true, stdout: Data(), stderr: Data()))
        await #expect(throws: RunnerError.self) { try await client(killed).marketList() }
        let v2 = Recorder(CommandOutput(exitCode: 0, terminatedBySignal: false,
                                        stdout: Data(#"{"schema":2}"#.utf8), stderr: Data()))
        await #expect(throws: RunnerError.incompatibleSchema(2)) { try await client(v2).marketList() }
    }

    @Test func missing_helper_throws() async throws {
        await #expect(throws: RunnerError.helperMissing) { try await MissingHelperRunner().marketList() }
    }
}
