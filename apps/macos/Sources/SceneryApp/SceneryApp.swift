import AppKit
import SceneryKit
import SwiftUI

/// AppKit lifecycle with a SwiftUI root view. A SwiftUI `WindowGroup`
/// autosaves its frame to `~/Library/Preferences/dev.scenery.mac.plist` the
/// moment the window opens (no opt-out before macOS 15), and launching the
/// app must create no file, so the window is made here without an autosave
/// name and without state restoration.
@main
enum SceneryApp {
    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.setActivationPolicy(.regular)
        withExtendedLifetime(delegate) { app.run() }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: NSWindow?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.appearance = NSAppearance(named: .darkAqua)
        NSApp.mainMenu = MainMenu.make()
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 560),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        window.title = Copy.text(.appName)
        window.isRestorable = false
        window.isReleasedWhenClosed = false
        window.backgroundColor = NSColor(Theme.background)
        window.contentView = NSHostingView(rootView: RootView().preferredColorScheme(.dark))
        window.center()
        window.makeKeyAndOrderFront(nil)
        self.window = window
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}
