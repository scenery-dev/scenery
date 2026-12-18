import Foundation

/// The pages that show notices above a table. Each shows only the notices that can belong to it.
public enum NoticePage: Equatable, Sendable {
    /// All tools and the kind lists (also their empty state).
    case toolList
    case actionNeeded
    case archive
    /// A repository's catalog.
    case catalog
}

/// The notice of the "system" slot: what is wrong with the window or the connection. Listed in priority order,
/// highest first.
public enum SystemNotice: Int, CaseIterable, Equatable, Sendable {
    /// A runner error (with Retry).
    case error
    /// The sign-in the runner cannot read or reach (Teams).
    case signIn
    /// The runner is older, not signed in or not running (Teams).
    case runner
    /// What the last Sync now did when it did not work (Teams).
    case sync
    /// The launch notice.
    case launch
}

/// The notices of the "action result" slot: what the user just did, or a note about the page.
public enum ActionResult: Int, CaseIterable, Equatable, Hashable, Sendable {
    /// The summary of the last action, with the failure message (one block).
    case actionSummary
    /// What "Use this copy instead" did.
    case useCopy
    /// What a clean Remove did.
    case removed
    /// What Add back did.
    case addedBack
    /// The runner could not read the state of the tools.
    case syncUnavailable
    /// The report of the setup run.
    case adoptionReport
    /// A line the page itself carries (the Archive's portal line, the catalog's "truncated" line).
    case pageNote

    /// The notices each page can show.
    static func shown(on page: NoticePage) -> Set<ActionResult> {
        switch page {
        case .toolList: return [.actionSummary, .useCopy, .removed, .syncUnavailable, .adoptionReport]
        case .actionNeeded: return [.actionSummary, .useCopy, .removed]
        case .archive: return [.actionSummary, .addedBack, .pageNote]
        case .catalog: return [.actionSummary, .pageNote]
        }
    }
}

/// Everything that could show above a table now. `results` holds, for each result notice that is showing, when it
/// appeared (a growing number: bigger is newer); a notice that is not showing is absent.
public struct NoticeFacts: Equatable, Sendable {
    public var system: Set<SystemNotice>
    public var results: [ActionResult: Int]

    public init(system: Set<SystemNotice> = [], results: [ActionResult: Int] = [:]) {
        self.system = system
        self.results = results
    }
}

/// What shows above a table: at most one block per slot, so at most two blocks.
public struct NoticeSlots: Equatable, Sendable {
    public let system: SystemNotice?
    public let action: ActionResult?

    /// How many blocks show (never more than two).
    public var count: Int { (system == nil ? 0 : 1) + (action == nil ? 0 : 1) }
}

/// Chooses the notices above a table. The busy line is not a notice and is not handled here. A notice that loses
/// its slot is not lost: it is still in the facts, and shows once the one ahead of it clears.
public enum NoticePresenter {
    /// System: the highest priority one showing (error, sign-in, runner, sync, launch). Action result: the newest
    /// one showing among those the page can show; a page note (no time of its own) only when nothing else is.
    public static func slots(page: NoticePage, facts: NoticeFacts) -> NoticeSlots {
        let system = SystemNotice.allCases.first(where: facts.system.contains)
        let allowed = ActionResult.shown(on: page)
        let action = facts.results
            .filter { allowed.contains($0.key) }
            .max { a, b in
                // A page note always loses; otherwise the older one loses, and a tie goes to the earlier case.
                if (a.key == .pageNote) != (b.key == .pageNote) { return a.key == .pageNote }
                return a.value == b.value ? a.key.rawValue > b.key.rawValue : a.value < b.value
            }?.key
        return NoticeSlots(system: system, action: action)
    }
}
