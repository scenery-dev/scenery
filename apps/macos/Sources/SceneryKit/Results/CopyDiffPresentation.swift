import Foundation

/// What the choose-a-copy sheets show under the list of copies: the first copy against each other copy, file by
/// file, and any two of the copies side by side (`pair`), each column one copy.
public struct CopyDiffPresentation: Equatable {
    /// Which column of a pair a file is missing from.
    public enum Column: Equatable { case left, right }

    public struct FileRow: Equatable, Identifiable {
        public let path: String
        /// "Changed" or "Only in <client>".
        public let statusText: String
        /// An SF Symbol for the status (never the only signal: the words are beside it).
        public let symbol: String
        public let content: ComparePresentation.Content
        public var id: String { path }
    }

    public struct Other: Equatable, Identifiable {
        public let id: String
        /// The client's name.
        public let label: String
        /// `~`-masked.
        public let path: String
        /// Files that differ, in the runner's order.
        public let files: [FileRow]
        /// How many files are the same (left out of the list).
        public let unchangedCount: Int
    }

    /// The first copy: the one the runner compared the others with.
    public let hereLabel: String
    public let herePath: String
    public let others: [Other]
    /// Said once under the list when the runner left some text out.
    public let truncatedNote: String?
    let report: SyncCompareReport

    /// Nil unless the runner compared the copies and has something to compare with. `label` names a copy by id
    /// (its client); an id it does not know keeps the id.
    public static func make(_ r: SyncCompareReport, label: (String) -> String?) -> CopyDiffPresentation? {
        guard r.result == .compared, let here = r.here, !r.against.isEmpty else { return nil }
        let hereLabel = label(here.id) ?? here.id
        let others = r.against.map { c -> Other in
            let otherLabel = label(c.id) ?? c.id
            let rows = c.files.compactMap { row($0, hereLabel: hereLabel, otherLabel: otherLabel) }
            return Other(id: c.id, label: otherLabel, path: c.path, files: rows,
                         unchangedCount: c.files.filter { $0.status == .same }.count)
        }
        return CopyDiffPresentation(
            hereLabel: hereLabel, herePath: here.path, others: others,
            truncatedNote: r.truncated || r.against.contains { $0.files.contains(where: \.truncated) }
                ? Copy.text(.compareTruncatedNote) : nil,
            report: r)
    }

    private static func row(_ f: SyncCompareReport.File, hereLabel: String, otherLabel: String) -> FileRow? {
        let text: String, symbol: String
        switch f.status {
        case .same: return nil
        case .changed, .unknown: text = Copy.text(.compareChanged); symbol = "plusminus.circle"
        case .onlyHere: text = Copy.format(.copyDiffOnlyIn, hereLabel); symbol = "plus.circle"
        case .onlyOther: text = Copy.format(.copyDiffOnlyIn, otherLabel); symbol = "minus.circle"
        }
        return FileRow(path: f.path, statusText: text, symbol: symbol, content: ComparePresentation.content(f))
    }
}

/// The diff inside a choose-a-copy sheet while it loads, once it has loaded, or when it could not be shown (the
/// sheet works without it; Keep never waits for it).
public enum CopyDiffState: Equatable {
    case loading
    case ready(CopyDiffPresentation)
    case unavailable
}


/// Two copies side by side: every file that differs, with its rows aligned for two columns.
public struct CopyPair: Equatable {
    public enum Body: Equatable {
        /// Aligned rows: the left copy's lines on the left, the right copy's on the right.
        case split([SplitRow])
        /// One plain sentence across both columns (not text, a secret-named file, a link, too large...). Its sizes
        /// name the left copy first.
        case message(ComparePresentation.Content)
    }

    public struct File: Equatable, Identifiable {
        public let path: String
        /// "Changed" or "Only in <copy name>".
        public let statusText: String
        public let symbol: String
        /// The column that does not have this file, if only one copy does.
        public let missing: CopyDiffPresentation.Column?
        public let body: Body
        public var id: String { path }

        /// Lines that differ in a split body: a removed or an added line each count once.
        public var changedLineCount: Int {
            guard case .split(let rows) = body else { return 0 }
            return rows.filter { $0.left?.kind == .removed || $0.right?.kind == .added }.count
        }
    }

    public let files: [File]
    public let unchangedCount: Int
    public let truncatedNote: String?
}

