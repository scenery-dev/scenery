import Foundation

/// The launch rule for existing installs. A nil status (no hand-over
/// client, or `status()` threw) means free mode.
public enum LaunchRouter {
    /// Results when a scan is saved. With none, a Teams Mac (a runner is installed) still opens the list, whose
    /// first scan starts by itself; only free mode shows Welcome. A Teams Mac's facts are in Settings (Account, Runner).
    public static func route(status: RunnerStatus?, saved: SavedScan?, teamsMode: Bool) -> Route {
        saved != nil || teamsMode ? .results : .welcome
    }

    /// Free-mode Manage, skill Turn off and Remove, and the post-scan question.
    public static func managementAllowed(_ status: RunnerStatus?) -> Bool {
        status?.hasRunner != true
    }

    public static func enableVisible(_ status: RunnerStatus?) -> Bool {
        status?.hasRunner != true
    }

    /// A full runner with an agent whose daemon is older than the runner
    /// this app bundles, or has not reported its version (older than
    /// `status`, or not started yet): the app shows a notice and offers no
    /// free-mode actions. Never true for a guessed status.
    public static func runnerOutdated(_ status: RunnerStatus?, bundledVersion: String) -> Bool {
        guard let s = status, s.detailsKnown, s.presence == .fullRunner, s.installKind != nil else { return false }
        guard let daemon = s.daemonVersion.flatMap(RunnerVersion.init) else { return true }
        guard let bundled = RunnerVersion(bundledVersion) else { return false }
        return daemon < bundled
    }

    /// "Restore original setup" on Status: hidden for a pkg install (where
    /// `scenery uninstall` always refuses: IT removes it) and when MDM manages Scenery.
    public static func restoreOnFullRunnerVisible(_ status: RunnerStatus?) -> Bool {
        status?.mdmManaged != true && status?.installKind != .pkg
    }
}

/// `major.minor.patch`, compared numerically. A pre-release or build
/// suffix (`-rc.1`, `+abc`) is ignored.
public struct RunnerVersion: Comparable, Equatable {
    public let major, minor, patch: Int

    public init?(_ text: String) {
        let core = text.trimmingCharacters(in: .whitespaces)
            .split(omittingEmptySubsequences: false, whereSeparator: { $0 == "-" || $0 == "+" })
            .first.map(String.init) ?? ""
        let parts = core.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 3 else { return nil }
        var numbers: [Int] = []
        for part in parts {
            guard !part.isEmpty, part.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(part) else { return nil }
            numbers.append(n)
        }
        major = numbers[0]
        minor = numbers[1]
        patch = numbers[2]
    }

    public static func < (a: RunnerVersion, b: RunnerVersion) -> Bool {
        (a.major, a.minor, a.patch) < (b.major, b.minor, b.patch)
    }
}
