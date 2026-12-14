import Foundation

/// One side of one row of a side-by-side diff: a line of that copy's file with that copy's own line number.
public struct SplitCell: Equatable {
    public let number: Int
    public let text: String
    /// `.removed` on the left (only in the left copy), `.added` on the right (only in the right copy), else `.context`.
    public let kind: DiffLineKind
    public let missingNewline: Bool
}

/// One row of a side-by-side diff: a hunk separator, or a pair of cells. A line that exists on one side only has
/// no cell on the other.
public struct SplitRow: Equatable {
    /// The "@@ -2,7 +2,7 @@" line between hunks; such a row has no cells.
    public let header: String?
    public let left: SplitCell?
    public let right: SplitCell?
}

extension DiffHunk {
    /// The same changes seen from the other file: removed and added swap, so do the line numbers and ranges.
    public func flipped() -> DiffHunk {
        DiffHunk(oldStart: newStart, oldCount: newCount, newStart: oldStart, newCount: oldCount,
                 lines: lines.map {
                     DiffLine(kind: $0.kind == .added ? .removed : ($0.kind == .removed ? .added : .context),
                              text: $0.text, oldNumber: $0.newNumber, newNumber: $0.oldNumber,
                              missingNewline: $0.missingNewline)
                 })
    }
}

/// Aligns a unified diff into rows for two columns, as a git GUI does: the old file's lines on the left, the new
/// file's on the right, a run of removed lines paired row by row with the added lines that follow it.
public enum SplitDiff {
    public static func rows(from hunks: [DiffHunk]) -> [SplitRow] {
        var rows: [SplitRow] = []
        for hunk in hunks {
            rows.append(SplitRow(header: hunk.header, left: nil, right: nil))
            var removed: [SplitCell] = []
            var added: [SplitCell] = []
            func flush() {
                for i in 0..<max(removed.count, added.count) {
                    rows.append(SplitRow(header: nil, left: i < removed.count ? removed[i] : nil,
                                         right: i < added.count ? added[i] : nil))
                }
                removed = []
                added = []
            }
            for line in hunk.lines {
                switch line.kind {
                case .removed:
                    removed.append(SplitCell(number: line.oldNumber ?? 0, text: line.text, kind: .removed,
                                             missingNewline: line.missingNewline))
                case .added:
                    added.append(SplitCell(number: line.newNumber ?? 0, text: line.text, kind: .added,
                                           missingNewline: line.missingNewline))
                case .context:
                    flush()
                    rows.append(SplitRow(
                        header: nil,
                        left: SplitCell(number: line.oldNumber ?? 0, text: line.text, kind: .context,
                                        missingNewline: line.missingNewline),
                        right: SplitCell(number: line.newNumber ?? 0, text: line.text, kind: .context,
                                         missingNewline: line.missingNewline)))
                }
            }
            flush()
        }
        return rows
    }
}
