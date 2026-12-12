import Foundation

/// Where one found item stands with Scenery Teams sync (`sync.state` on an
/// inventory item). A value this app does not know decodes to `.unknown`.
public enum SyncState: String, Codable, Equatable {
    case synced
    case inReview = "in_review"
    case approved, rejected, held, blocked, failed, tracked
    /// An own skill the user turned off. While it is off its `ItemSync.own`
    /// is false, so offer "Turn on" from this state, not from `own`.
    case turnedOff = "turned_off"
    case notSent = "not_sent"
    case unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}

/// `sync` on an inventory item (Teams mode only).
public struct ItemSync: Codable, Equatable {
    public let state: SyncState
    /// Why the item is held, blocked or failed (machine-readable, e.g. `slug_collision`).
    public let reason: String?
    public let skillId: String?
    public let discoveryId: String?
    public let requestId: String?
    /// The skill is the user's own and Scenery keeps it in sync. False while
    /// it is turned off (`state == .turnedOff`).
    public let own: Bool

    public init(state: SyncState, reason: String? = nil, skillId: String? = nil, discoveryId: String? = nil,
                requestId: String? = nil, own: Bool) {
        self.state = state
        self.reason = reason
        self.skillId = skillId
        self.discoveryId = discoveryId
        self.requestId = requestId
        self.own = own
    }
}

/// `sign_in` in `scenery status --json`: whether the runner can read its
/// sign-in. A missing key (older runner) is nil on `RunnerStatus`, not a case.
public enum SignInState: String, Codable, Equatable {
    case ok, none, unreadable, locked, missing, unknown

    public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
}
