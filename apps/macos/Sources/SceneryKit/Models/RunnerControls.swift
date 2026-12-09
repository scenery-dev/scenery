import Foundation

/// The result of one check in `scenery doctor --json`. Not the scan's
/// `CheckStatus` (Inventory.swift).
public enum DoctorStatus: String, Codable {
    case ok, warn, fail, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

public struct DoctorCheck: Codable, Equatable {
    public let id: String
    public let status: DoctorStatus
    /// Plain words, `~`-masked by the runner; shown as given.
    public let detail: String

    public init(id: String, status: DoctorStatus, detail: String) {
        self.id = id
        self.status = status
        self.detail = detail
    }
}

/// `scenery doctor --json`, schema 1. Exit 0. Never assume a check count:
/// the two Claude Code checks appear only when its entry exists.
public struct DoctorReport: Codable, Equatable {
    public let schema: Int
    public let runnerVersion: String
    public let registry: String
    public let checks: [DoctorCheck]
    /// `~`-masked paths, or "(unavailable)".
    public let stateDir: String?
    public let stateDb: String?
    public let socket: String?

    public init(schema: Int, runnerVersion: String, registry: String, checks: [DoctorCheck],
                stateDir: String? = nil, stateDb: String? = nil, socket: String? = nil) {
        self.schema = schema
        self.runnerVersion = runnerVersion
        self.registry = registry
        self.checks = checks
        self.stateDir = stateDir
        self.stateDb = stateDb
        self.socket = socket
    }
}

public struct SyncInstallation: Codable, Equatable {
    public let installationId: String?
    public let installedAt: String?
    public let skillId: String
    public let source: String?
    public let status: String
    public let version: String?

    public init(installationId: String? = nil, installedAt: String? = nil, skillId: String, source: String? = nil,
                status: String, version: String? = nil) {
        self.installationId = installationId
        self.installedAt = installedAt
        self.skillId = skillId
        self.source = source
        self.status = status
        self.version = version
    }
}

/// `scenery sync status --json`, schema 1. (The decoder turns the keys of
/// `syncState` into camel case too.)
public struct SyncStatusReport: Codable, Equatable {
    public let schema: Int
    public let syncState: [String: String]
    public let installations: [SyncInstallation]

    public init(schema: Int, syncState: [String: String], installations: [SyncInstallation]) {
        self.schema = schema
        self.syncState = syncState
        self.installations = installations
    }

    /// Organization tools whose install ended in an error.
    public var toolErrorCount: Int { installations.filter { $0.status == "error" }.count }
}

public enum RestartReason: String, Codable {
    case restarted, brew, failed, unknown
    case notInstalled = "not_installed"

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// `scenery daemon restart --json`. Exit 0 restarted, 1 failed, 2 refused
/// (a refusal as root has reason `failed`): judge by `exitCode`.
public struct RestartResult: Codable, Equatable {
    public let schema: Int
    public let restarted: Bool
    public let running: Bool
    public let reason: RestartReason
    public let installKind: InstallKind?
    public let message: String
    /// Not in the JSON; set by the client.
    public var exitCode: Int32 = 0

    enum CodingKeys: String, CodingKey { case schema, restarted, running, reason, installKind, message }

    public init(schema: Int, restarted: Bool, running: Bool, reason: RestartReason, installKind: InstallKind?,
                message: String, exitCode: Int32 = 0) {
        self.schema = schema
        self.restarted = restarted
        self.running = running
        self.reason = reason
        self.installKind = installKind
        self.message = message
        self.exitCode = exitCode
    }
}

/// `scenery auth logout --json`. Exit 0 (also when `signedOut` is false) or
/// 1 (its data could not be read).
public struct SignOutResult: Codable, Equatable {
    public let schema: Int
    public let signedOut: Bool
    public let sessionRevoked: Bool
    public let daemonNotified: Bool
    public let registry: String
    public let message: String
    /// Not in the JSON; set by the client.
    public var exitCode: Int32 = 0

    enum CodingKeys: String, CodingKey { case schema, signedOut, sessionRevoked, daemonNotified, registry, message }

    public init(schema: Int, signedOut: Bool, sessionRevoked: Bool, daemonNotified: Bool, registry: String,
                message: String, exitCode: Int32 = 0) {
        self.schema = schema
        self.signedOut = signedOut
        self.sessionRevoked = sessionRevoked
        self.daemonNotified = daemonNotified
        self.registry = registry
        self.message = message
        self.exitCode = exitCode
    }
}
