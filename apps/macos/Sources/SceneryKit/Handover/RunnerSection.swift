import Foundation

public struct RunnerRow: Equatable {
    public let label: String
    public let value: String
    /// The value is code (a server URL or a version): shown in mono. State
    /// words, the account line, times and counts use the regular font.
    public let isCode: Bool

    public init(label: String, value: String, isCode: Bool = false) {
        self.label = label
        self.value = value
        self.isCode = isCode
    }
}

/// The Runner pane's lines and which buttons it offers (and what the Account pane's sign-in row needs), from
/// what `scenery status --json` reported. A value the runner did not give is not shown. The account and the
/// server are the Account pane's (`AccountPanePresentation`), not rows here.
public struct RunnerSectionPresentation: Equatable {
    /// Running or Stopped, as a typed word with its dot; nil when the runner's details are not known.
    public let state: StatusWord?
    /// Last sync, Version, Installed by and Tools with errors.
    public let rows: [RunnerRow]
    /// Set when the status was guessed from files and nothing but the install is known.
    public let detailsUnknown: String?
    public let restartVisible: Bool
    /// Homebrew runs the runner: shown instead of a Restart button.
    public let brewRestartCommand: String?
    /// Only for a signed-in runner the app installed itself (its enable
    /// record says so and it is the per-user agent): after signing out, the
    /// app can sign the Mac in again. Any other runner offers no Sign out.
    public let signOutVisible: Bool
    /// Run a check needs the runner's own server, so it needs a status.
    public let checkVisible: Bool
    /// The runner cannot read its sign-in (unreadable or missing), the server ended the session (`ended`), or
    /// a pkg or Homebrew runner is not signed in (`none`): "Sign in again" signs in once more, with the agent
    /// left as it is. Not for a locked keychain (unlocking the Mac fixes that).
    public let signInAgainVisible: Bool
    /// "Sign in again" applies but the runner's server is not known (or not a Scenery one): one line saying
    /// why there is no "Sign in again". Nil otherwise.
    public let signInAgainNote: String?
    /// Sign out is offered but the runner's server is not known (or not a Scenery one), so it cannot run:
    /// one line saying why. Nil otherwise.
    public let signOutNote: String?
    /// IT revoked this Mac (`revoked`): "Pair this Mac again…" opens the pairing sheet, for every install kind,
    /// with the agent left as it is. Needs the runner's own server.
    public let pairAgainVisible: Bool
    /// "Pair this Mac again" applies but the runner's server is not known (or not a Scenery one): one line
    /// saying why there is no button. Nil otherwise.
    public let pairAgainNote: String?

    /// Sync is on but the runner's status could not be read: a notice and Refresh only.
    public static var unknown: RunnerSectionPresentation {
        RunnerSectionPresentation(state: nil, rows: [], detailsUnknown: Copy.text(.runnerDetailsUnknown), restartVisible: false,
                                  brewRestartCommand: nil, signOutVisible: false, checkVisible: false,
                                  signInAgainVisible: false, signInAgainNote: nil, signOutNote: nil,
                                  pairAgainVisible: false, pairAgainNote: nil)
    }

    /// The last sync is the one in `s` (its `last_sync` text).
    public static func make(_ s: RunnerStatus, appInstalledAgent: Bool, toolErrors: Int?, now: Date,
                            locale: Locale = .current) -> RunnerSectionPresentation {
        make(s, lastSync: s.lastSync.flatMap(RunnerJSON.parseDate), appInstalledAgent: appInstalledAgent,
             toolErrors: toolErrors, now: now, locale: locale)
    }

