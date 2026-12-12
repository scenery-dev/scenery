import Foundation

/// What the State column and detail page say about a tool in Teams mode, from `InventoryItem.sync`.
public enum TeamsStatePresenter {
    /// The chip for one item; nil without a sync state or for a state this app version does not know.
    public static func chip(_ sync: ItemSync?) -> (text: String, tone: ChipTone)? {
        guard let sync else { return nil }
        switch sync.state {
        case .turnedOff: return (Copy.text(.syncChipTurnedOff), .gray)
        case .held: return (Copy.format(.syncChipHeld, heldWords(sync.reason)), .orange)
        case .blocked: return (Copy.text(.syncChipBlocked), .red)
        case .failed: return (Copy.text(.syncChipFailed), .red)
        case .rejected: return (Copy.text(.syncChipRejected), .red)
        case .inReview: return (Copy.text(.syncChipInReview), .orange)
        case .approved: return (Copy.text(.syncChipApproved), .green)
        case .synced: return (Copy.text(.syncChipSynced), .green)
        case .tracked: return (Copy.text(.syncChipTracked), .gray)
        case .notSent: return (Copy.text(.syncChipNotSent), .gray)
        case .unknown: return nil
        }
    }

    /// The state in lower case, for a menu line after the tool's name ("copies differ", "not approved by IT"):
    /// the held reason, or the chip's own words. Nothing here is a second wording table.
    public static func attentionWords(state: SyncState, reason: String?) -> String? {
        if state == .held { return heldWords(reason) }
        guard let chip = chip(ItemSync(state: state, reason: reason, own: false)) else { return nil }
        // Only the first letter changes: "Blocked by IT" -> "blocked by IT".
        return chip.text.prefix(1).lowercased() + chip.text.dropFirst()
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