extension CopyDiffPresentation {
    /// The ids of every copy the report knows: the compared one first, then the others in the runner's order.
    public var copyIDs: [String] { [report.here?.id].compactMap { $0 } + report.against.map(\.id) }

    /// The copy `left` against the copy `right`, named `leftName` and `rightName`. The left copy's text is always on
    /// the left and the right copy's on the right, whichever of them the runner compared with the other. Nil when
    /// the report does not know one of the ids.
    public func pair(left: String, leftName: String, right: String, rightName: String) -> CopyPair? {
        guard let here = report.here, left != right, copyIDs.contains(left), copyIDs.contains(right) else { return nil }
        func counterpart(_ id: String) -> SyncCompareReport.Counterpart? { report.against.first { $0.id == id } }
        // The runner compared `here` with each other copy; two other copies are compared from their own text.
        let runnerSide: SyncCompareReport.Counterpart? =
            left == here.id ? counterpart(right) : (right == here.id ? counterpart(left) : nil)
        let sources = [left, right].compactMap(counterpart)

        func side(_ id: String, _ path: String) -> SyncCompareReport.Side? {
            if id == here.id { return report.against.lazy.compactMap { $0.files.first { $0.path == path }?.here }.first }
            return counterpart(id)?.files.first { $0.path == path }?.other
        }
        var paths: [String] = []
        for c in (runnerSide.map { [$0] } ?? []) + sources + report.against {
            for f in c.files where !paths.contains(f.path) { paths.append(f.path) }
        }

        var files: [CopyPair.File] = []
        var unchanged = 0
        var truncated = report.truncated
        for path in paths {
            let l = side(left, path), r = side(right, path)
            let raw = sources.compactMap { $0.files.first { $0.path == path } }
            let status: SyncCompareReport.Status
            if let runnerSide, let f = runnerSide.files.first(where: { $0.path == path }) {
                // here = left means the runner's here/other already read left/right.
                let flip = right == here.id
                switch f.status {
                case .same: status = .same
                case .changed, .unknown: status = .changed
                case .onlyHere: status = flip ? .onlyOther : .onlyHere
                case .onlyOther: status = flip ? .onlyHere : .onlyOther
                }
            } else if l == nil && r == nil {
                continue
            } else if l == nil {
                status = .onlyOther
            } else if r == nil {
                status = .onlyHere
            } else {
                status = Self.same(l!, r!) ? .same : .changed
            }
            if status == .same { unchanged += 1; continue }
            if raw.contains(where: \.truncated) { truncated = true }
            let file = SyncCompareReport.File(
                path: path, status: status, binaryOrLarge: raw.contains { $0.binaryOrLarge },
                truncated: raw.contains { $0.truncated }, here: l, other: r, withheld: raw.compactMap(\.withheld).first)
            let text: String, symbol: String, missing: CopyDiffPresentation.Column?
            switch status {
            case .onlyHere: text = Copy.format(.copyDiffOnlyIn, leftName); symbol = "minus.circle"; missing = .right
            case .onlyOther: text = Copy.format(.copyDiffOnlyIn, rightName); symbol = "plus.circle"; missing = .left
            default: text = Copy.text(.compareChanged); symbol = "plusminus.circle"; missing = nil
            }
            let body: CopyPair.Body
            switch ComparePresentation.content(file) {
            // The content diff reads other -> here; the left copy is `here` there, so flip it to read left -> right.
            case .diff(let hunks): body = .split(SplitDiff.rows(from: hunks.map { $0.flipped() }))
            case let other: body = .message(other)
            }
            files.append(CopyPair.File(path: path, statusText: text, symbol: symbol, missing: missing, body: body))
        }
        return CopyPair(files: files, unchangedCount: unchanged,
                        truncatedNote: truncated ? Copy.text(.compareTruncatedNote) : nil)
    }

    private static func same(_ a: SyncCompareReport.Side, _ b: SyncCompareReport.Side) -> Bool {
        guard a.kind == b.kind else { return false }
        switch a.kind {
        case .symlink: return a.target == b.target
        case .dir: return true
        default:
            guard a.exec == b.exec else { return false }
            if let x = a.sha256, let y = b.sha256 { return x == y }
            if let x = a.text, let y = b.text { return x == y }
            return false
        }
    }
}
