import Foundation
import os
import SceneryKit
import ServiceManagement

/// Start at login through `SMAppService.mainApp` (macOS 13+); a no-op on macOS 12. A failure is logged and
/// otherwise ignored: it is never shown and never stops anything.
struct SystemLoginItem: LoginItemControlling {
    private static let log = Logger(subsystem: "dev.scenery.mac", category: "login-item")

    /// Asking writes nothing.
    var isRegistered: Bool {
        guard #available(macOS 13.0, *) else { return false }
        let status = SMAppService.mainApp.status
        return status == .enabled || status == .requiresApproval
    }

    func set(_ on: Bool) {
        guard #available(macOS 13.0, *) else { return }
        let service = SMAppService.mainApp
        do {
            if on {
                // `.requiresApproval` is also what a user's own "off" in Login Items looks like: leave it alone.
                if service.status != .enabled && service.status != .requiresApproval { try service.register() }
            } else if service.status == .enabled || service.status == .requiresApproval {
                try service.unregister()
            }
        } catch {
            Self.log.error("start at login \(on ? "on" : "off", privacy: .public) failed: \(error.localizedDescription, privacy: .public)")
        }
    }
}
