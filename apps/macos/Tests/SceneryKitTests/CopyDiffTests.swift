import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!

private func client(_ executor: FakeExecutor) -> ProcessRunnerClient {
    ProcessRunnerClient(helper: helper, registry: registry, executor: executor, baseEnvironment: [:])
}

private let claude = "skill:claude-code:notes"
private let shared = "skill:shared:notes"

private func report(_ file: String) throws -> SyncCompareReport {
    try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data(file))
}

private func label(_ id: String) -> String? {
    switch id {
    case claude: return "Claude Code"
    case shared: return "Shared"
    default: return nil
    }
}

// MARK: The runner call

struct LocalCompareClientTests {
    @Test func argv_has_the_flags_first_and_the_id_after_double_dash() async throws {
        let exec = try FakeExecutor(fixture: "local-compare.json")
        let r = try await client(exec).compareLocalCopy(id: claude)
        #expect(exec.calls.first?.arguments == ["local", "compare", "--json", "--", claude])
        #expect(r.exitCode == 0 && r.report.result == .compared)
        #expect(r.report.command == "local_compare" && r.report.presence == .freeMode)
        #expect(r.report.here?.id == claude && r.report.against.first?.id == shared)
        #expect(r.report.against.first?.published == false && r.report.against.first?.own == nil)
    }

    @Test func a_refusal_carries_its_report() async throws {
        let r = try await client(try FakeExecutor(fixture: "local-compare-refused.json")).compareLocalCopy(id: shared)
        #expect(r.exitCode == 2 && r.report.result == .refused && r.report.against.isEmpty)
    }

    @Test func a_blank_exit_2_is_a_usage_error_a_signal_and_a_stray_exit_are_unreadable() async throws {
        await #expect(throws: RunnerError.usage(stderr: "bad")) {
            _ = try await client(FakeExecutor(exitCode: 2, stderr: "bad")).compareLocalCopy(id: claude)
        }
        await #expect(throws: RunnerError.self) {
            _ = try await client(FakeExecutor(signal: true)).compareLocalCopy(id: claude)
        }
        await #expect(throws: RunnerError.self) {
            _ = try await client(FakeExecutor(exitCode: 9, stdout: try Fixtures.data("local-compare.json")))
                .compareLocalCopy(id: claude)
        }
    }
}

// MARK: The presentation

struct CopyDiffPresentationTests {
    @Test func the_sides_are_named_by_client_not_here_and_other() throws {
        let p = try #require(CopyDiffPresentation.make(try report("local-compare.json"), label: label))
        #expect(p.hereLabel == "Claude Code" && p.herePath == "~/.claude/skills/notes")
        let other = try #require(p.others.first)
        #expect(other.label == "Shared" && other.path == "~/.agents/skills/notes")
        #expect(p.legend(for: other) == "Lines marked + are only in Claude Code. Lines marked - are only in Shared.")
        let skill = try #require(other.files.first)
        #expect(skill.path == "SKILL.md" && skill.statusText == "Changed")
        guard case .diff(let hunks) = skill.content else { Issue.record("no diff"); return }
        let lines = hunks.flatMap(\.lines)
        // + is the first copy, - the other: the same direction the Compare sheet uses.
        #expect(lines.contains { $0.kind == .added && $0.text.contains("Claude Code copy") })
        #expect(lines.contains { $0.kind == .removed && $0.text.contains("shared copy") })
    }

    @Test func a_file_in_one_copy_says_which() throws {
        let p = try #require(CopyDiffPresentation.make(try report("sync-compare.json"), label: label))
        let files = try #require(p.others.first).files
        #expect(files.map(\.path) == ["SKILL.md", "checklist.md", "icon.png"], "unchanged files are not listed")
        #expect(files[1].statusText == "Only in Claude Code" && files[1].symbol == "plus.circle")
        #expect(try #require(p.others.first).unchangedCount == 1)
        #expect(files[2].content == .notText(here: files[2].content.sizes.0, other: files[2].content.sizes.1))
    }

