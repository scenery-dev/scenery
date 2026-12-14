import Foundation

/// What the choose-a-copy sheets show under the list of copies: the first copy against each other copy, file by
/// file, with the line diff of a file one tap away. The two sides are named by their client ("Claude Code",
/// "Shared"), never "here" and "other". Lines marked + are in the first copy, lines marked - in the other.
public struct CopyDiffPresentation: Equatable {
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

    /// "Lines marked + are only in A. Lines marked - are only in B."
    public func legend(for other: Other) -> String {
        Copy.format(.copyDiffLegend, hereLabel, other.label)
    }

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
                ? Copy.text(.compareTruncatedNote) : nil)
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
