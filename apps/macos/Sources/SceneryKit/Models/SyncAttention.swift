import Foundation

/// `scenery sync attention --json`, schema 1: items that need the user.
/// Exit 0.
public struct SyncAttentionReport: Equatable, Decodable {
    public let signIn: SignInState
    /// RFC 3339; nil when the runner has not synced.
    public let lastSync: String?
    public let items: [SyncAttentionItem]
    /// How many items were left out of the list, when the runner says.
    public let skipped: Int?

    public init(signIn: SignInState, lastSync: String?, items: [SyncAttentionItem], skipped: Int? = nil) {
        self.signIn = signIn
        self.lastSync = lastSync
        self.items = items
        self.skipped = skipped
    }
}

public struct SyncAttentionItem: Equatable, Decodable, Identifiable {
    public let id: String
    public let kind: ItemKind
    public let name: String
    public let state: SyncState
    public let reason: String?

    public init(id: String, kind: ItemKind, name: String, state: SyncState, reason: String? = nil) {
        self.id = id
        self.kind = kind
        self.name = name
        self.state = state
        self.reason = reason
    }
}

/// `scenery sync now --json`. Exit 0 started, 1 the runner is not running;
/// both carry this body.
public struct SyncNowResult: Equatable, Decodable {
    public let started: Bool
    public let message: String

    public init(started: Bool, message: String) {
        self.started = started
        self.message = message
    }
}
