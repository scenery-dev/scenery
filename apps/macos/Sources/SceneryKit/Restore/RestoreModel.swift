import Foundation

/// What `scenery local restore` did, in the app's terms.
public struct RestoreReportModel: Equatable {
    /// One per restored item: the id and the runner's `~`-masked message.
    public let lines: [ItemNotice]
    /// `~`-masked folders where Scenery's copy was put because the original place holds something else.
    public let setAside: [String]
    public let failures: [ItemNotice]
    public let nothingToRestore: Bool

    public init(lines: [ItemNotice], setAside: [String], failures: [ItemNotice], nothingToRestore: Bool) {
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
                lines.append(ItemNotice(id: item.id, text: item.message))
            case .failed:
                failures.append(ItemNotice(id: item.id, text: item.message))
            case .unknown:
                failures.append(ItemNotice(id: item.id, text: Copy.text(.noticeUnknownOutcome)))
            default:
                break
            }
        }
        if r.exitCode != 0 && failures.isEmpty {
            failures.append(ItemNotice(id: "", text: Copy.text(.restoreExit1)))
        }
        return RestoreReportModel(
            lines: lines, setAside: r.report.setAside ?? [], failures: failures,
            nothingToRestore: r.report.presence == .none && r.report.results.isEmpty && failures.isEmpty)
    }

    /// Whether the runner refused: a full runner manages this Mac.
    public static func isRefused(_ r: LocalCommandResult) -> Bool {
        r.report.presence == .fullRunner || r.exitCode == 2
            || r.report.results.contains { $0.result == .refused }
    }

    /// A `~`-masked path as a file URL under the user's home folder.
    public static func expand(_ path: String, home: URL) -> URL {
        if path == "~" { return home }
        if path.hasPrefix("~/") { return home.appendingPathComponent(String(path.dropFirst(2))) }
        return URL(fileURLWithPath: path)
    }
}
