import Testing
@testable import SceneryKit

@Suite struct UninstallSummaryTests {
    /// The runner's own lines (`uninstall.rs` print_plan / print_summary, `uninstall_free.rs` print_items).
    static let done = """
    Scenery uninstall plan:
      • 0 brokered MCP server(s) will be removed completely (they can't run without Scenery).
      • 2 of your own tool(s) will be kept in place, just unregistered.
      • The scenery entry will be stripped from 2 AI client config(s).
      • The background service will be stopped and removed.
    Would restore 3 free-mode item(s):
      • ledger:claude-code (managed)
      • skill:shared:ask-matt (managed)
      • skill:shared:notes (managed)
      restored  ledger:claude-code  put back
      restored  skill:shared:ask-matt  put back
      restored  skill:shared:notes  put back
      Kept Scenery's copy at ~/Library/Application Support/Scenery/set-aside/notes (the original path holds something else).

    Done. Scenery removed.
      Removed completely: 0   Kept (unregistered): 2   Restored: 3
      Kept YOUR current version of pdf-tools at ~/.claude/skills/pdf-tools (original copy: ~/backups/pdf-tools)
      Restore report: ~/Library/Application Support/Scenery/restore-report.md
                   (json: ~/Library/Application Support/Scenery/restore-report.json)

    Restart your AI client(s) to apply the change.
    """

    @Test func a_finished_restore_reads_in_plain_words() {
        let s = UninstallSummary.make(UninstallOutcome(exitCode: 0, text: Self.done))
        #expect(s.succeeded)
        #expect(s.title == "Scenery was removed from this Mac")
        #expect(s.lines == [
            "3 items were put back the way they were before Scenery.",
            "Scenery was taken out of 2 AI apps.",
            "Scenery's background service was stopped and removed.",
            "2 of your own tools stayed where they are.",
            "Your current version of pdf-tools was kept at ~/.claude/skills/pdf-tools. The original is saved at ~/backups/pdf-tools.",
            "Restart your AI apps to see the change.",
        ])
        #expect(s.problems.isEmpty)
        #expect(s.setAside == ["~/Library/Application Support/Scenery/set-aside/notes"])
        #expect(s.reportPath == "~/Library/Application Support/Scenery/restore-report.md")
        // No internal id reaches the summary.
        #expect(!(s.lines + s.problems).contains { $0.contains("ledger:") || $0.contains("skill:shared:") })
    }

    @Test func a_failed_item_and_warnings_are_named() {
        let text = """
          restored  skill:shared:notes  put back
          FAILED    skill:claude-code:fetcher  the backup is missing
          ⚠ 2 warning(s) — see the report.
        """
        let s = UninstallSummary.make(UninstallOutcome(exitCode: 1, text: text))
        #expect(!s.succeeded)
        #expect(s.title == "Restore did not finish")
        #expect(s.lines.first == "Some of your setup may not be back yet. You can try again from Scenery on this Mac.")
        #expect(s.lines.contains("1 item was put back the way it was before Scenery."))
        #expect(!s.lines.contains("Restart your AI apps to see the change."))
        #expect(s.problems == ["fetcher could not be put back: the backup is missing",
                               "2 things need a check by hand. Open the report to see them."])
    }

    /// Output this build does not know: a title, the restart line, and nothing invented.
    @Test func unknown_output_claims_nothing() {
        let s = UninstallSummary.make(UninstallOutcome(exitCode: 0, text: "Scenery uninstalled."))
        #expect(s.lines == ["Restart your AI apps to see the change."])
        #expect(s.problems.isEmpty && s.setAside.isEmpty && s.reportPath == nil)
        let f = UninstallSummary.make(UninstallOutcome(exitCode: 1, text: "boom"))
        #expect(f.lines == ["Some of your setup may not be back yet. You can try again from Scenery on this Mac."])
    }
}
