import Foundation

/// What the Compare sheet shows: a held copy of a skill ("this copy") against the published copy, or against the
/// other held copies of a plain pair. "Removed" lines are in the other copy and not in this one; "added" lines are
/// in this copy.
public struct ComparePresentation: Equatable {
    public enum FileStatus: Equatable { case changed, onlyHere, onlyOther }

    /// What the right-hand side shows for one file.
    public enum Content: Equatable {
        case diff([DiffHunk])
        /// Not text (binary, or over the runner's size cap): the two sizes, "" for a side that does not have it.
        case notText(here: String, other: String)
        /// Its name suggests it holds a secret, so the runner did not send its text: the two sizes only.
        case withheld(here: String, other: String)
        /// Links are listed with their targets, never followed; "" for a side that has no link there.
        case link(here: String, other: String)
        /// An empty folder on one side.
        case folder
        /// The text is the same; only the permission to run it differs.
        case execOnly
        /// The runner left the text out (the report was over its cap).
        case truncated
        /// More lines than the diff takes (`LineDiff.lineCap`).
        case tooLarge
    }

    public struct FileRow: Equatable, Identifiable {
        public let path: String
        public let status: FileStatus
        public let statusText: String
        /// An SF Symbol for the status (never the only signal: the word is beside it).
        public let symbol: String
        public let content: Content
        public var id: String { path }
    }

    public struct Other: Equatable, Identifiable {
        public let id: String
        /// "Published copy" or "Other copy".
        public let label: String
        public let path: String
        public let published: Bool
        public let own: Bool?
        /// Files that differ, in the runner's order.
        public let files: [FileRow]
        /// Unchanged files, collapsed behind `unchangedText`.
        public let unchanged: [String]
        public var unchangedText: String {
            unchanged.count == 1 ? Copy.text(.compareUnchangedOne) : Copy.format(.compareUnchangedMany, unchanged.count)
        }
    }

    public let name: String
    public let hereID: String
    public let herePath: String
    public let others: [Other]
    /// Said once under the file list when the runner left some text out.
    public let truncatedNote: String?
    let report: SyncCompareReport
    /// The bottom bar offers "Remove duplicate" (the published copy is the user's own) and "Use this copy
    /// instead" (there is a published copy): set by the model from the row's actions.
    public var canRemoveDuplicate = false
    public var canUse = false
    /// Every copy of the skill (the row's ids), for the bottom bar's actions.
    public var rowIDs: [String] = []

    /// Nil unless the runner compared the copies.
    public static func make(_ r: SyncCompareReport) -> ComparePresentation? {
        guard r.result == .compared, let here = r.here, let name = r.name, !r.against.isEmpty else { return nil }
        return ComparePresentation(
            name: name, hereID: here.id, herePath: here.path,
            others: r.against.map { other(of: $0) },
            truncatedNote: r.truncated || r.against.contains { $0.files.contains(where: \.truncated) }
                ? Copy.text(.compareTruncatedNote) : nil,
            report: r)
    }

    /// The same comparison for the one copy sheet: this copy first, then the others, each named by `label`.
    public func copyDiff(label: (String) -> String?) -> CopyDiffPresentation? {
        CopyDiffPresentation.make(report, label: label)
    }

    private static func other(of c: SyncCompareReport.Counterpart) -> Other {
        let rows = c.files.compactMap { row($0, published: c.published) }
        return Other(id: c.id, label: Copy.text(c.published ? .comparePublishedCopy : .compareOtherCopy),
                     path: c.path, published: c.published, own: c.own, files: rows,
                     unchanged: c.files.filter { $0.status == .same }.map(\.path))
    }

    private static func row(_ f: SyncCompareReport.File, published: Bool) -> FileRow? {
        let status: FileStatus
        switch f.status {
        case .same: return nil
        case .changed, .unknown: status = .changed
        case .onlyHere: status = .onlyHere
        case .onlyOther: status = .onlyOther
        }
        let text: String, symbol: String
        switch status {
        case .changed: text = Copy.text(.compareChanged); symbol = "plusminus.circle"
        case .onlyHere: text = Copy.text(.compareOnlyHere); symbol = "plus.circle"
        case .onlyOther:
            text = Copy.text(published ? .compareOnlyPublished : .compareOnlyOther); symbol = "minus.circle"
        }
        return FileRow(path: f.path, status: status, statusText: text, symbol: symbol, content: content(f))
    }

    static func content(_ f: SyncCompareReport.File) -> Content {
        let sides = [f.here, f.other].compactMap { $0 }
        if sides.contains(where: { $0.kind == .symlink }) {
            func target(_ s: SyncCompareReport.Side?) -> String { s?.kind == .symlink ? (s?.target ?? "") : "" }
            return .link(here: target(f.here), other: target(f.other))
        }
        if sides.contains(where: { $0.kind == .dir }) { return .folder }
        if f.truncated { return .truncated }
        if f.withheld != nil {
            return .withheld(here: f.here.map(size) ?? "", other: f.other.map(size) ?? "")
        }
        if f.binaryOrLarge {
            return .notText(here: f.here.map(size) ?? "", other: f.other.map(size) ?? "")
        }
        let old = f.other?.text, new = f.here?.text
        if (f.other != nil && old == nil) || (f.here != nil && new == nil) {
            return .notText(here: f.here.map(size) ?? "", other: f.other.map(size) ?? "")
        }
        switch LineDiff.diff(old: old ?? "", new: new ?? "") {
        case .tooLarge: return .tooLarge
        case .identical: return .execOnly
        case .hunks(let hunks): return .diff(hunks)
        }
    }

    private static func size(_ s: SyncCompareReport.Side) -> String {
        ByteCountFormatter.string(fromByteCount: s.size ?? 0, countStyle: .file)
    }
}

/// What "Use this copy instead" is about to do, for its confirmation.
public struct UseCopyRequest: Equatable {
    /// The held copy whose content becomes the skill's.
    public let heldID: String
    public let name: String
    /// `~`-masked.
    public let path: String
    /// The published copy is the user's own skill (a new private version) or a catalog skill (a private branch).
    public let own: Bool
    public let publishedID: String

    public init(heldID: String, name: String, path: String, own: Bool, publishedID: String) {
        self.heldID = heldID
        self.name = name
        self.path = path
        self.own = own
        self.publishedID = publishedID
    }
}

/// After "Use this copy instead": the runner's own words, the backups it took, and for a catalog skill the
/// portal page where the branch is submitted for review.
/// What a clean Remove did, under the title of the list, and the one button that leads back to it.
public struct RemoveNotice: Equatable {
    public enum Link: Equatable {
        /// Teams mode: the tool can be added again from the portal (the user's skills there).
        case portal
        /// Free mode: the tool is in the Archive, where it can be added back.
        case archive
    }

    public let text: String
    /// Nil: no button (a Marketplace tool is installed again from the Marketplace).
    public let link: Link?
    /// The portal page the `.portal` button opens.
    public let page: PortalPage

    public init(text: String, link: Link?, page: PortalPage = .mySkills) {
        self.text = text
        self.link = link
        self.page = page
    }

    /// Where a tool removed from this Mac can be added again: the user's own skills page when everything removed
    /// was their own skill, else the catalog; the portal home when nothing is known.
    public static func portalPage(for items: [InventoryItem]) -> PortalPage {
        guard !items.isEmpty else { return .home }
        return items.allSatisfy { $0.kind == .skill && $0.sync?.own == true } ? .mySkills : .catalog
    }
}

public struct UseCopyNotice: Equatable {
    public let lines: [String]
    /// `~`-masked.
    public let backups: [String]
    public let portalItemID: String?
}
