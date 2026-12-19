import Foundation

/// How the runner's background agent got onto this Mac.
public enum InstallKind: String, Codable {
    case pkg, brew
    case userAgent = "user_agent"
    case unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public struct ManagedCounts: Codable, Equatable {
    public let skills, plugins, mcp: Int

    public init(skills: Int, plugins: Int, mcp: Int) {
        self.skills = skills
        self.plugins = plugins
        self.mcp = mcp
    }
}

/// `scenery status --json`, schema 1. Decode with `RunnerJSON.decoder()`.
/// Keys this app does not know are ignored. Exit 0, or 2 when run as root.
public struct RunnerStatus: Codable, Equatable {
    public let schema: Int
    public let presence: Presence
    public let signedIn: Bool
    /// The signed-in email, from the identity cached at sign-in. May be nil
    /// while `signedIn` is true (nothing cached, or cached for another registry).
    public let user: String?
    /// The display name cached at sign-in. Nil from a runner or cache that has none. The backend fills a missing name
    /// with the part of the email before the @: `AppModel.accountDisplayName` shows it as the name (only an empty name or the full email counts as no name).
    public let userName: String?
    public let org: String?
    public let registry: String?
    public let daemonRunning: Bool
    public let installKind: InstallKind?
    public let mdmManaged: Bool
    public let managed: ManagedCounts
    /// RFC 3339.
    public let lastSync: String?
    /// `~`-masked.
    public let backupLocation: String?
    /// The version the daemon recorded at its last start. Nil for a daemon
    /// older than `scenery status`, or one that never started.
    public let daemonVersion: String?
    /// Whether the runner can read its sign-in. Nil from a runner that does not say.
    public let signIn: SignInState?
    /// The runner could not read its sign-in (locked keychain, unreadable or missing token). The user is
    /// still on Teams: this is not "signed out".
    public var signInUnreadable: Bool { [.unreadable, .missing, .locked].contains(signIn) }
    /// The server ended the session (nobody signed out on purpose). The user is still on Teams and is asked
    /// to sign in again: this is not "signed out" either.
    public var signInEnded: Bool { signIn == .ended }
    /// IT revoked this Mac (`revoked`): the user is still on Teams and is asked to pair it again.
    public var signInRevoked: Bool { signIn == .revoked }
    /// False when the status was guessed from files (the fallback): only
    /// `presence` and `installKind` are then known. Never in the JSON.
    public var detailsKnown = true

    enum CodingKeys: String, CodingKey {
        case schema, presence, signedIn, user, org, userName, registry, daemonRunning, installKind, mdmManaged, managed
        case lastSync, backupLocation, daemonVersion, signIn
    }

    public init(schema: Int, presence: Presence, signedIn: Bool, user: String?, org: String?, registry: String?,
                daemonRunning: Bool, installKind: InstallKind?, mdmManaged: Bool, managed: ManagedCounts,
                lastSync: String?, backupLocation: String?, daemonVersion: String? = nil, signIn: SignInState? = nil,
                detailsKnown: Bool = true, userName: String? = nil) {
        self.userName = userName
        self.schema = schema
        self.presence = presence
        self.signedIn = signedIn
        self.user = user
        self.org = org
        self.registry = registry
        self.daemonRunning = daemonRunning
        self.installKind = installKind
        self.mdmManaged = mdmManaged
        self.managed = managed
        self.lastSync = lastSync
        self.backupLocation = backupLocation
        self.daemonVersion = daemonVersion
        self.signIn = signIn
        self.detailsKnown = detailsKnown
    }

    /// A runner is installed (an agent plist, or full-runner presence).
    public var hasRunner: Bool { installKind != nil || presence == .fullRunner }
}

/// `scenery daemon uninstall --json`: only the per-user agent
/// (`~/Library/LaunchAgents/dev.scenery.agent.plist`) is ever removed.
/// `{"schema": 1, "command": "remove_agent", "removed", "presence", "message"}`;
/// `presence` is read after the removal. Exit 0 removed or nothing to
/// remove, 1 the removal failed, 2 run as root or the agent is a pkg or brew one.
public struct AgentRemoval: Codable, Equatable {
    public let schema: Int
    public let command: String
    public let removed: Bool
    public let presence: Presence
    public let message: String
    /// The command's exit code (not in the JSON; set by the client).
    public var exitCode: Int32 = 0

    enum CodingKeys: String, CodingKey { case schema, command, removed, presence, message }

    public init(schema: Int, command: String = "remove_agent", removed: Bool, presence: Presence, message: String,
                exitCode: Int32 = 0) {
        self.schema = schema
        self.command = command
        self.removed = removed
        self.presence = presence
        self.message = message
        self.exitCode = exitCode
    }

    /// What happened, from the exit code first: only exit 0 means no agent
    /// of ours is left. Exit 1 can come with any presence (a job still loaded
    /// after its plist is gone reads `free_mode`).
    public var outcome: AgentRemovalOutcome {
        switch exitCode {
        case 0: return removed ? .removed : .nothingToRemove
        case 2: return .refused
        default: return .failed
        }
    }
}

public enum AgentRemovalOutcome: Equatable {
    /// Exit 0, `removed: true`.
    case removed
    /// Exit 0, `removed: false`: there was no per-user agent.
    case nothingToRemove
    /// Exit 1: the removal failed; the agent may still run.
    case failed
    /// Exit 2: run as root, or the agent is a pkg or brew one (not the app's).
    case refused
}

/// Anything that can answer `status()`.
public protocol RunnerStatusSource: Sendable {
    func status() async throws -> RunnerStatus
}

/// The runner commands the hand-over uses (the FREE 3 contract).
public enum HandoverCommands {
    public static let status = ["status", "--json"]
    /// Removes only the per-user agent; exit 0 removed or nothing to remove, 1 failed, 2 refused.
    public static let removeAgent = ["daemon", "uninstall", "--json"]
    /// Plain text.
    public static let installAgent = ["daemon", "install"]
    public static func signIn(registry: URL) -> [String] {
        ["auth", "login", "--registry-url", registry.absoluteString]
    }
    /// Plain text. The code is never an argument (other processes can read argv): it goes in
    /// `pairCodeEnvironment`, the runner's unattended pairing path.
    public static func pair(registry: URL) -> [String] {
        ["auth", "pair", "--registry-url", registry.absoluteString]
    }
    public static let pairCodeEnvironment = "SCN_PAIR_CODE"
    /// Plain text (no `--json`).
    public static let fullUninstall = ["uninstall", "--yes"]
}
