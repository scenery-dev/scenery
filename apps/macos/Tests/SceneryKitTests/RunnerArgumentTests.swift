import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")

private func client(_ executor: FakeExecutor) -> ProcessRunnerClient {
    ProcessRunnerClient(helper: helper, registry: URL(string: "https://app.scenery.dev")!, executor: executor,
                        baseEnvironment: ["HOME": "/Users/someone"])
}

/// Every id reaches the runner where it can only be a value: after `--` for a positional, in the `--flag=<id>` form
/// for a flag's argument. An id the app does not know the shape of never reaches the process.
struct RunnerArgumentTests {
    static let bad = ["-h", "--json", "--all", "", "skill", "notes", "skill:a\nb", "skill:a\0b", "skill:a\rb",
                      "x:skill:a", " skill:a", "skill:"]

    @Test func known_id_shapes() {
        for id in ["skill:claude-code:notes", "skill:shared:notes", "mcp:shared:github", "plugin:claude-code:a@b",
                   "plugin:shared:a@scn-o-r", "market:o/r:skill:x", "removed:notes:1", "removed-plugin:a@b:1",
                   "skill:shared:-dash"] {
            #expect(ProcessRunnerClient.isKnownID(id), "\(id)")
        }
        for id in Self.bad { #expect(!ProcessRunnerClient.isKnownID(id), "\(id.debugDescription)") }
    }

    @Test func sync_compare_puts_the_id_after_the_flags() async throws {
        let exec = try FakeExecutor(fixture: "sync-compare.json")
        _ = try await client(exec).compareCopy(id: "skill:claude-code:notes")
        #expect(exec.calls.map(\.arguments) == [["sync", "compare", "--json", "--", "skill:claude-code:notes"]])
    }

    @Test func local_compare_puts_the_id_after_the_flags() async throws {
        let exec = try FakeExecutor(fixture: "local-compare.json")
        _ = try await client(exec).compareLocalCopy(id: "skill:claude-code:notes")
        #expect(exec.calls.map(\.arguments) == [["local", "compare", "--json", "--", "skill:claude-code:notes"]])
    }

    @Test func sync_choose_keep_and_use_take_the_equals_form() async throws {
        let keep = try FakeExecutor(fixture: "sync-choose.json")
        _ = try await client(keep).chooseCopy(keep: "skill:shared:notes")
        #expect(keep.calls.map(\.arguments) == [["sync", "choose", "--keep=skill:shared:notes", "--json"]])
        let use = try FakeExecutor(fixture: "sync-use.json")
        _ = try await client(use).useCopy(id: "skill:claude-code:notes")
        #expect(use.calls.map(\.arguments) == [["sync", "choose", "--use=skill:claude-code:notes", "--json"]])
    }

    @Test func manage_ids_and_keep_take_the_equals_form() async throws {
        let exec = try FakeExecutor(fixture: "local-manage-keep.json")
        let p = "/tmp/inventory.json"
        _ = try await client(exec).manage(from: URL(fileURLWithPath: p),
                                          selection: .ids(["skill:a:x", "skill:b:x"]), keep: ["skill:b:x"])
        #expect(exec.calls.map(\.arguments)
                == [["local", "manage", "--from", p, "--id=skill:a:x", "--id=skill:b:x", "--keep=skill:b:x", "--json"]])
    }

    @Test func positional_local_and_market_ids_stay_after_the_flags() async throws {
        let exec = try FakeExecutor(fixture: "local-disable.json")
        let c = client(exec)
        _ = try await c.disable(["skill:a:x"])
        _ = try await c.enable(["skill:a:x"])
        _ = try await c.remove(["skill:a:x"])
        _ = try await c.restoreOne(["removed:x:1"])
        #expect(exec.calls.map(\.arguments) == [
            ["local", "disable", "--json", "--", "skill:a:x"], ["local", "enable", "--json", "--", "skill:a:x"],
            ["local", "remove", "--json", "--", "skill:a:x"], ["local", "restore-one", "--json", "--", "removed:x:1"],
        ])
        let market = try FakeExecutor(fixture: "market-install.json")
        _ = try await client(market).marketInstall(["market:o/r:skill:x"], acceptFindings: true)
        #expect(market.calls.map(\.arguments) == [["market", "install", "--accept-findings", "--json", "--", "market:o/r:skill:x"]])
    }

    /// An id starting with `-`, an id of no known kind, or one holding a NUL or a line break never spawns anything.
    @Test func a_bad_id_never_reaches_the_process() async throws {
        let exec = FakeExecutor(stdout: Data())
        let c = client(exec)
        for id in Self.bad {
            await #expect(throws: RunnerError.self) { _ = try await c.compareCopy(id: id) }
            await #expect(throws: RunnerError.self) { _ = try await c.compareLocalCopy(id: id) }
            await #expect(throws: RunnerError.self) { _ = try await c.chooseCopy(keep: id) }
            await #expect(throws: RunnerError.self) { _ = try await c.useCopy(id: id) }
            await #expect(throws: RunnerError.self) { _ = try await c.disable(["skill:ok:x", id]) }
            await #expect(throws: RunnerError.self) { _ = try await c.enable([id]) }
            await #expect(throws: RunnerError.self) { _ = try await c.remove([id]) }
            await #expect(throws: RunnerError.self) { _ = try await c.restoreOne([id]) }
            await #expect(throws: RunnerError.self) {
                _ = try await c.manage(from: URL(fileURLWithPath: "/tmp/i.json"), selection: .ids([id]), keep: [])
            }
            await #expect(throws: RunnerError.self) {
                _ = try await c.manage(from: URL(fileURLWithPath: "/tmp/i.json"), selection: .all, keep: [id])
            }
            await #expect(throws: RunnerError.self) { _ = try await c.marketPlan(id) }
            await #expect(throws: RunnerError.self) { _ = try await c.marketInstall([id], acceptFindings: false) }
            await #expect(throws: RunnerError.self) { _ = try await c.marketUpdate([id], acceptFindings: false) }
            await #expect(throws: RunnerError.self) { _ = try await c.marketUninstall([id]) }
        }
        #expect(exec.calls.isEmpty)
    }
}
