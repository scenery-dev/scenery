import AppKit
import SceneryKit
import SwiftUI

/// The Settings window (app menu > Settings…, Cmd-,), per Apple's settings guidance: one instance, brought to
/// the front when it is already open; a single pane, so no toolbar and the title "Scenery Settings"; minimize
/// and zoom dimmed and a fixed width (its content scrolls). Closes with Cmd-W (Window > Close) like any window.
/// Like the main window it has no autosave name and no state restoration: opening it writes nothing.
@MainActor
final class SettingsWindow: NSObject, NSWindowDelegate {
    static let size = NSSize(width: 720, height: 640)

    let window: NSWindow
    private weak var model: AppModel?

    init(model: AppModel) {
        self.model = model
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: Self.size),
            styleMask: [.titled, .closable],
            backing: .buffered, defer: false)
        super.init()
        window.title = Copy.text(.settingsWindowTitle)
        window.isRestorable = false
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.collectionBehavior.insert(.fullScreenNone)
        window.contentViewController = NSHostingController(rootView: SettingsWindowView(model: model))
        window.setContentSize(Self.size)
        window.delegate = self
    }

    /// Shows it (centred the first time) and reads the runner's state, as opening Settings always has.
    func show(firstTime: Bool) {
        if firstTime { window.center() }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        report()
        if let model { Task { await model.settingsDidOpen() } }
    }

    private func report() {
        model?.settingsWindowChanged(open: window.isVisible, key: window.isKeyWindow)
    }

    func windowDidBecomeKey(_ notification: Notification) { report() }
    func windowDidResignKey(_ notification: Notification) { report() }
    func windowWillClose(_ notification: Notification) {
        model?.settingsWindowChanged(open: false, key: false)
    }
}
