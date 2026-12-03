import Foundation
import Testing
@testable import SceneryKit

struct ActionSummaryTests {
    private func summary(_ file: String) throws -> ActionSummary {
        ActionSummarizer.summarize(LocalCommandResult(
            report: try Fixtures.report(file), exitCode: try Fixtures.entry(file).exit))
    }

    private func result(_ outcome: LocalOutcome, id: String = "skill:claude-code:x", exit: Int32,
                        candidates: [String] = []) -> LocalCommandResult {
        LocalCommandResult(
            report: LocalReport(
                schema: 1, command: "manage", presence: .freeMode,
                results: [LocalItemResult(id: id, result: outcome, message: "m", candidates: candidates)],
                setAside: nil),
            exitCode: exit)
    }

    @Test func conflict_fixture_gives_one_group() throws {
        let s = try summary("local-manage-conflict.json")
        #expect(s.conflicts == [ConflictGroup(candidates: ["skill:claude-code:notes", "skill:shared:notes"])])
        #expect(s.conflicts.first?.id == "skill:claude-code:notes|skill:shared:notes")
        #expect(s.succeeded == ["skill:claude-code:fetcher", "skill:claude-code:pdf-tools"])
        #expect(s.changed.isEmpty)
    }

    @Test func keep_fixture_all_succeeded() throws {
        let s = try summary("local-manage-keep.json")
        #expect(s.succeeded == ["skill:claude-code:notes", "skill:shared:notes"])
        #expect(s.conflicts.isEmpty && s.failures.isEmpty && s.notices.isEmpty)
    }

    @Test func changed_fixture() throws {
        let s = try summary("local-manage-changed.json")
        #expect(s.changed == ["skill:claude-code:drafts"])
        #expect(s.succeeded.isEmpty)
    }

    @Test func refused_fixture_sets_full_runner() throws {
        let s = try summary("local-manage-refused.json")
        #expect(s.fullRunnerRefused)
        #expect(s.succeeded.isEmpty)
    }

    @Test func disable_fixture_notices() throws {
        let s = try summary("local-disable.json")
        #expect(s.succeeded.count == 2)
        #expect(s.notices == [
            ItemNotice(id: "plugin:claude-code:github@claude-plugins-official",
                       text: "Built in. Scenery leaves it alone."),
            ItemNotice(id: "mcp:claude-code:github",
                       text: "MCP servers are a Scenery for teams feature. Nothing was changed."),
        ])
    }

    @Test func failed_fixture_keeps_runner_message() throws {
        let s = try summary("local-disable-failed.json")
        #expect(s.failures.count == 1)
        #expect(s.failures[0].text.hasPrefix("~/.claude/settings.json is not valid JSON"))
    }

    @Test func unknown_outcome_is_a_failure() {
        let s = ActionSummarizer.summarize(result(.unknown, exit: 0))
        #expect(s.failures == [ItemNotice(
            id: "skill:claude-code:x", text: "The helper returned a result this app does not know. Update Scenery.")])
    }

    @Test func unsupported_and_not_found_notices() {
        #expect(ActionSummarizer.summarize(result(.unsupported, exit: 0)).notices.first?.text
            == "Scenery can't change this item here yet. Nothing was changed.")
        #expect(ActionSummarizer.summarize(result(.notFound, exit: 0)).notices.first?.text
            == "This item is no longer there. The list is updated.")
    }

    @Test func not_found_on_toggle_or_remove_shows_the_runner_message() {
        for command in ["disable", "enable", "remove"] {
            let r = LocalCommandResult(
                report: LocalReport(
                    schema: 1, command: command, presence: .freeMode,
                    results: [LocalItemResult(id: "plugin:claude-code:p@m", result: .notFound,
                                              message: "Scenery did not turn this off.", candidates: [])],
                    setAside: nil),
                exitCode: 0)
            #expect(ActionSummarizer.summarize(r).notices.first?.text == "Scenery did not turn this off.", "\(command)")
        }
    }

    @Test func every_succeeded_outcome_counts() {
        for o in [LocalOutcome.managed, .disabled, .enabled, .removed, .off, .on, .restored] {
            #expect(ActionSummarizer.summarize(result(o, exit: 0)).succeeded == ["skill:claude-code:x"], "\(o)")
        }
    }

    @Test func exit_1_without_failed_adds_failure() {
        let s = ActionSummarizer.summarize(result(.managed, exit: 1))
        #expect(s.failures == [ItemNotice(id: "", text: "Something went wrong. Nothing more was changed.")])
        // A reported failure is not doubled.
        #expect(ActionSummarizer.summarize(result(.failed, exit: 1)).failures.count == 1)
    }

    @Test func exit_3_without_changed_is_changed() {
        let s = ActionSummarizer.summarize(result(.managed, exit: 3))
        #expect(s.changed == ["skill:claude-code:x"])
        // A conflict already explains exit 3.
        let c = ActionSummarizer.summarize(result(.conflict, exit: 3, candidates: ["a:b:c", "a:d:c"]))
        #expect(c.changed.isEmpty && c.conflicts.count == 1)
    }

    @Test func lines_use_names_and_copy() throws {
        let lines = ActionSummarizer.lines(try summary("local-manage-conflict.json"))
        #expect(lines.contains("Done: 2 items."))
        #expect(lines.contains("Not managed yet: copies of notes differ"))
        #expect(ActionSummarizer.displayName("plugin:claude-code:acme-toolkit@acme") == "acme-toolkit@acme")
    }

    @Test func refused_with_full_runner_presence_is_the_sync_message() {
        var r = result(.refused, exit: 2)
        r = LocalCommandResult(report: LocalReport(schema: 1, command: "manage", presence: .fullRunner,
            results: r.report.results, setAside: nil), exitCode: 2)
        let s = ActionSummarizer.summarize(r)
        #expect(s.fullRunnerRefused)
        #expect(s.notices.isEmpty)
    }

    @Test func item_level_refused_shows_the_runner_message() {
        let s = ActionSummarizer.summarize(result(.refused, exit: 0))
        #expect(!s.fullRunnerRefused)
        #expect(s.notices == [ItemNotice(id: "skill:claude-code:x", text: "m")])
    }
}
