import Foundation

public struct ConflictGroup: Equatable, Identifiable {
    /// The sorted candidates joined by "|".
    public let id: String
    public let candidates: [String]

    public init(candidates: [String]) {
        let sorted = candidates.sorted()
        self.candidates = sorted
        self.id = sorted.joined(separator: "|")
    }

    /// A "keep this one" choice needs at least two copies to choose between.
    public var isChoosable: Bool { candidates.count >= 2 }

    /// How the choose sheet names one copy: its client, and for the copy Scenery manages, that it is the one in
    /// use now (the other candidates are copies Scenery has not taken over).
    public static func copyTitle(_ item: InventoryItem) -> String {
        let client = ResultsSections.clientTitle(item.client)
        return item.state == .managed ? Copy.format(.conflictInUse, client) : client
    }
}

public struct ItemNotice: Equatable {
    public let id: String
    public let text: String

    public init(id: String, text: String) {
        self.id = id
        self.text = text
    }
}

/// What one `scenery local` command did, in the app's terms.
public struct ActionSummary: Equatable {
    public let succeeded: [String]
    public let conflicts: [ConflictGroup]
    public let changed: [String]
    public let fullRunnerRefused: Bool
    public let notices: [ItemNotice]
    public let failures: [ItemNotice]

    public init(succeeded: [String], conflicts: [ConflictGroup], changed: [String], fullRunnerRefused: Bool,
                notices: [ItemNotice], failures: [ItemNotice]) {
        self.succeeded = succeeded
        self.conflicts = conflicts
        self.changed = changed
        self.fullRunnerRefused = fullRunnerRefused
        self.notices = notices
        self.failures = failures
    }

    public var isEmpty: Bool {
        succeeded.isEmpty && conflicts.isEmpty && changed.isEmpty && !fullRunnerRefused
            && notices.isEmpty && failures.isEmpty
    }
}

public enum ActionSummarizer {
    /// `teamsMode`: a refused Turn on or off then shows the runner's own words; elsewhere the "managed through
    /// sync" line stays.
    public static func summarize(_ r: LocalCommandResult, teamsMode: Bool = false) -> ActionSummary {
        var succeeded: [String] = []
        var groups: [ConflictGroup] = []
        var changed: [String] = []
        var refused = false
        var notices: [ItemNotice] = []
        var failures: [ItemNotice] = []
        var sawConflict = false

        for item in r.report.results {
            switch item.result {
            case .managed, .disabled, .enabled, .removed, .off, .on, .restored, .kept, .setAside, .used, .replaced:
                succeeded.append(item.id)
                // A whole plugin's Turn on or off that says more than a confirmation (a part left out, files kept
                // after finishing an earlier command) is shown in the runner's own words.
                if item.id.hasPrefix("plugin:shared:"), RunnerMessage.saysMore(item.message) {
                    notices.append(ItemNotice(id: item.id, text: item.message))
                }
            case .conflict:
                sawConflict = true
                // Only copies that differ can be chosen between. Any other
                // conflict (something else is in the way, the managed copy
                // differs) has nothing to keep, so it is shown as the runner
                // worded it and never as a sheet.
                let group = ConflictGroup(candidates: item.candidates)
                if group.isChoosable {
                    if !groups.contains(group) { groups.append(group) }
                } else {
                    notices.append(ItemNotice(id: item.id, text: item.message))
                }
            case .changed:
                changed.append(item.id)
            case .nameTaken:
                // Nothing was changed; the runner says what holds the name.
                sawConflict = true
                notices.append(ItemNotice(id: item.id, text: item.message))
            case .refused:
                // Only a full runner means "managed through sync"; an
                // item-level refusal (e.g. already managed) keeps its message.
                if r.report.presence == .fullRunner && !(teamsMode && Self.saysWhy(r.report.command, item.message)) {
                    refused = true
                } else {
                    notices.append(ItemNotice(id: item.id, text: item.message))
                }
            case .protected:
                notices.append(ItemNotice(id: item.id, text: Copy.text(.noticeProtected)))
            case .paidOnly:
                notices.append(ItemNotice(id: item.id, text: Copy.text(.noticePaidOnly)))
            case .unsupported:
                notices.append(ItemNotice(id: item.id, text: Copy.text(.noticeUnsupported)))
            case .notFound:
                // For turn off, turn on and remove the runner says why (e.g. Scenery
                // did not turn this off), so its message is the honest one.
                let own = ["disable", "enable", "remove"].contains(r.report.command) && !item.message.isEmpty
                notices.append(ItemNotice(id: item.id, text: own ? item.message : Copy.text(.noticeNotFound)))
            case .failed:
                failures.append(ItemNotice(id: item.id, text: item.message))
            case .unknown:
                failures.append(ItemNotice(id: item.id, text: Copy.text(.noticeUnknownOutcome)))
            }
        }

        if r.exitCode == 1 && failures.isEmpty {
            failures.append(ItemNotice(id: "", text: Copy.text(.noticeExit1)))
        }
        if r.exitCode == 3 && changed.isEmpty && groups.isEmpty && !sawConflict {
            // Exit 3 means "rescan": treat every item as changed. With no
            // results at all, one empty id still triggers the notice.
            let ids = r.report.results.map(\.id)
            changed = ids.isEmpty ? [""] : ids
        }
        return ActionSummary(
            succeeded: succeeded, conflicts: groups, changed: changed, fullRunnerRefused: refused,
            notices: notices, failures: failures)
    }

