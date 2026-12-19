import Foundation

/// The Settings window's toolbar panes.
public enum SettingsPane: String, CaseIterable { case general, teamsOffer, account, runner }

public enum SettingsPanes {
    /// Free: General and Scenery for Teams. Teams: General, Account and Runner.
    public static func panes(teamsMode: Bool) -> [SettingsPane] {
        teamsMode ? [.general, .account, .runner] : [.general, .teamsOffer]
    }

    /// The pane's toolbar label, and the window's title while it is selected.
    public static func title(_ pane: SettingsPane) -> String {
        switch pane {
        case .general: return Copy.text(.settingsPaneGeneral)
        case .teamsOffer: return Copy.text(.settingsTeamsTitle)
        case .account: return Copy.text(.settingsPaneAccount)
        case .runner: return Copy.text(.settingsRunnerTitle)
        }
    }

    /// The pane Cmd-1, Cmd-2... selects (1 is the first pane of the mode); nil when there is no such pane.
    public static func pane(forShortcut number: Int, teamsMode: Bool) -> SettingsPane? {
        let all = panes(teamsMode: teamsMode)
        return all.indices.contains(number - 1) ? all[number - 1] : nil
    }

    /// The SF Symbol of the pane's toolbar item.
    public static func symbol(_ pane: SettingsPane) -> String {
        switch pane {
        case .general: return "gearshape"
        case .teamsOffer: return "person.2"
        case .account: return "person.crop.circle"
        case .runner: return "terminal"
        }
    }
}

/// A notice above the list that points at a Settings pane.
public struct RunnerListNotice: Equatable {
    public let text: String
    public let pane: SettingsPane
    /// Amber only where the user must act (not signed in, runner stopped); an outdated runner is information.
    public var needsAction: Bool { pane == .account || text == Copy.text(.runnerNoticeStopped) }

    public var buttonTitle: String {
        Copy.text(pane == .account ? .openAccountSettings : .openRunnerSettings)
    }
}

/// What the Account pane's sign-in row offers.
public enum AccountAction: Equatable { case none, pairAgain, signInAgain, cancelSignIn }

/// The Account pane (Teams): the sign-in state row, the account's facts and Sign out, from what
/// `scenery status --json` reported. A value the runner did not give is not shown.
public struct AccountPanePresentation: Equatable {
    public let stateTitle: String
    public let stateSub: String?
    public let stateAction: AccountAction
    public let name: String?
    public let email: String?
    public let organization: String?
    public let server: String?
    public let signOutVisible: Bool
    /// Sign out is offered but cannot run (the server is not known): why, in the row's sub line.
    public let signOutNote: String?

    public static func make(status: RunnerStatus?, section: RunnerSectionPresentation?,
                            signInAgainRunning: Bool) -> AccountPanePresentation {
        let s = status
        let known = s?.detailsKnown == true
        var title = Copy.text(.statusSignedIn)
        var sub: String?
        var action = AccountAction.none
        if let s, known {
            if s.signInRevoked {
                title = Copy.text(.statusDeviceRevoked)
                sub = section?.pairAgainNote ?? Copy.text(.signInNoticeRevoked)
                if section?.pairAgainVisible == true { action = .pairAgain }
            } else if s.signInEnded {
                title = Copy.text(.accountSignInEnded)
                sub = section?.signInAgainNote ?? Copy.text(.signInNoticeEnded)
                if section?.signInAgainVisible == true { action = .signInAgain }
            } else if s.signIn == .unreadable || s.signIn == .missing {
                title = Copy.text(.statusSignInUnavailable)
                sub = section?.signInAgainNote ?? Copy.text(.signInNoticeUnreadable)
                if section?.signInAgainVisible == true { action = .signInAgain }
            } else if !s.signedIn {
                title = Copy.text(.statusNotSignedIn)
                sub = section?.signInAgainNote
                if section?.signInAgainVisible == true { action = .signInAgain }
            } else if s.signIn == .locked {
                sub = Copy.text(.statusKeychainLocked)
            }
        }
        if signInAgainRunning { action = .cancelSignIn }
        return AccountPanePresentation(
            stateTitle: title, stateSub: sub, stateAction: action,
            name: known ? AccountFooter.displayName(userName: s?.userName, email: s?.user) : nil,
            email: known ? s?.user.flatMap { $0.isEmpty ? nil : $0 } : nil,
            organization: known ? s?.org.flatMap { $0.isEmpty ? nil : $0 } : nil,
            server: known ? s?.registry.flatMap { $0.isEmpty ? nil : $0 } : nil,
            signOutVisible: section?.signOutVisible == true,
            signOutNote: section?.signOutNote)
    }
}

/// One line of the Runner pane's check list.
public struct CheckLine: Equatable {
    public let label: String
    public let detail: String?
    public let status: StatusWord

    /// A check that did not pass; the others are counted, and listed only under "Show all".
    public var isProblem: Bool { status.tone == .bad || status.tone == .cue || status.tone == .busy }
}

/// The check list: only the failing and the warning lines (failures first, at most `limit` lines, every failure
/// shown), then one line counting the rest. `all` is every check in the runner's order, for "Show all".
public struct ChecksSummary: Equatable {
    public let lines: [CheckLine]
    public let summary: String?
    public let all: [CheckLine]
}

public enum RunnerChecks {
    public static func line(_ row: CheckRow) -> CheckLine {
        let word: StatusWord
        switch row.status {
        case .fail: word = StatusWord(word: Copy.text(.runnerCheckFail), tone: .bad)
        case .warn: word = StatusWord(word: Copy.text(.runnerCheckWarn), tone: .cue)
        case .unknown: word = StatusWord(word: Copy.text(.checkNotChecked), tone: .busy)
        case .ok: word = StatusWord(word: Copy.text(.runnerCheckOk), tone: .none)
        }
        // The runner's words are shown as given, with a capital first letter.
        let detail = row.detail.map { $0.prefix(1).uppercased() + $0.dropFirst() }
        return CheckLine(label: row.label, detail: detail, status: word)
    }

    public static func summarize(_ rows: [CheckRow], limit: Int = 5) -> ChecksSummary {
        let all = rows.map(line)
        let failing = all.filter { $0.status.tone == .bad }
        let rest = all.filter { $0.status.tone == .cue || $0.status.tone == .busy }
        let room = max(limit - failing.count, 0)
        let shown = failing + rest.prefix(room)
        let hidden = rest.count - min(rest.count, room)
        let passed = all.filter { $0.status.tone == .none }.count
        var parts: [String] = []
        if hidden > 0 { parts.append(hidden == 1 ? Copy.text(.runnerMoreWarningOne) : Copy.format(.runnerMoreWarningMany, hidden)) }
        if passed > 0 { parts.append(passed == 1 ? Copy.text(.runnerPassedOne) : Copy.format(.runnerPassedMany, passed)) }
        let summary: String? = parts.count == 2 ? Copy.format(.runnerChecksJoin, parts[0], parts[1]) : parts.first
        return ChecksSummary(lines: Array(shown), summary: summary, all: all)
    }
}
