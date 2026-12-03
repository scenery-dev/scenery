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
public struct RunnerStatus: Codable, Equatable {
    public let schema: Int
    public let presence: Presence
    public let signedIn: Bool
    /// The signed-in email. May be nil while `signedIn` is true (a runner signed in before this field existed).
    public let user: String?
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
    /// False when the status was guessed from files (the stub): only
    /// `presence` and `installKind` are then known. Never in the JSON.
    public var detailsKnown = true

    enum CodingKeys: String, CodingKey {
        case schema, presence, signedIn, user, org, registry, daemonRunning, installKind, mdmManaged, managed
        case lastSync, backupLocation
    }

    public init(schema: Int, presence: Presence, signedIn: Bool, user: String?, org: String?, registry: String?,
                daemonRunning: Bool, installKind: InstallKind?, mdmManaged: Bool, managed: ManagedCounts,
                lastSync: String?, backupLocation: String?, detailsKnown: Bool = true) {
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
        self.detailsKnown = detailsKnown
    }

    /// A runner is installed (an agent plist, or full-runner presence).
    public var hasRunner: Bool { installKind != nil || presence == .fullRunner }
}

/// `scenery daemon uninstall --json`: only the per-user agent
/// (`~/Library/LaunchAgents/com.scenery.agent.plist`) is ever removed.
public struct AgentRemoval: Codable, Equatable {
    public let schema: Int
    public let removed: Bool
    public let presence: Presence
    public let message: String

    public init(schema: Int, removed: Bool, presence: Presence, message: String) {
        self.schema = schema
        self.removed = removed
        self.presence = presence
        self.message = message
    }
}

/// The runner commands the hand-over uses (the FREE 3 contract).
public enum HandoverCommands {
    public static let status = ["status", "--json"]
    /// Removes only the per-user agent; exit 0 removed or nothing to remove, 1 failed, 2 refused.
    public static let removeAgent = ["daemon", "uninstall", "--json"]
    /// Exists today, plain text.
    public static let installAgent = ["daemon", "install"]
    public static func signIn(registry: URL) -> [String] {
        ["auth", "login", "--registry-url", registry.absoluteString]
    }
    /// Exists today, plain text (no `--json`).
    public static let fullUninstall = ["uninstall", "--yes"]
}
