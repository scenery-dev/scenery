import AppKit

/// How this launch started.
enum LaunchContext {
    /// The launch Apple event says the system opened the app as a login item. Only meaningful while the app is
    /// launching (call it from `applicationWillFinishLaunching`).
    @MainActor static var launchedAsLoginItem: Bool {
        guard let event = NSAppleEventManager.shared().currentAppleEvent,
              event.eventID == AEEventID(kAEOpenApplication),
              let value = event.paramDescriptor(forKeyword: AEKeyword(keyAEPropData)) else { return false }
        return value.enumCodeValue == OSType(keyAELaunchedAsLogInItem)
    }
}
