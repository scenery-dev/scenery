import Foundation

/// One line of a text file: split on "\n" only, so a "\r" before it stays part of the line, as it is in the file.
public struct TextLine: Equatable, Hashable {
    public let text: String
    /// The file's last line has no "\n" after it.
    public let missingNewline: Bool

    public init(text: String, missingNewline: Bool) {
        self.text = text
        self.missingNewline = missingNewline
    }
}

public enum DiffLineKind: Equatable { case context, added, removed }

/// One line of a unified diff. `oldNumber` is the line in the old file (none for an added line), `newNumber` in
/// the new one (none for a removed line); both are 1-based.
public struct DiffLine: Equatable {
    public let kind: DiffLineKind
    public let text: String
    public let oldNumber: Int?
    public let newNumber: Int?
    public let missingNewline: Bool
}

/// One hunk: a run of changes with up to `context` unchanged lines around it.
public struct DiffHunk: Equatable {
    /// 1-based; for an empty range, the line before it (0 at the top), as `diff -u` writes it.
    public let oldStart: Int
    public let oldCount: Int
    public let newStart: Int
    public let newCount: Int
    public let lines: [DiffLine]

    /// "@@ -2,7 +2,7 @@" (a count of 1 is left out, as `diff -u` does).
    public var header: String {
        func range(_ start: Int, _ count: Int) -> String { count == 1 ? "\(start)" : "\(start),\(count)" }
        return "@@ -\(range(oldStart, oldCount)) +\(range(newStart, newCount)) @@"
    }
}

public enum LineDiffResult: Equatable {
    case identical
    case hunks([DiffHunk])
    /// More lines than `LineDiff.lineCap` in the two files together: not diffed.
    case tooLarge
}

/// A unified line diff from Swift's `CollectionDifference` (Myers), with hunks of `context` lines.
/// Lines are compared exactly (a line ending or a missing final newline is a change). The two files together may
/// have at most `lineCap` lines; beyond that the work could take seconds, so the caller shows a note instead.
public enum LineDiff {
    /// Lines in the old and the new file together. Past it the file is not diffed: the compare sheet says "File too
    /// large to compare here." for it (the rest of the files still diff). Measured on a debug build, two fully
    /// different 5,000-line files take about 0.8 s, so the diffs are built off the main actor.
    public static let lineCap = 10_000

    public static func lines(_ text: String) -> [TextLine] {
        guard !text.isEmpty else { return [] }
        var parts = text.utf8.split(separator: UInt8(ascii: "\n"), omittingEmptySubsequences: false)
            .map { String(decoding: $0, as: UTF8.self) }
        if text.utf8.last == UInt8(ascii: "\n") {
            parts.removeLast()
            return parts.map { TextLine(text: $0, missingNewline: false) }
        }
        return parts.enumerated().map { TextLine(text: $0.element, missingNewline: $0.offset == parts.count - 1) }
    }

    public static func diff(old: String, new: String, context: Int = 3, lineCap: Int = lineCap) -> LineDiffResult {
        let a = lines(old)
        let b = lines(new)
        if a.count + b.count > lineCap { return .tooLarge }
        if a == b { return .identical }
        // Common ends are trimmed first: most edits are small, and Myers' work grows with the lines it sees.
        var prefix = 0
        while prefix < a.count, prefix < b.count, a[prefix] == b[prefix] { prefix += 1 }
        var suffix = 0
        while suffix < a.count - prefix, suffix < b.count - prefix,
              a[a.count - 1 - suffix] == b[b.count - 1 - suffix] { suffix += 1 }
        let midA = Array(a[prefix..<(a.count - suffix)])
        let midB = Array(b[prefix..<(b.count - suffix)])
        var removed = Set<Int>()
        var inserted = Set<Int>()
        for change in midB.difference(from: midA) {
            switch change {
            case .remove(let offset, _, _): removed.insert(offset + prefix)
            case .insert(let offset, _, _): inserted.insert(offset + prefix)
            }
        }
        // The whole edit script: removals before insertions inside a change, unchanged lines in order.
        var script: [DiffLine] = []
        var i = 0, j = 0
        while i < a.count || j < b.count {
            if i < a.count, removed.contains(i) {
                script.append(DiffLine(kind: .removed, text: a[i].text, oldNumber: i + 1, newNumber: nil,
                                       missingNewline: a[i].missingNewline))
                i += 1
            } else if j < b.count, inserted.contains(j) {
                script.append(DiffLine(kind: .added, text: b[j].text, oldNumber: nil, newNumber: j + 1,
                                       missingNewline: b[j].missingNewline))
                j += 1
            } else {
                script.append(DiffLine(kind: .context, text: a[i].text, oldNumber: i + 1, newNumber: j + 1,
                                       missingNewline: a[i].missingNewline))
                i += 1
                j += 1
            }
        }
        return .hunks(hunks(script, context: max(0, context)))
    }

    private static func hunks(_ script: [DiffLine], context: Int) -> [DiffHunk] {
        let changes = script.indices.filter { script[$0].kind != .context }
        guard let first = changes.first else { return [] }
        // Ranges of the script to show, merged when their context would touch.
        var ranges: [ClosedRange<Int>] = []
        var start = first, end = first
        for c in changes.dropFirst() {
            if c - end - 1 <= 2 * context {
                end = c
            } else {
                ranges.append(start...end)
                start = c
                end = c
            }
        }
        ranges.append(start...end)
        return ranges.map { r in
            let lo = max(0, r.lowerBound - context)
            let hi = min(script.count - 1, r.upperBound + context)
            let lines = Array(script[lo...hi])
            let oldCount = lines.filter { $0.kind != .added }.count
            let newCount = lines.filter { $0.kind != .removed }.count
            // The numbers of the first line on each side, else of the line before the range.
            let oldBefore = script[..<lo].last { $0.oldNumber != nil }?.oldNumber ?? 0
            let newBefore = script[..<lo].last { $0.newNumber != nil }?.newNumber ?? 0
            let oldFirst = lines.first { $0.oldNumber != nil }?.oldNumber
            let newFirst = lines.first { $0.newNumber != nil }?.newNumber
            return DiffHunk(oldStart: oldCount == 0 ? oldBefore : (oldFirst ?? oldBefore + 1), oldCount: oldCount,
                            newStart: newCount == 0 ? newBefore : (newFirst ?? newBefore + 1), newCount: newCount,
                            lines: lines)
        }
    }
}