    /// `lastSync` is the app's one last-sync time (`AppModel.lastSync`), the value the window subtitle and the menu
    /// bar read, so the Last sync row cannot disagree with them. Not the status snapshot's, which is read only
    /// at launch and a few other moments.
    public static func make(_ s: RunnerStatus, lastSync: Date?, appInstalledAgent: Bool, toolErrors: Int?, now: Date,
                            locale: Locale = .current) -> RunnerSectionPresentation {
        var rows: [RunnerRow] = []
        let state: StatusWord? = s.detailsKnown
            ? StatusWord(word: Copy.text(s.daemonRunning ? .runnerStateRunning : .runnerStateStopped),
                         tone: s.daemonRunning ? .ok : .bad)
            : nil
        if s.detailsKnown {
            rows.append(RunnerRow(label: Copy.text(.runnerRowLastSync), value: lastSyncText(lastSync, now: now)))
            if let version = s.daemonVersion, !version.isEmpty {
                rows.append(RunnerRow(label: Copy.text(.runnerRowVersion), value: version, isCode: true))
            } else {
                rows.append(RunnerRow(label: Copy.text(.runnerRowVersion), value: Copy.text(.runnerVersionUnknown)))
            }
        }
        if let installed = installedBy(s.installKind, appInstalledAgent: appInstalledAgent) {
            rows.append(RunnerRow(label: Copy.text(.runnerRowInstalledBy), value: installed))
        }
        if s.detailsKnown, let n = toolErrors, n > 0 {
            rows.append(RunnerRow(label: Copy.text(.runnerRowToolErrors), value: String(n)))
        }
        // Still on Teams after the server ended the session or IT revoked this Mac: Sign out stays the way back
        // to free mode.
        let signOutVisible = s.detailsKnown && (s.signedIn || s.signInUnreadable || s.signInEnded || s.signInRevoked)
            && appInstalledAgent && s.installKind == .userAgent
        let offersPair = s.detailsKnown && s.signInRevoked
        // A pkg or Homebrew runner that is not signed in has no other way to sign in from the app.
        let pkgOrBrewSignedOut = s.signIn == SignInState.none && (s.installKind == .pkg || s.installKind == .brew)
        let offersSignIn = s.detailsKnown && (s.signIn?.needsSignInAgain == true || pkgOrBrewSignedOut)
        return RunnerSectionPresentation(
            state: state,
            rows: rows,
            detailsUnknown: s.detailsKnown ? nil : Copy.text(.runnerDetailsUnknown),
            restartVisible: s.installKind == .userAgent || s.installKind == .pkg,
            brewRestartCommand: s.installKind == .brew ? Copy.text(.runnerBrewRestartCommand) : nil,
            // Still on Teams while its sign-in cannot be read: `auth logout` completes over an unreadable one.
            signOutVisible: signOutVisible,
            checkVisible: true,
            signInAgainVisible: offersSignIn && AppConfig.validRegistry(s.registry) != nil,
            signInAgainNote: offersSignIn && AppConfig.validRegistry(s.registry) == nil
                ? Copy.text(.runnerSignInAgainNoServer) : nil,
            // The same rule as `AppModel.canSignOut`; the view shows "Sign in again"'s note first when both apply.
            signOutNote: signOutVisible && AppConfig.validRegistry(s.registry) == nil
                ? Copy.text(.runnerSignOutNoServer) : nil,
            pairAgainVisible: offersPair && AppConfig.validRegistry(s.registry) != nil,
            pairAgainNote: offersPair && AppConfig.validRegistry(s.registry) == nil
                ? Copy.text(.runnerPairAgainNoServer) : nil)
    }

    /// The same words as the window subtitle ("just now" under a minute, then "2 minutes ago").
    private static func lastSyncText(_ date: Date?, now: Date) -> String {
        ResultsModel.agoText(date, now: now) ?? Copy.text(.runnerLastSyncNever)
    }

    private static func installedBy(_ kind: InstallKind?, appInstalledAgent: Bool) -> String? {
        switch kind {
        case .userAgent: return Copy.text(appInstalledAgent ? .runnerInstalledApp : .runnerInstalledCommand)
        case .pkg: return Copy.text(.runnerInstalledPkg)
        case .brew: return Copy.text(.runnerInstalledBrew)
        case .unknown, .none: return nil
        }
    }
}

public struct CheckRow: Equatable {
    public let label: String
    public let status: DoctorStatus
    public let detail: String?

