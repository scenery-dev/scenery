import Testing
@testable import SceneryKit

private func rows(_ old: String, _ new: String, context: Int = 3) -> [SplitRow] {
    guard case .hunks(let h) = LineDiff.diff(old: old, new: new, context: context) else { return [] }
    return SplitDiff.rows(from: h)
}

private func shape(_ r: [SplitRow]) -> [String] {
    r.map { row in
        if let h = row.header { return h }
        func c(_ x: SplitCell?) -> String { x.map { "\($0.number):\($0.text)" } ?? "-" }
        return "\(c(row.left)) | \(c(row.right))"
    }
}

struct SplitDiffTests {
    @Test func a_removed_line_is_paired_with_the_added_line_after_it() {
        let r = rows("a\nb\nc\n", "a\nB\nc\n", context: 1)
        #expect(shape(r) == ["@@ -1,3 +1,3 @@", "1:a | 1:a", "2:b | 2:B", "3:c | 3:c"])
        #expect(r[2].left?.kind == .removed && r[2].right?.kind == .added)
        #expect(r[1].left?.kind == .context && r[1].right?.kind == .context)
    }

    @Test func unequal_runs_leave_the_short_side_empty() {
        let more = rows("a\nb\n", "a\nX\nY\nZ\n", context: 0)
        #expect(shape(more) == ["@@ -2 +2,3 @@", "2:b | 2:X", "- | 3:Y", "- | 4:Z"])
        let fewer = rows("a\nX\nY\nZ\n", "a\nb\n", context: 0)
        #expect(shape(fewer) == ["@@ -2,3 +2 @@", "2:X | 2:b", "3:Y | -", "4:Z | -"])
    }

    @Test func only_added_lines_have_no_left_cell() {
        let r = rows("a\n", "a\nb\nc\n", context: 0)
        #expect(shape(r) == ["@@ -1,0 +2,2 @@", "- | 2:b", "- | 3:c"])
        #expect(r.dropFirst().allSatisfy { $0.left == nil && $0.right?.kind == .added })
    }

    @Test func only_removed_lines_have_no_right_cell() {
        let r = rows("a\nb\nc\n", "a\n", context: 0)
        #expect(shape(r) == ["@@ -2,2 +1,0 @@", "2:b | -", "3:c | -"])
        #expect(r.dropFirst().allSatisfy { $0.right == nil && $0.left?.kind == .removed })
    }

    @Test func each_side_keeps_its_own_line_numbers() {
        let r = rows("x\ny\nz\n", "new\nx\ny\nq\n", context: 5)
        let lefts = r.compactMap(\.left).map(\.number)
        let rights = r.compactMap(\.right).map(\.number)
        #expect(lefts == [1, 2, 3] && rights == [1, 2, 3, 4])
    }

    @Test func the_missing_newline_marker_stays_on_the_line_it_belongs_to() {
        let r = rows("a\nb", "a\nb\n", context: 0)
        #expect(r.contains { $0.left?.missingNewline == true && $0.right?.missingNewline == false })
    }

    @Test func two_hunks_are_separated_by_a_header_row() {
        let old = (1...30).map { "l\($0)\n" }.joined()
        let new = old.replacingOccurrences(of: "l2\n", with: "L2\n").replacingOccurrences(of: "l28\n", with: "L28\n")
        let r = rows(old, new, context: 1)
        #expect(r.filter { $0.header != nil }.count == 2)
        #expect(r.filter { $0.header != nil }.allSatisfy { $0.left == nil && $0.right == nil })
    }

    @Test func flipping_swaps_the_sides() {
        guard case .hunks(let h) = LineDiff.diff(old: "old\n", new: "new\n") else { Issue.record("no diff"); return }
        let r = SplitDiff.rows(from: h.map { $0.flipped() })
        let line = r.first { $0.header == nil }
        #expect(line?.left?.text == "new" && line?.right?.text == "old")
        #expect(line?.left?.kind == .removed && line?.right?.kind == .added)
        #expect(h[0].flipped().flipped() == h[0])
    }

    @Test func no_hunks_make_no_rows() {
        #expect(SplitDiff.rows(from: []).isEmpty)
    }
}
