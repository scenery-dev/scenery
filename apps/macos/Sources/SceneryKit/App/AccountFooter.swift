import Foundation

/// The account footer pinned to the bottom of the main window's sidebar: which mode this Mac is in and the one
/// way onward. Free mode shows "Not signed in", "This Mac only" and a quiet "Connect to your team…" link; Teams
/// mode shows the signed-in email with the organisation under it and a menu (Account settings, the portal, Sign
/// out). Built from the same state as Settings > Account, so the two never disagree. Pure: no I/O.
public struct AccountFooter: Equatable {
    public enum Mode: Equatable { case free, teams }

    /// What a menu item runs; the view maps each to the model's existing action.
    public enum Command: Equatable { case openAccountSettings, openPortal, signOut }

    public struct MenuItem: Equatable {
        public let command: Command
        public let title: String
        /// Opens a page outside the app: the item shows the leaves-app arrow.
        public let linksOut: Bool
        public let enabled: Bool
        /// A separator is drawn above it.
        public let separatorBefore: Bool
    }

    public let mode: Mode
    public let primary: String
    public let caption: String?
    /// Teams mode with a display name: its initials, drawn in a circle. Nil means the person-circle icon.
    public let initials: String?
    /// Free mode's link ("Connect to your team…"); nil when connecting is not offered, and always nil in Teams mode.
    public let linkTitle: String?
    public let linkEnabled: Bool
    /// Teams mode's menu; empty in free mode.
    public let menu: [MenuItem]
    /// The tooltip: the full primary line (a long email is truncated in the middle); with a name, the email under it.
    public let tooltip: String
    public let accessibilityLabel: String

    public static func make(teamsMode: Bool, status: RunnerStatus?, section: RunnerSectionPresentation?,
                            signInAgainRunning: Bool, connectAvailable: Bool, busy: Bool,
                            displayName: String? = nil) -> AccountFooter {
        guard teamsMode else {
            let primary = Copy.text(.statusNotSignedIn)
            let caption = Copy.text(.accountFooterThisMacOnly)
            return AccountFooter(
                mode: .free, primary: primary, caption: caption, initials: nil,
                linkTitle: connectAvailable ? Copy.text(.connectToTeamEllipsis) : nil, linkEnabled: !busy,
                menu: [], tooltip: primary, accessibilityLabel: "\(primary), \(caption)")
        }
        var (primary, caption, label) = teamsLines(status: status, signInAgainRunning: signInAgainRunning)
        var initials: String?
        var tooltip: String?
        // A name replaces the email as the primary line only for a signed-in row that shows the email.
        if let name = displayName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty,
           let s = status, s.detailsKnown, !signInAgainRunning, s.signedIn, !s.signInRevoked, !s.signInEnded,
           s.signIn != .unreadable, s.signIn != .missing {
            primary = name
            initials = Self.initials(of: name)
            // The full email stays reachable: the tooltip carries it under the name.
            if let email = s.user, !email.isEmpty { tooltip = "\(name)\n\(email)" }
        }
        let signOutEnabled = section?.signOutVisible == true && section?.signOutNote == nil && !busy
        let menu = [
            MenuItem(command: .openAccountSettings, title: Copy.text(.openAccountSettings), linksOut: false,
                     enabled: true, separatorBefore: false),
            // Opening a page runs nothing, so it stays available while a command runs.
            MenuItem(command: .openPortal, title: Copy.text(.openPortal), linksOut: true, enabled: true,
                     separatorBefore: false),
            MenuItem(command: .signOut, title: Copy.text(.runnerSignOut), linksOut: false, enabled: signOutEnabled,
                     separatorBefore: true),
        ]
        return AccountFooter(mode: .teams, primary: primary, caption: caption, initials: initials, linkTitle: nil, linkEnabled: false,
                             menu: menu, tooltip: tooltip ?? primary, accessibilityLabel: label)
    }

    /// The name worth showing: trimmed, or nil when empty or equal to the email (an email is not a name). The
    /// backend's placeholder, the part of the email before the @, is shown like any other name. Case is ignored
    /// in the comparison.
    public static func displayName(userName: String?, email: String?) -> String? {
        guard let name = userName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty else { return nil }
        if let email = email?.trimmingCharacters(in: .whitespacesAndNewlines), !email.isEmpty,
           name.caseInsensitiveCompare(email) == .orderedSame {
            return nil
        }
        return name
    }

    /// The first letters of the first and last part of the name, capitalised. Parts are split at whitespace and at
    /// `.`, `_` and `-` ("Dana Whitfield" and "dana.whitfield" are DW, "Dana" is D, "mary-ann_van.buren" is MB).
    public static func initials(of name: String) -> String? {
        let separators = CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "._-"))
        let parts = name.components(separatedBy: separators).filter { !$0.isEmpty }
        guard let first = parts.first?.first else { return nil }
        guard parts.count > 1, let last = parts.last?.first else { return String(first).uppercased() }
        return (String(first) + String(last)).uppercased()
    }

    /// The Teams row's two lines and its VoiceOver label. Nothing is claimed that the runner did not report.
    private static func teamsLines(status s: RunnerStatus?, signInAgainRunning: Bool)
        -> (primary: String, caption: String?, label: String) {
        func plain(_ text: String, _ caption: String? = nil) -> (String, String?, String) {
            (text, caption, caption.map { "\(text), \($0)" } ?? text)
        }
        guard let s, s.detailsKnown else { return plain(Copy.text(.settingsPaneAccount)) }
        if signInAgainRunning { return plain(Copy.text(.runnerSigningInAgain)) }
        if s.signInRevoked { return plain(Copy.text(.statusDeviceRevoked)) }
        if s.signInEnded { return plain(Copy.text(.accountSignInEnded)) }
        if s.signIn == .unreadable || s.signIn == .missing { return plain(Copy.text(.statusSignInUnavailable)) }
        if !s.signedIn { return plain(Copy.text(.statusNotSignedIn)) }
        let org = s.org.flatMap { $0.isEmpty ? nil : $0 }
        guard let user = s.user, !user.isEmpty else {
            // Signed in, but the runner has no email cached: say so and show the organisation if it is known.
            return plain(Copy.text(.statusSignedIn), org)
        }
        // The caption is the organisation; with none known the row has one line, never a blank one.
        let label = org.map { Copy.format(.statusSignedInAsOrg, user, $0) } ?? Copy.format(.statusSignedInAs, user)
        return (user, org, label)
    }
}
