import Foundation

/// What the State column and detail page say about a tool in Teams mode, from `InventoryItem.sync`.
public enum TeamsStatePresenter {
    /// The chip for one item: "Portal" (managed and available on the portal) or "Local" (only available
    /// here); nil without a sync state or for a state this app version does not know.
    /// `symbol` is the pill's leading SF Symbol: a cloud for Portal, a laptop for Local.
    public static func chip(_ sync: ItemSync?) -> (text: String, tone: ChipTone, symbol: String?)? {
        guard let sync else { return nil }
        switch sync.state {
        case .synced, .approved: return (Copy.text(.syncChipPortal), .green, Theme.Symbol.portal)
        case .tracked, .notSent, .inReview, .rejected, .blocked, .failed, .held, .turnedOff:
            return (Copy.text(.syncChipLocal), .gray, Theme.Symbol.local)
        case .unknown: return nil
        }
    }

    /// The one short line saying why a tool is only local; nil for the plain defaults (synced, approved,
    /// seen on this Mac, not sent yet).
    public static func reason(_ sync: ItemSync?) -> String? {
        guard let sync else { return nil }
        switch sync.state {
        case .held:
            let words = heldWords(sync.reason)
            return words.prefix(1).uppercased() + words.dropFirst()
        case .inReview: return Copy.text(.syncReasonInReview)
        case .rejected: return Copy.text(.syncReasonRejected)
        case .blocked: return Copy.text(.syncReasonBlocked)
        case .failed: return Copy.text(.syncReasonFailed)
        case .turnedOff: return Copy.text(.syncReasonTurnedOff)
        case .synced, .approved, .tracked, .notSent, .unknown: return nil
        }
    }

    /// The reason in lower case, for a menu line after the tool's name ("copies differ", "not approved by IT").
    public static func attentionWords(state: SyncState, reason: String?) -> String? {
        if state == .held { return heldWords(reason) }
        guard let line = Self.reason(ItemSync(state: state, reason: reason, own: false)) else { return nil }
        // Only the first letter changes: "Blocked by IT" -> "blocked by IT".
        return line.prefix(1).lowercased() + line.dropFirst()
    }

    /// A row the user has to act on or look at: held, failed, blocked or rejected (the chip alone says only "Local").
    static func needsMark(_ sync: ItemSync?) -> Bool {
        switch sync?.state {
        case .held?, .failed?, .blocked?, .rejected?: return true
        default: return false
        }
    }

    /// Worst first: the state a merged row shows.
    static func rank(_ sync: ItemSync?) -> Int {
        guard let sync else { return -1 }
        switch sync.state {
        case .held: return 9
        case .failed: return 8
        case .blocked: return 7
        case .rejected: return 6
        case .inReview: return 5
        case .turnedOff: return 4
        case .notSent: return 3
        case .tracked: return 2
        case .approved: return 1
        case .synced: return 0
        case .unknown: return -1
        }
    }

    static func heldWords(_ reason: String?) -> String {
        switch reason {
        case "slug_collision": return Copy.text(.holdWhyCopiesDiffer)
        case "secrets_detected": return Copy.text(.holdWhySecret)
        case "contains_symlink", "pack_refused": return Copy.text(.holdWhyLink)
        case "suspicious": return Copy.text(.holdWhySuspicious)
        case "duplicate_slug": return Copy.text(.holdWhyDuplicate)
        case "unreadable": return Copy.text(.holdWhyUnreadable)
        default: return Copy.text(.holdWhyOther)
        }
    }

    /// What clears a hold, one line for a reason.
    public static func holdFix(_ reason: String?) -> String {
        switch reason {
        case "slug_collision": return Copy.text(.holdFixChoose)
        case "secrets_detected": return Copy.text(.holdFixSecret)
        case "contains_symlink", "pack_refused": return Copy.text(.holdFixLink)
        case "suspicious": return Copy.text(.holdFixSuspicious)
        case "duplicate_slug": return Copy.text(.holdFixRename)
        case "unreadable": return Copy.text(.holdFixPermissions)
        default: return Copy.text(.holdFixAskIT)
        }
    }

    /// One line per distinct hold reason among the copies, in copy order; empty when none is held.
    /// A sync the security check refused (`failed` with `scan_rejected` or `secrets_detected`) says
    /// so, then what clears it.
    public static func holdLines(_ items: [InventoryItem]) -> [String] {
        var lines: [String] = []
        func add(_ line: String) { if !lines.contains(line) { lines.append(line) } }
        for item in items {
            switch (item.sync?.state, item.sync?.reason) {
            case (.held?, let reason): add(holdFix(reason))
            case (.failed?, "scan_rejected"?):
                add(Copy.text(.syncRefusedByCheck))
                add(Copy.text(.holdFixAskIT))
            case (.failed?, "secrets_detected"?):
                add(Copy.text(.syncRefusedByCheck))
                add(Copy.text(.holdFixSecret))
            default: break
            }
        }
        return lines
    }
}

/// The notice about the runner's sign-in (Teams mode); nil when nothing needs saying.
public struct SignInNotice: Equatable {
    public let text: String
    /// A button opens Settings (where the runner section signs in again).
    public let opensSettings: Bool

    public static func make(_ state: SignInState?) -> SignInNotice? {
        guard let state else { return nil }
        switch state {
        case .unreadable, .missing: return SignInNotice(text: Copy.text(.signInNoticeUnreadable), opensSettings: true)
        case .locked: return SignInNotice(text: Copy.text(.signInNoticeLocked), opensSettings: false)
        case .ok, .none, .unknown: return nil
        }
    }
}
