import Foundation

/// The launch rule for existing installs. A nil status (no hand-over
/// client, or `status()` threw) means free mode.
public enum LaunchRouter {
    /// Any runner install shows Status; otherwise Results when a scan is
    /// saved, else Welcome.
    public static func route(status: RunnerStatus?, saved: SavedScan?) -> Route {
        if status?.hasRunner == true { return .status }
        return saved == nil ? .welcome : .results
    }

    /// Free-mode Manage, skill Turn off and Remove, and the post-scan question.
    public static func managementAllowed(_ status: RunnerStatus?) -> Bool {
        status?.hasRunner != true
    }

    public static func enableVisible(_ status: RunnerStatus?) -> Bool {
        status?.hasRunner != true
    }

    /// "Restore original setup" on Status: hidden for a pkg install (where
    /// `scenery uninstall` always refuses: IT removes it) and when MDM manages Scenery.
    public static func restoreOnStatusVisible(_ status: RunnerStatus?) -> Bool {
        status?.mdmManaged != true && status?.installKind != .pkg
    }
}
