import AppKit
import Combine
import SceneryKit
import SwiftUI

/// The tab controller of the Settings window: reports the pane that was selected.
@MainActor
private final class SettingsTabController: NSTabViewController {
    var onSelect: ((Int) -> Void)?

    override func tabView(_ tabView: NSTabView, didSelect tabViewItem: NSTabViewItem?) {
        super.tabView(tabView, didSelect: tabViewItem)
        onSelect?(selectedTabViewItemIndex)
    }
}

/// The Settings window (app menu > Settings…, Cmd-,): one toolbar pane per `SettingsPane` (General and Scenery for
/// Teams, or General, Account and Runner), 600 wide, titled with the selected pane's name and as tall as that pane's
/// content; Cmd-1... switch panes. One instance, brought to the front when it is already open. Minimize and zoom are
/// dimmed and the width is fixed. Like the main window it has no autosave name and no state restoration: opening it
/// writes nothing.
@MainActor
final class SettingsWindow: NSObject, NSWindowDelegate {
    static let width: CGFloat = 600
    static let defaultHeight: CGFloat = 320

    let window: NSWindow
    private weak var model: AppModel?
    private let tabs = SettingsTabController()
    private let selection = SettingsSelection(.general)
    private var shown: [SettingsPane] = []
    private var heights: [SettingsPane: CGFloat] = [:]
    private var subscription: AnyCancellable?

    init(model: AppModel) {
        self.model = model
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: NSSize(width: Self.width, height: Self.defaultHeight)),
            styleMask: [.titled, .closable],
            backing: .buffered, defer: false)
        super.init()
        window.isRestorable = false
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.collectionBehavior.insert(.fullScreenNone)
        tabs.tabStyle = .toolbar
        tabs.canPropagateSelectedChildViewControllerTitle = false
        tabs.onSelect = { [weak self] index in self?.selected(index) }
        window.contentViewController = tabs
        window.delegate = self
        syncPanes()
        // The Teams mode comes and goes (Connect, Sign out): the panes follow it.
        subscription = model.objectWillChange.sink { [weak self] _ in
            DispatchQueue.main.async { self?.syncPanes() }
        }
    }

    /// The pane the window is showing.
    var selectedPane: SettingsPane { selection.pane }

    /// Selects a pane by name (when the window has it).
    func select(_ pane: SettingsPane) {
        guard let index = shown.firstIndex(of: pane) else { return }
        tabs.selectedTabViewItemIndex = index
        selected(index)
    }

    /// Shows it (centred the first time) and reads the runner's state, as opening Settings always has.
    func show(firstTime: Bool) {
        syncPanes()
        if let pane = model?.requestedSettingsPane {
            select(pane)
            model?.requestedSettingsPane = nil
        }
        if firstTime { window.center() }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        report()
        if let model { Task { await model.settingsDidOpen() } }
    }

    // MARK: Panes

    private func syncPanes() {
        guard let model else { return }
        let wanted = SettingsPanes.panes(teamsMode: model.runnerControlsVisible)
        guard wanted != shown else { return }
        let keep = shown.indices.contains(tabs.selectedTabViewItemIndex) ? shown[tabs.selectedTabViewItemIndex] : nil
        for item in tabs.tabViewItems { tabs.removeTabViewItem(item) }
        shown = wanted
        for pane in wanted { tabs.addTabViewItem(item(for: pane, model: model)) }
        select(keep.flatMap { wanted.contains($0) ? $0 : nil } ?? wanted[0])
    }

    private func item(for pane: SettingsPane, model: AppModel) -> NSTabViewItem {
        let host = NSHostingController(rootView: paneView(pane, model: model))
        host.title = SettingsPanes.title(pane)
        let item = NSTabViewItem(viewController: host)
        item.label = SettingsPanes.title(pane)
        item.identifier = pane.rawValue
        item.image = NSImage(systemSymbolName: SettingsPanes.symbol(pane), accessibilityDescription: item.label)
        return item
    }

    private func paneView(_ pane: SettingsPane, model: AppModel) -> AnyView {
        AnyView(SettingsPage(model: model, pane: pane, selection: selection,
                             onHeight: { [weak self] h in self?.paneHeight(pane, h) }) {
            SettingsPaneBody(model: model, pane: pane)
        })
    }

    private func selected(_ index: Int) {
        guard shown.indices.contains(index) else { return }
        let pane = shown[index]
        selection.pane = pane
        window.title = SettingsPanes.title(pane)
        fit(pane)
    }

    private func paneHeight(_ pane: SettingsPane, _ height: CGFloat) {
        guard height > 0, heights[pane] != height else { return }
        heights[pane] = height
        if pane == selection.pane { fit(pane) }
    }

    /// The window is as tall as the selected pane's content (at most what the screen's visible area holds), its top
    /// edge where it was.
    private func fit(_ pane: SettingsPane) {
        let wanted = heights[pane] ?? Self.defaultHeight
        let limit = (window.screen ?? NSScreen.main)?.visibleFrame.height ?? 900
        let content = min(wanted, max(limit - 120, 240))
        let old = window.frame
        var frame = window.frameRect(forContentRect: NSRect(x: 0, y: 0, width: Self.width, height: content))
        frame.origin = NSPoint(x: old.minX, y: old.maxY - frame.height)
        guard frame != old else { return }
        window.setFrame(frame, display: true, animate: window.isVisible)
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
