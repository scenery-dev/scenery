import Foundation

/// The Status screen's lines, from what `scenery status --json` reported.
/// A nil line is not shown: a value the runner did not give is never filled in.
public struct StatusPresentation: Equatable {
    public let account: String
    /// The runner on this Mac is older than the one in this app.
    public let notice: String?
    /// Locked keychain: said beside the normal account line (the runner still reports signed in).
    public let signInNote: String?
    public let managed: String?
    /// Shown in mono.
    public let backups: String?
    /// The facts form's values: "1 skill · 0 plugins · 1 MCP server" and the backup folder alone.
    public var managedCounts: String? = nil
    public var backupPath: String? = nil

    /// `bundledRunnerVersion` is the runner inside this app (nil: no
    /// version check).
    public static func make(_ s: RunnerStatus, bundledRunnerVersion: String? = nil, now: Date = Date()) -> StatusPresentation {
        let notice = bundledRunnerVersion.flatMap { bundled -> String? in
            guard LaunchRouter.runnerOutdated(s, bundledVersion: bundled) else { return nil }
            // Null can also be a current daemon that has not started yet: say only what is known.
            return s.daemonVersion.flatMap(RunnerVersion.init) == nil
                ? Copy.text(.statusRunnerVersionUnknown) : Copy.text(.statusRunnerOutdated)
        }
        guard s.detailsKnown else {
            // Only the install is known: claim nothing about sign-in or sync.
            return StatusPresentation(account: installedText(s.installKind), notice: notice, signInNote: nil, managed: nil, backups: nil)
        }
        return StatusPresentation(
            account: accountText(s),
            notice: notice,
            signInNote: s.signIn == .locked ? Copy.text(.statusKeychainLocked) : nil,
            managed: Copy.format(.statusManaging, count(s.managed.skills, .countSkillOne, .countSkillMany),
                                 count(s.managed.plugins, .countPluginOne, .countPluginMany),
                                 count(s.managed.mcp, .countMcpOne, .countMcpMany)),
            backups: s.backupLocation.map { Copy.format(.statusBackups, $0) },
            managedCounts: Copy.format(.statusManagedCounts, count(s.managed.skills, .countSkillOne, .countSkillMany),
                                       count(s.managed.plugins, .countPluginOne, .countPluginMany),
                                       count(s.managed.mcp, .countMcpOne, .countMcpMany)),
            backupPath: s.backupLocation)
    }

    /// "Signed in as ada@example.com · Example Co", or what is known of it.
    static func accountText(_ s: RunnerStatus) -> String {
        // The runner could not read its sign-in: never claim "Signed in" (or "Not signed in") from it.
        if let signIn = s.signIn, [.unreadable, .missing].contains(signIn) {
            return Copy.text(.statusSignInUnavailable)
        }
        if s.signInRevoked { return Copy.text(.statusDeviceRevoked) }
        if !s.signedIn { return Copy.text(.statusNotSignedIn) }
        guard let user = s.user, !user.isEmpty else { return Copy.text(.statusSignedIn) }
        if let org = s.org, !org.isEmpty { return Copy.format(.statusSignedInAsOrg, user, org) }
        return Copy.format(.statusSignedInAs, user)
    }

    private static func count(_ n: Int, _ one: CopyKey, _ many: CopyKey) -> String {
        n == 1 ? Copy.text(one) : Copy.format(many, n)
    }

    private static func installedText(_ kind: InstallKind?) -> String {
        switch kind {
        case .brew: return Copy.text(.statusInstalledBrew)
        case .pkg: return Copy.text(.statusInstalledPkg)
        case .userAgent, .unknown, .none: return Copy.text(.statusInstalled)
        }
    }
}
