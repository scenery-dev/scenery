import Foundation

/// The Status screen's lines, from what `scenery status --json` reported.
/// A nil line is not shown: a value the runner did not give is never filled in.
public struct StatusPresentation: Equatable {
    public let account: String
    /// The runner on this Mac is older than the one in this app.
    public let notice: String?
    public let sync: String?
    public let managed: String?
    public let lastSync: String?
    /// Shown in mono.
    public let backups: String?
    /// Only when it is not production.
    public let registry: String?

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
            return StatusPresentation(account: installedText(s.installKind), notice: notice, sync: nil, managed: nil,
                                      lastSync: nil, backups: nil, registry: nil)
        }
        let account: String
        if !s.signedIn {
            account = Copy.text(.statusNotSignedIn)
        } else if let user = s.user, !user.isEmpty {
            if let org = s.org, !org.isEmpty {
                account = Copy.format(.statusSignedInAsOrg, user, org)
            } else {
                account = Copy.format(.statusSignedInAs, user)
            }
        } else {
            account = Copy.text(.statusSignedIn)
        }
        var last: String?
        if let raw = s.lastSync, let date = RunnerJSON.parseDate(raw) {
            let f = RelativeDateTimeFormatter()
            f.unitsStyle = .full
            last = Copy.format(.statusLastSync, f.localizedString(for: date, relativeTo: now))
        }
        return StatusPresentation(
            account: account,
            notice: notice,
            sync: Copy.text(s.daemonRunning ? .statusSyncRunning : .statusSyncNotRunning),
            managed: Copy.format(.statusManaging, count(s.managed.skills, .countSkillOne, .countSkillMany),
                                 count(s.managed.plugins, .countPluginOne, .countPluginMany),
                                 count(s.managed.mcp, .countMcpOne, .countMcpMany)),
            lastSync: last,
            backups: s.backupLocation.map { Copy.format(.statusBackups, $0) },
            registry: s.registry.flatMap { isProduction($0) ? nil : Copy.format(.statusRegistry, $0) })
    }

    private static func count(_ n: Int, _ one: CopyKey, _ many: CopyKey) -> String {
        n == 1 ? Copy.text(one) : Copy.format(many, n)
    }

    private static func isProduction(_ registry: String) -> Bool {
        var r = registry.trimmingCharacters(in: .whitespaces).lowercased()
        while r.hasSuffix("/") { r.removeLast() }
        return r == AppConfig.defaultRegistry.absoluteString.lowercased()
    }

    private static func installedText(_ kind: InstallKind?) -> String {
        switch kind {
        case .brew: return Copy.text(.statusInstalledBrew)
        case .pkg: return Copy.text(.statusInstalledPkg)
        case .userAgent, .unknown, .none: return Copy.text(.statusInstalled)
        }
    }
}
