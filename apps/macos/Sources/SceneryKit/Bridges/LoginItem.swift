import Foundation

/// Start at login. The system implementation (`SMAppService.mainApp`, macOS 13+, a no-op on 12) lives in the
/// app target (`SceneryApp/Bridges/SystemLoginItem.swift`); SceneryKit imports no ServiceManagement.
/// A failure is logged by the implementation and never shown or thrown.
public protocol LoginItemControlling: Sendable {
    func set(_ on: Bool)
}

/// The default: nothing at login (free mode, tests, previews).
public struct NoLoginItem: LoginItemControlling {
    public init() {}
    public func set(_ on: Bool) {}
}