    @Test func an_unknown_id_keeps_the_id_and_a_refusal_makes_nothing() throws {
        let p = try #require(CopyDiffPresentation.make(try report("local-compare.json"), label: { _ in nil }))
        #expect(p.hereLabel == claude)
        #expect(CopyDiffPresentation.make(try report("local-compare-refused.json"), label: label) == nil)
    }
}

private extension ComparePresentation.Content {
    var sizes: (String, String) {
        if case .notText(let a, let b) = self { return (a, b) }
        return ("", "")
    }
}

// MARK: The model

@MainActor
struct CopyDiffModelTests {
    private func status() throws -> RunnerStatus {
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        return RunnerStatus(schema: 1, presence: s.presence, signedIn: true, user: nil, org: nil, registry: s.registry,
                            daemonRunning: true, installKind: .userAgent, mdmManaged: false, managed: s.managed,
                            lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: .ok)
    }

    private func free(_ folder: AppFolder, _ f: FakeRunnerClient) async -> AppModel {
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return m
    }

    private func teams(_ folder: AppFolder, _ f: FakeRunnerClient) async throws -> AppModel {
        let snapshot = try f.inventoryResult.get()
        _ = try ScanStore(folder: folder).save(snapshot)
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: FakeHandoverClient(status: .success(try status())),
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        return m
    }

    @Test func free_mode_asks_local_compare_about_the_first_copy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient()
        f.compareLocalResult = .success(SyncCompareResult(report: try report("local-compare.json"), exitCode: 0))
        let m = await free(folder, f)
        let state = await m.compareCopies(ids: [shared, claude])
        #expect(f.calls.contains(.compareLocalCopy(claude)))
        #expect(!f.calls.contains { if case .compareCopy = $0 { return true } else { return false } })
        guard case .ready(let p) = state else { Issue.record("not ready: \(state)"); return }
        #expect(p.hereLabel == "Claude Code" && p.others.first?.label == "Shared")
    }

    @Test func teams_mode_asks_sync_compare_about_a_held_copy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        f.compareResult = .success(SyncCompareResult(report: try report("sync-compare.json"), exitCode: 0))
        let m = try await teams(folder, f)
        let state = await m.compareCopies(ids: [shared, claude])
        #expect(f.calls.contains(.compareCopy(claude)))
        #expect(!f.calls.contains { if case .compareLocalCopy = $0 { return true } else { return false } })
        guard case .ready(let p) = state else { Issue.record("not ready: \(state)"); return }
        #expect(p.others.first?.files.first?.path == "SKILL.md")
    }

    @Test func a_refusal_a_failure_or_a_missing_helper_leaves_the_sheet_without_a_diff() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient()
        let m = await free(folder, f)
        f.compareLocalResult = .success(SyncCompareResult(report: try report("local-compare-refused.json"), exitCode: 2))
        #expect(await m.compareCopies(ids: [claude, shared]) == .unavailable)
        f.compareLocalResult = .success(SyncCompareResult(report: try report("local-compare.json"), exitCode: 1))
        #expect(await m.compareCopies(ids: [claude, shared]) == .unavailable)
        f.compareLocalResult = .failure(.helperMissing)
        #expect(await m.compareCopies(ids: [claude, shared]) == .unavailable)
        // A single copy has nothing to compare, and nothing is run for it.
        let before = f.calls.count
        #expect(await m.compareCopies(ids: [claude]) == .unavailable)
        #expect(f.calls.count == before)
    }

    @Test func comparing_never_runs_a_change_or_blocks_keeping() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient()
        f.compareLocalResult = .success(SyncCompareResult(report: try report("local-compare.json"), exitCode: 0))
        let m = await free(folder, f)
        let before = f.calls.count
        _ = await m.compareCopies(ids: [claude, shared])
        #expect(!m.isBusy)
        #expect(f.calls.dropFirst(before).count == 1)
    }
}
