import Foundation

/// The one small mark at the start of a list row. Each has its own shape (colour is never the only signal),
/// a tooltip and a VoiceOver label in words.
///
/// Teams mode reads it from the sync state; free mode shows no online, local or syncing mark (nothing there is
/// remotely managed), only alerts and the Teams lock. An alert mark replaces any other mark on that row.
public enum RowMark: Equatable, CaseIterable {
    /// Filled circle: managed through the portal (Teams).
    case online
    /// Hollow circle: on this Mac, not in the portal (Teams); in free mode's Action needed, found and not added yet.
    case local
    /// Half-filled circle: uploading or waiting on the portal (Teams).
    case syncing
    /// Triangle: works, needs a look.
    case warning
    /// Cross in a circle: a serious finding, or blocked.
    case critical
    /// Lock: not managed in free mode (MCP servers).
    case teamsFeature
    /// No mark (free mode, nothing to say).
    case none

    /// The words VoiceOver reads for the mark.
    public var label: String {
        switch self {
        case .online: return Copy.text(.markOnline)
        case .local: return Copy.text(.markLocal)
        case .syncing: return Copy.text(.markSyncing)
        case .warning: return Copy.text(.markWarning)
        case .critical: return Copy.text(.markCritical)
        case .teamsFeature: return Copy.text(.markTeamsFeature)
        case .none: return ""
        }
    }

    /// The tooltip when there is no more specific reason.
    public var help: String {
        switch self {
        case .online: return Copy.text(.markOnlineHelp)
        case .local: return Copy.text(.markLocalHelp)
        case .syncing: return Copy.text(.markSyncingHelp)
        case .warning: return Copy.text(.markWarningHelp)
        case .critical: return Copy.text(.markCriticalHelp)
        case .teamsFeature: return Copy.text(.markTeamsFeatureHelp)
        case .none: return ""
        }
    }

    /// An alert: the row needs a look.
    public var isAlert: Bool { self == .warning || self == .critical }

    /// Worst first, for free-mode merged rows (Teams rows keep the worst sync state instead).
    var severity: Int {
        switch self {
        case .critical: return 6
        case .warning: return 5
        case .teamsFeature: return 4
        case .syncing: return 3
        case .local: return 2
        case .online: return 1
        case .none: return 0
        }
    }

    /// Teams mode: the mark for a sync state (nil, or a state this app does not know, has none).
    public static func teams(_ sync: ItemSync?) -> RowMark {
        guard let sync else { return .none }
        switch sync.state {
        case .synced, .approved: return .online
        case .tracked: return .local
        case .notSent, .inReview: return .syncing
        case .held, .rejected, .turnedOff: return .warning
        case .failed, .blocked: return .critical
        case .unknown: return .none
        }
    }

    /// Free mode: a critical finding is Critical, any other finding (or a tool turned off earlier) is Warning,
    /// an MCP server (or a paid-only item) is the Teams lock, anything else has no mark.
    public static func free(verdict: CheckVerdict, turnedOffEarlier: Bool, teamsFeature: Bool) -> RowMark {
        if verdict == .fail(.critical) { return .critical }
        if verdict == .fail(.warning) || turnedOffEarlier { return .warning }
        if teamsFeature { return .teamsFeature }
        return .none
    }

    /// The mark's tooltip: its words and, when there is one, the reason.
    public static func help(_ mark: RowMark, reason: String?) -> String {
        guard mark != .none else { return "" }
        guard let reason, !reason.isEmpty else { return mark.help }
        return Copy.format(.markHelpWithReason, mark.label, reason)
    }
}
