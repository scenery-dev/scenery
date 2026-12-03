import Foundation

/// What `scenery local restore` did, in the app's terms.
public struct RestoreReportModel: Equatable {
    /// One per restored item: the id and the runner's `~`-masked message.
    public let lines: [ItemNotice]
    /// `~`-masked folders where Scenery's copy was put because the original place holds something else.
    public let setAside: [String]
    public let failures: [ItemNotice]
    public let nothingToRestore: Bool
    public let dataKept: DataKept

    public init(lines: [ItemNotice], setAside: [String], failures: [ItemNotice], nothingToRestore: Bool,
                dataKept: DataKept = .absent) {
        self.dataKept = dataKept
        self.lines = lines
        self.setAside = setAside
        self.failures = failures
        self.nothingToRestore = nothingToRestore
    }
}

public enum RestoreReportBuilder {
    public static func make(_ r: LocalCommandResult) -> RestoreReportModel {
        var lines: [ItemNotice] = []
        var failures: [ItemNotice] = []
        for item in r.report.results {
            switch item.result {
            case .restored:
                lines.append(ItemNotice(id: general(item.id), text: item.message))
            case .failed:
                failures.append(ItemNotice(id: general(item.id), text: item.message))
            case .unknown:
                failures.append(ItemNotice(id: general(item.id), text: Copy.text(.noticeUnknownOutcome)))
            default:
                break
            }
        }
        if r.exitCode != 0 && failures.isEmpty {
            failures.append(ItemNotice(id: "", text: Copy.text(.restoreExit1)))
        }
        return RestoreReportModel(
            lines: lines, setAside: r.report.setAside ?? [], failures: failures,
            nothingToRestore: lines.isEmpty && failures.isEmpty && r.report.presence != .fullRunner,
            dataKept: r.report.dataKept)
    }

    /// An aggregate id (`*`, `skill:*`) is a general message, not an item heading.
    private static func general(_ id: String) -> String {
        id == "*" || id.hasSuffix(":*") ? "" : id
    }

    /// The sentence under the title, for a restore that put something back.
    public static func body(_ m: RestoreReportModel) -> String {
        if !m.failures.isEmpty { return Copy.text(.restoreBodyFailed) }
        switch m.dataKept {
        case .absent: return Copy.text(.restoreBodyDone)
        case .removed: return Copy.text(.restoreBodyDoneRemoved)
        case .kept(let path): return Copy.format(.restoreBodyDoneKept, path)
        }
    }

    /// Whether the runner refused: a full runner manages this Mac.
    public static func isRefused(_ r: LocalCommandResult) -> Bool {
        r.report.presence == .fullRunner || r.exitCode == 2
            || r.report.results.contains { $0.result == .refused }
    }

    public enum RevealTarget: Equatable {
        /// Show this item.
        case url(URL)
        /// The item is gone: show this existing folder inside home instead.
        case nearestParent(URL)
        /// Nothing left to show in home: say so in text.
        case missing
        /// Not a path under home: never open it.
        case none
    }

    /// Where "Show in Finder" may go. Only `~/...` paths that stay inside `home`.
    public static func revealTarget(_ path: String, home: URL, fileExists: (String) -> Bool = {
        FileManager.default.fileExists(atPath: $0)
    }) -> RevealTarget {
        guard path.hasPrefix("~/") else { return .none }
        let homeURL = home.standardizedFileURL
        let url = homeURL.appendingPathComponent(String(path.dropFirst(2))).standardizedFileURL
        let prefix = homeURL.path.hasSuffix("/") ? homeURL.path : homeURL.path + "/"
        guard url.path.hasPrefix(prefix), url.path != homeURL.path else { return .none }
        if fileExists(url.path) { return .url(url) }
        var parent = url.deletingLastPathComponent()
        while parent.path.hasPrefix(prefix), parent.path != homeURL.path {
            if fileExists(parent.path) { return .nearestParent(parent) }
            parent = parent.deletingLastPathComponent()
        }
        return .missing
    }
}