    public init(label: String, status: DoctorStatus, detail: String?) {
        self.label = label
        self.status = status
        self.detail = detail
    }

    /// The check's mark, the app's own: no mark for a check that passed (nothing says a part is fine), the
    /// triangle for a warning, the cross in a circle for a failure.
    public var mark: RowMark {
        switch status {
        case .ok, .unknown: return .none
        case .warn: return .warning
        case .fail: return .critical
        }
    }
}

public enum DoctorPresentation {
    /// One row per check the runner reported, in its order. A check this app
    /// has no label for shows its detail as the label.
    public static func rows(_ r: DoctorReport) -> [CheckRow] {
        r.checks.map { c in
            guard let label = label(for: c.id) else { return CheckRow(label: c.detail, status: c.status, detail: nil) }
            return CheckRow(label: label, status: c.status, detail: c.detail)
        }
    }

    public static func label(for id: String) -> String? {
        let key: CopyKey
        switch id {
        case "daemon_running": key = .checkDaemonRunning
        case "service_installed": key = .checkServiceInstalled
        case "signed_in": key = .checkSignedIn
        case "device_active": key = .checkDeviceActive
        case "server_reachable": key = .checkServerReachable
        case "scan_service": key = .checkScanService
        case "live_updates": key = .checkLiveUpdates
        case "last_sync": key = .checkLastSync
        case "tools_in_sync": key = .checkToolsInSync
        case "kill_switch_check": key = .checkKillSwitch
        case "skills_held": key = .checkSkillsHeld
        case "auto_manage": key = .checkAutoManage
        case "upload_queue": key = .checkUploadQueue
        case "sign_in_helper": key = .checkSignInHelper
        case "version_match": key = .checkVersionMatch
        case "claude_code_port": key = .checkClaudeCodePort
        case "claude_code_config": key = .checkClaudeCodeConfig
        case "state_db": key = .checkStateDb
        case "restore_backups": key = .checkRestoreBackups
        default: return nil
        }
        return Copy.text(key)
    }
}

/// The text "Copy for support" puts on the clipboard. Paths come from the
/// runner already `~`-masked; nothing here expands them. The signed-in email
/// is left out, and the home folder is shown as `~`.
public enum RunnerSupportText {
    public static func make(appVersion: String, status: RunnerStatus?, check: DoctorReport?, sync: SyncStatusReport?,
                            home: String = NSHomeDirectory()) -> String {
        var lines = ["Scenery app: \(appVersion)"]
        if let s = status {
            if s.detailsKnown {
                lines.append("Runner running: \(s.daemonRunning ? "yes" : "no")")
                lines.append("Runner version: \(s.daemonVersion ?? "not known")")
                lines.append("Signed in: \(s.signedIn ? "yes" : "no")")
                if let registry = s.registry { lines.append("Server: \(registry)") }
                lines.append("Last sync: \(s.lastSync ?? "never")")
            }
            lines.append("Installed by: \(s.installKind?.rawValue ?? "none")")
        }
        if let c = check {
            lines.append("")
            lines.append("Runner version (doctor): \(c.runnerVersion)")
            lines.append("Server (doctor): \(c.registry)")
            if let v = c.stateDir { lines.append("State folder: \(v)") }
            if let v = c.stateDb { lines.append("State database: \(v)") }
            if let v = c.socket { lines.append("Socket: \(v)") }
            lines.append("Checks:")
            for k in c.checks { lines.append("\(k.id): \(k.status.rawValue): \(k.detail)") }
        }
        if let y = sync {
            lines.append("")
            lines.append("Organization tools: \(y.installations.count), with errors: \(y.toolErrorCount)")
            for i in y.installations where i.status == "error" {
                lines.append("\(i.skillId) \(i.version ?? ""): error".replacingOccurrences(of: "  ", with: " "))
            }
        }
        let text = lines.joined(separator: "\n")
        // Defence in depth: the runner masks paths already.
        return home.count > 1 ? text.replacingOccurrences(of: home, with: "~") : text
    }
}
