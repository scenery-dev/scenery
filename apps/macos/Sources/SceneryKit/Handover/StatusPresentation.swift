import Foundation

/// The Status screen's lines. A nil line is not shown.
public struct StatusPresentation: Equatable {
    public let account: String
    public let sync: String?
    public let managed: String?
    public let lastSync: String?
    /// Shown in mono.
    public let backups: String?
    public let registry: String?

    public static func make(_ s: RunnerStatus, now: Date = Date()) -> StatusPresentation {
        guard s.detailsKnown else {
            // Only the install is known: claim nothing about sign-in or sync.
            return StatusPresentation(account: installedText(s.installKind), sync: nil, managed: nil,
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
        let last: String
        if let raw = s.lastSync, let date = RunnerJSON.parseDate(raw) {
            let f = RelativeDateTimeFormatter()
            f.unitsStyle = .full
            last = Copy.format(.statusLastSync, f.localizedString(for: date, relativeTo: now))
        } else {
            last = Copy.text(.statusNotSynced)
        }
        return StatusPresentation(
            account: account,
            sync: Copy.text(s.daemonRunning ? .statusSyncRunning : .statusSyncNotRunning),
            managed: Copy.format(.statusManaging, s.managed.skills, s.managed.plugins, s.managed.mcp),
            lastSync: last,
            backups: s.backupLocation.map { Copy.format(.statusBackups, $0) },
            registry: s.registry.map { Copy.format(.statusRegistry, $0) })
    }

    private static func installedText(_ kind: InstallKind?) -> String {
        switch kind {
        case .brew: return Copy.text(.statusInstalledBrew)
        case .pkg: return Copy.text(.statusInstalledPkg)
        case .userAgent, .unknown, .none: return Copy.text(.statusInstalled)
        }
    }
}
