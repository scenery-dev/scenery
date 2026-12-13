import Foundation
import Testing
@testable import SceneryKit

struct LineDiffTests {
    private func hunks(_ old: String, _ new: String, context: Int = 3) -> [DiffHunk] {
        if case .hunks(let h) = LineDiff.diff(old: old, new: new, context: context) { return h }
        return []
    }

    private func numbered(_ range: ClosedRange<Int>) -> String {
        range.map { "line \($0)\n" }.joined()
    }

    @Test func same_text_is_identical() {
        #expect(LineDiff.diff(old: "a\nb\n", new: "a\nb\n") == .identical)
        #expect(LineDiff.diff(old: "", new: "") == .identical)
    }

    @Test func lines_split_on_newline_only_and_keep_carriage_returns() {
        let lines = LineDiff.lines("a\r\nb\r\n")
        #expect(lines == [TextLine(text: "a\r", missingNewline: false), TextLine(text: "b\r", missingNewline: false)])
        #expect(LineDiff.lines("") == [])
        #expect(LineDiff.lines("\n") == [TextLine(text: "", missingNewline: false)])
        #expect(LineDiff.lines("a\nb") == [TextLine(text: "a", missingNewline: false), TextLine(text: "b", missingNewline: true)])
    }

    @Test func an_empty_file_against_text_is_all_added() {
        let h = hunks("", "a\nb\n")
        #expect(h.count == 1)
        #expect(h[0].header == "@@ -0,0 +1,2 @@")
        #expect(h[0].lines.map(\.kind) == [.added, .added])
        #expect(h[0].lines.map(\.newNumber) == [1, 2])
        #expect(h[0].lines.allSatisfy { $0.oldNumber == nil })
    }

    @Test func text_against_an_empty_file_is_all_removed() {
        let h = hunks("a\nb\n", "")
        #expect(h.count == 1)
        #expect(h[0].header == "@@ -1,2 +0,0 @@")
        #expect(h[0].lines.map(\.kind) == [.removed, .removed])
        #expect(h[0].lines.map(\.oldNumber) == [1, 2])
    }

    @Test func one_changed_line_gets_three_lines_of_context_each_side() {
        let old = numbered(1...10)
        let new = old.replacingOccurrences(of: "line 5\n", with: "line five\n")
        let h = hunks(old, new)
        #expect(h.count == 1)
        #expect(h[0].header == "@@ -2,7 +2,7 @@")
        #expect(h[0].lines.map(\.kind) == [.context, .context, .context, .removed, .added, .context, .context, .context])
        #expect(h[0].lines[3].text == "line 5" && h[0].lines[3].oldNumber == 5 && h[0].lines[3].newNumber == nil)
        #expect(h[0].lines[4].text == "line five" && h[0].lines[4].newNumber == 5 && h[0].lines[4].oldNumber == nil)
        #expect(h[0].lines[0].oldNumber == 2 && h[0].lines[0].newNumber == 2)
    }

    @Test func added_only_lines_keep_both_numbers_on_context() {
        let old = numbered(1...6)
        let new = old.replacingOccurrences(of: "line 3\n", with: "line 3\nnew a\nnew b\n")
        let h = hunks(old, new)
        #expect(h.count == 1)
        #expect(h[0].header == "@@ -1,6 +1,8 @@")
        #expect(h[0].lines.filter { $0.kind == .added }.map(\.text) == ["new a", "new b"])
        #expect(h[0].lines.filter { $0.kind == .removed }.isEmpty)
        let after = h[0].lines.first { $0.text == "line 4" }
        #expect(after?.oldNumber == 4 && after?.newNumber == 6)
    }

    @Test func far_apart_changes_are_two_hunks_and_near_ones_merge() {
        let old = numbered(1...30)
        let far = old.replacingOccurrences(of: "line 2\n", with: "x\n").replacingOccurrences(of: "line 25\n", with: "y\n")
        #expect(hunks(old, far).count == 2)
        #expect(hunks(old, far).map(\.header) == ["@@ -1,5 +1,5 @@", "@@ -22,7 +22,7 @@"])
        // Six unchanged lines between two changes: the contexts touch, so one hunk.
        let near = old.replacingOccurrences(of: "line 10\n", with: "x\n").replacingOccurrences(of: "line 17\n", with: "y\n")
        #expect(hunks(old, near).count == 1)
        #expect(hunks(old, near).first?.header == "@@ -7,14 +7,14 @@")
        // Seven: two hunks.
        let apart = old.replacingOccurrences(of: "line 10\n", with: "x\n").replacingOccurrences(of: "line 18\n", with: "y\n")
        #expect(hunks(old, apart).count == 2)
    }

    @Test func a_missing_final_newline_is_a_change_and_is_marked() {
        let h = hunks("a\nb", "a\nb\n")
        #expect(h.count == 1)
        #expect(h[0].lines.map(\.kind) == [.context, .removed, .added])
        #expect(h[0].lines[1].text == "b" && h[0].lines[1].missingNewline)
        #expect(h[0].lines[2].text == "b" && !h[0].lines[2].missingNewline)
        #expect(LineDiff.diff(old: "a\nb", new: "a\nb") == .identical)
    }

    @Test func crlf_is_kept_as_it_is() {
        let h = hunks("a\r\nb\r\n", "a\r\nc\r\n")
        #expect(h[0].lines.map(\.text) == ["a\r", "b\r", "c\r"])
        // A file whose only change is its line endings shows every line changed.
        let endings = hunks("a\nb\n", "a\r\nb\r\n")
        #expect(endings[0].lines.filter { $0.kind == .removed }.count == 2)
        #expect(endings[0].lines.filter { $0.kind == .added }.count == 2)
    }

    @Test func zero_context_shows_only_the_change() {
        let old = numbered(1...10)
        let new = old.replacingOccurrences(of: "line 5\n", with: "five\n")
        #expect(hunks(old, new, context: 0).first?.header == "@@ -5 +5 @@")
        #expect(hunks(old, new, context: 0).first?.lines.count == 2)
    }

    @Test func over_the_line_cap_is_too_large() {
        #expect(LineDiff.diff(old: numbered(1...6), new: "x\n", lineCap: 5) == .tooLarge)
        #expect(LineDiff.diff(old: numbered(1...2), new: "x\n", lineCap: 5) != .tooLarge)
        #expect(LineDiff.lineCap >= 1_000)
    }

    @Test func the_largest_allowed_file_diffs_quickly() {
        // Two completely different files at the cap: the worst case the sheet can be asked for.
        let half = LineDiff.lineCap / 2
        let old = (0..<half).map { "old line \($0)\n" }.joined()
        let new = (0..<half).map { "new line \($0)\n" }.joined()
        let start = Date()
        let result = LineDiff.diff(old: old, new: new)
        let elapsed = Date().timeIntervalSince(start)
        guard case .hunks(let h) = result else { Issue.record("expected hunks"); return }
        #expect(h.count == 1)
        #expect(h[0].lines.count == 2 * half)
        #expect(elapsed < 3, "took \(elapsed)s")
    }

    @Test func a_long_file_with_one_change_is_fast_and_small() {
        let old = (0..<LineDiff.lineCap / 2 - 1).map { "row \($0)\n" }.joined()
        let new = old.replacingOccurrences(of: "row 2000\n", with: "changed\n")
        let start = Date()
        let h = hunks(old, new)
        #expect(Date().timeIntervalSince(start) < 1)
        #expect(h.count == 1 && h[0].lines.count == 8)
    }
}
