import Foundation

/// The environment the app gives the bundled runner. The app is a graphical app: when it is opened from an SSH
/// session (a test machine, `open -a` over SSH) it inherits `SSH_CLIENT`, `SSH_CONNECTION` and `SSH_TTY`, and the
/// runner would take them for a headless login and never open the browser for a sign-in. They are dropped, so a
/// sign-in started from the app always opens the browser.
public enum RunnerEnvironment {
    static let sshVariables = ["SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY"]

    /// `base` without the SSH variables, with the registry the app talks to.
    public static func forRunner(base: [String: String], registry: URL) -> [String: String] {
        var env = base
        for name in sshVariables { env[name] = nil }
        env["SCENERY_REGISTRY_URL"] = registry.absoluteString
        return env
    }
}