    /// Turn on, Turn off and choosing a copy say why they were refused (for example IT removed the skill): shown as the runner worded it.
    private static func saysWhy(_ command: String, _ message: String) -> Bool {
        ["enable", "disable", "sync_choose"].contains(command) && !message.isEmpty
    }

    /// The summary without the conflicts a choose sheet asks about; nil when nothing else is left to say.
    public static func withoutChoosableConflicts(_ s: ActionSummary) -> ActionSummary? {
        let rest = ActionSummary(
            succeeded: s.succeeded, conflicts: s.conflicts.filter { !$0.isChoosable }, changed: s.changed,
            fullRunnerRefused: s.fullRunnerRefused, notices: s.notices, failures: s.failures)
        return rest.isEmpty ? nil : rest
    }

    /// `group` was just resolved and the runner still reports it: say so as a
    /// notice instead of asking again.
    public static func settingAside(_ group: ConflictGroup, in s: ActionSummary) -> ActionSummary {
        let name = displayName(group.candidates.first ?? "")
        return ActionSummary(
            succeeded: s.succeeded, conflicts: s.conflicts.filter { $0 != group }, changed: s.changed,
            fullRunnerRefused: s.fullRunnerRefused,
            notices: s.notices + [ItemNotice(id: group.candidates.first ?? "", text: Copy.format(.noticeConflictAgain, name))],
            failures: s.failures)
    }

    /// The item's name from its id (`kind:client:name`).
    /// A whole market plugin (`plugin:shared:<name>@scn-<owner>-<repo>`) reads as its name; the copy
    /// restore kept (`market:plugin-copy:<name>`) is a folder, not a tool, and reads as its name too.
    public static func displayName(_ id: String) -> String {
        let parts = id.split(separator: ":", maxSplits: 2, omittingEmptySubsequences: false)
        guard parts.count == 3 else { return id }
        let name = String(parts[2])
        if parts[0] == "plugin", parts[1] == "shared", let at = name.range(of: "@scn-") {
            return String(name[..<at.lowerBound])
        }
        return name
    }

    /// The summary as lines of plain text for the notice at the top of the results.
    public static func lines(_ s: ActionSummary) -> [String] {
        var out: [String] = []
        if !s.succeeded.isEmpty {
            out.append(s.succeeded.count == 1
                ? Copy.text(.summaryDoneOne) : Copy.format(.summaryDoneMany, s.succeeded.count))
        }
        for g in s.conflicts {
            out.append(Copy.format(.summaryConflict, displayName(g.candidates.first ?? "")))
        }
        if !s.changed.isEmpty { out.append(Copy.text(.noticeChanged)) }
        if s.fullRunnerRefused { out.append(Copy.text(.noticeFullRunner)) }
        for n in s.notices { out.append(line(n)) }
        for f in s.failures { out.append(line(f)) }
        return out
    }

    private static func line(_ n: ItemNotice) -> String {
        n.id.isEmpty ? n.text : "\(displayName(n.id)): \(n.text)"
    }
}
