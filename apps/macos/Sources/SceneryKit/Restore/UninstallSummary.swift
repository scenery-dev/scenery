import Foundation

/// `scenery uninstall --yes` in plain words. The runner prints text only (no `--json`), so this reads the few
/// lines it needs and says nothing about the ones it does not find; the raw text stays behind "Show details".
public struct UninstallSummary: Equatable {
    public let succeeded: Bool
    public let title: String
    /// What happened, one sentence each.
    public let lines: [String]
    /// What needs the user's eye: items that failed, warnings.
    public let problems: [String]
    /// Folders where Scenery's copy was kept because the original path holds something else.
    public let setAside: [String]
    /// The runner's written report, when it named one.
    public let reportPath: String?

    public static func make(_ outcome: UninstallOutcome) -> UninstallSummary {
        let rows = outcome.text.components(separatedBy: .newlines)
        let ok = outcome.exitCode == 0
        var lines: [String] = []
        var problems: [String] = []
        var setAside: [String] = []
        var kept: [String] = []
        var restored = 0
        var report: String?

        for row in rows {
            let t = row.trimmingCharacters(in: .whitespaces)
            if let m = match(#"^restored\s+\S"#, t), !m.isEmpty { restored += 1 }
            else if let m = match(#"^FAILED\s+(\S+)\s*(.*)$"#, t) {
                let name = ActionSummarizer.displayName(m[1])
                problems.append(m[2].isEmpty ? Copy.format(.uninstallItemFailed, name)
                                             : Copy.format(.uninstallItemFailedWhy, name, m[2]))
            } else if let m = match(#"^Kept Scenery's copy at (.+?) \(the original path"#, t) { setAside.append(m[1]) }
            else if let m = match(#"^Kept both versions of (.+?): original at (.+?), your edited copy at (.+)$"#, t) {
                kept.append(Copy.format(.uninstallKeptBoth, m[1], m[2], m[3]))
            } else if let m = match(#"^Kept YOUR current version of (.+?) at (.+?) \(original copy: (.+)\)$"#, t) {
                kept.append(Copy.format(.uninstallKeptYours, m[1], m[2], m[3]))
            } else if let m = match(#"^Restore backups kept .*?: (.+)$"#, t) {
                kept.append(Copy.format(.uninstallBackupsKept, m[1]))
            } else if let m = match(#"(\d+) warning\(s\)"#, t), let n = Int(m[1]), n > 0 {
                problems.append(n == 1 ? Copy.text(.uninstallWarningOne) : Copy.format(.uninstallWarnings, n))
            } else if let m = match(#"^Restore report: (.+)$"#, t) { report = m[1] }
        }

        if restored > 0 {
            lines.append(restored == 1 ? Copy.text(.uninstallRestoredOne) : Copy.format(.uninstallRestored, restored))
        }
        if ok {
            if let n = firstInt(#"stripped from (\d+) AI client"#, outcome.text), n > 0 {
                lines.append(n == 1 ? Copy.text(.uninstallClientsOne) : Copy.format(.uninstallClients, n))
            }
            if outcome.text.contains("background service") { lines.append(Copy.text(.uninstallServiceRemoved)) }
            if let n = firstInt(#"(\d+) of your own tool\(s\) will be kept"#, outcome.text), n > 0 {
                lines.append(n == 1 ? Copy.text(.uninstallOwnKeptOne) : Copy.format(.uninstallOwnKept, n))
            }
        }
        lines += kept
        if ok { lines.append(Copy.text(.uninstallRestartApps)) }
        return UninstallSummary(succeeded: ok,
                                title: Copy.text(ok ? .uninstallTitleDone : .restoreTitleFailed),
                                lines: ok ? lines : [Copy.text(.uninstallNotFinished)] + lines,
                                problems: problems, setAside: setAside, reportPath: report)
    }

    /// The whole match and its groups, or nil.
    private static func match(_ pattern: String, _ text: String) -> [String]? {
        guard let re = try? NSRegularExpression(pattern: pattern),
              let m = re.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) else { return nil }
        return (0..<m.numberOfRanges).map { i in
            Range(m.range(at: i), in: text).map { String(text[$0]) } ?? ""
        }
    }

    private static func firstInt(_ pattern: String, _ text: String) -> Int? {
        match(pattern, text).flatMap { $0.count > 1 ? Int($0[1]) : nil }
    }
}
