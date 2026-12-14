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

// MARK: Side by side

private let cursor = "skill:cursor:notes"

/// Three copies: the runner compared `claude` with `shared` and with `cursor`.
private func threeCopies() throws -> SyncCompareReport {
    func side(_ text: String?) -> String {
        guard let text else { return "null" }
        return #"{"kind":"file","size":\#(text.utf8.count),"sha256":"\#(text)","exec":false,"text":"\#(text)"}"#
    }
    func file(_ path: String, _ status: String, _ here: String?, _ other: String?) -> String {
        #"{"path":"\#(path)","status":"\#(status)","binary_or_large":false,"truncated":false,"here":\#(side(here)),"other":\#(side(other))}"#
    }
    let json = #"""
    {"schema":1,"command":"local_compare","presence":"free_mode","id":"\#(claude)","result":"compared","message":"",
     "name":"notes","truncated":false,"here":{"id":"\#(claude)","path":"~/.claude/skills/notes"},
     "against":[
      {"id":"\#(shared)","path":"~/.agents/skills/notes","published":false,
       "files":[\#(file("SKILL.md", "changed", "from claude\\n", "from shared\\n"))]},
      {"id":"\#(cursor)","path":"~/.cursor/skills/notes","published":false,
       "files":[\#(file("SKILL.md", "changed", "from claude\\n", "from cursor\\n")),
                \#(file("extra.md", "only_here", "extra\\n", nil))]}]}
    """#
    return try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Data(json.utf8))
}

private func texts(_ pair: CopyPair, _ path: String) -> (left: [String], right: [String])? {
    guard let f = pair.files.first(where: { $0.path == path }), case .split(let rows) = f.body else { return nil }
    return (rows.compactMap { $0.left?.text }, rows.compactMap { $0.right?.text })
}

struct CopyPairAttributionTests {
    @Test func the_left_column_holds_the_left_copys_text_whichever_copy_the_runner_compared() throws {
        // local-compare: here = Claude Code ("The Claude Code copy"), other = Shared ("The shared copy").
        let p = try #require(CopyDiffPresentation.make(try report("local-compare.json"), label: label))
        let a = try #require(p.pair(left: claude, leftName: "Claude Code", right: shared, rightName: "Shared"))
        let ta = try #require(texts(a, "SKILL.md"))
        #expect(ta.left.contains { $0.contains("Claude Code copy") } && !ta.left.contains { $0.contains("shared copy") })
        #expect(ta.right.contains { $0.contains("shared copy") } && !ta.right.contains { $0.contains("Claude Code copy") })
        let b = try #require(p.pair(left: shared, leftName: "Shared", right: claude, rightName: "Claude Code"))
        let tb = try #require(texts(b, "SKILL.md"))
        #expect(tb.left.contains { $0.contains("shared copy") } && tb.right.contains { $0.contains("Claude Code copy") })
        #expect(!tb.left.contains { $0.contains("Claude Code copy") })
    }

    @Test func the_teams_sync_compare_report_reads_the_same_way() throws {
        // sync-compare: here = the held Claude Code copy ("My copy."), other = the synced copy ("Synced copy.").
        let p = try #require(CopyDiffPresentation.make(try report("sync-compare.json"), label: label))
        let pair = try #require(p.pair(left: shared, leftName: "Shared", right: claude, rightName: "Claude Code"))
        let t = try #require(texts(pair, "SKILL.md"))
        #expect(t.left.contains("Synced copy.") && t.right.contains("My copy."))
        #expect(!t.left.contains("My copy.") && !t.right.contains("Synced copy."))
    }

    @Test func removed_lines_are_on_the_left_and_added_on_the_right() throws {
        let p = try #require(CopyDiffPresentation.make(try report("local-compare.json"), label: label))
        for (l, r) in [(claude, shared), (shared, claude)] {
            let pair = try #require(p.pair(left: l, leftName: "L", right: r, rightName: "R"))
            guard case .split(let rows) = pair.files[0].body else { Issue.record("no rows"); return }
            #expect(rows.compactMap(\.left).allSatisfy { $0.kind != .added })
            #expect(rows.compactMap(\.right).allSatisfy { $0.kind != .removed })
            #expect(rows.contains { $0.left?.kind == .removed && $0.right?.kind == .added })
        }
    }

    @Test func a_file_in_one_copy_says_which_copy_and_leaves_the_other_column_empty() throws {
        let p = try #require(CopyDiffPresentation.make(try report("sync-compare.json"), label: label))
        let a = try #require(p.pair(left: claude, leftName: "Claude Code", right: shared, rightName: "Shared"))
        let fa = try #require(a.files.first { $0.path == "checklist.md" })
        #expect(fa.statusText == "Only in Claude Code" && fa.missing == .right)
        let ta = try #require(texts(a, "checklist.md"))
        #expect(ta.left == ["- only in my copy"] && ta.right.isEmpty)
        let b = try #require(p.pair(left: shared, leftName: "Shared", right: claude, rightName: "Claude Code"))
        let fb = try #require(b.files.first { $0.path == "checklist.md" })
        #expect(fb.statusText == "Only in Claude Code" && fb.missing == .left)
        let tb = try #require(texts(b, "checklist.md"))
        #expect(tb.right == ["- only in my copy"] && tb.left.isEmpty)
        #expect(a.unchangedCount == 1 && fa.symbol != fb.symbol)
    }

    @Test func two_copies_the_runner_did_not_compare_are_compared_from_their_text() throws {
        let p = try #require(CopyDiffPresentation.make(try threeCopies(), label: label))
        #expect(p.copyIDs == [claude, shared, cursor])
        let pair = try #require(p.pair(left: cursor, leftName: "Cursor", right: shared, rightName: "Shared"))
        let t = try #require(texts(pair, "SKILL.md"))
        #expect(t.left == ["from cursor"] && t.right == ["from shared"])
        // extra.md is in neither of these two, so it is not listed.
        #expect(pair.files.map(\.path) == ["SKILL.md"])
        let withClaude = try #require(p.pair(left: shared, leftName: "Shared", right: cursor, rightName: "Cursor"))
        #expect(texts(withClaude, "SKILL.md")?.left == ["from shared"])
    }

    @Test func an_unknown_id_or_the_same_copy_twice_makes_no_pair() throws {
        let p = try #require(CopyDiffPresentation.make(try report("local-compare.json"), label: label))
        #expect(p.pair(left: claude, leftName: "a", right: "skill:nope", rightName: "b") == nil)
        #expect(p.pair(left: claude, leftName: "a", right: claude, rightName: "a") == nil)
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
