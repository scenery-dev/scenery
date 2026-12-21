import AppKit
import Combine
import SceneryKit

/// The `NSStatusItem` (Teams mode only) and its plain `NSMenu`. A thin AppKit adapter: every decision (what is
/// shown, the dot, the lines, what a click does) is `MenuBarModel`'s; this only mirrors it.
///
/// Free mode: the item exists exactly while `model.visible` is true and `sync()` removes it the moment that
/// turns false (sign out, Restore, any path), so a Mac that is not on Teams never has one.
@MainActor
final class MenuBarController: NSObject, NSMenuDelegate {
    private let model: MenuBarModel
    /// The Quit item goes through the normal terminate path (`applicationShouldTerminate`).
    private let quit: () -> Void
    /// The item went away while no window is showing (Teams mode ended elsewhere): the app must not linger unseen.
    private let onRemoved: () -> Void
    private var statusItem: NSStatusItem?
    private var menu: NSMenu?
    private var menuIsOpen = false
    private var shownBadge: Bool?
    private var subscription: AnyCancellable?

    init(model: MenuBarModel, quit: @escaping () -> Void, onRemoved: @escaping () -> Void) {
        self.model = model
        self.quit = quit
        self.onRemoved = onRemoved
        super.init()
    }

    /// While an item exists, closing the last window must not quit.
    var hasStatusItem: Bool { statusItem != nil }

    func start() {
        subscription = model.objectWillChange.sink { [weak self] _ in
            // `objectWillChange` fires before the change lands; read after it.
            DispatchQueue.main.async { self?.sync() }
        }
        sync()
    }

    /// Adds, updates or removes the item to match the model.
    func sync() {
        guard model.visible else {
            guard let item = statusItem else { return }
            model.stopObserving()
            NSStatusBar.system.removeStatusItem(item)
            statusItem = nil
            menu = nil
            shownBadge = nil
            menuIsOpen = false
            onRemoved()
            return
        }
        if statusItem == nil {
            let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
            let menu = NSMenu()
            menu.autoenablesItems = false
            menu.delegate = self
            item.menu = menu
            statusItem = item
            self.menu = menu
            model.startObserving()
        }
        updateButton()
        if menuIsOpen { rebuild() }
    }

    private func updateButton() {
        guard let button = statusItem?.button else { return }
        let badge = model.showsDot
        if shownBadge != badge {
            button.image = MenuBarIcon.image(badge: badge)
            shownBadge = badge
        }
        button.setAccessibilityLabel(model.accessibilityLabel)
        button.toolTip = model.accessibilityLabel
    }

    // MARK: NSMenuDelegate

    func menuNeedsUpdate(_ menu: NSMenu) {
        rebuild()
    }

    func menuWillOpen(_ menu: NSMenu) {
        menuIsOpen = true
        // Read the runner now; the menu shows what is known and refills when the read lands.
        Task { @MainActor in await model.reload() }
    }

    func menuDidClose(_ menu: NSMenu) {
        menuIsOpen = false
    }

    private func rebuild() {
        guard let menu else { return }
        menu.removeAllItems()
        for entry in model.entries {
            switch entry.kind {
            case .separator:
                menu.addItem(.separator())
            case .status:
                let item = NSMenuItem(title: VisibleText.escaped(entry.title), action: nil, keyEquivalent: "")
                item.isEnabled = false
                menu.addItem(item)
            case .tool:
                menu.addItem(toolLine(entry))
            case .more:
                let line = NSMenuItem(title: VisibleText.escaped(entry.title), action: nil, keyEquivalent: "")
                line.isEnabled = false
                menu.addItem(line)
            case .item, .needsYou:
                // "No action needed" has no item behind it: a plain disabled line.
                if entry.item == nil {
                    let line = NSMenuItem(title: VisibleText.escaped(entry.title), action: nil, keyEquivalent: "")
                    line.isEnabled = false
                    menu.addItem(line)
                } else {
                    menu.addItem(action(entry, #selector(itemClicked(_:)), represented: entry.item))
                }
            case .syncNow:
                menu.addItem(action(entry, #selector(syncNow)))
            case .openScenery:
                menu.addItem(action(entry, #selector(openScenery)))
            case .openPortal:
                let portal = action(entry, #selector(openPortal))
                portal.image = NSImage(systemSymbolName: "arrow.up.right", accessibilityDescription: nil)
                menu.addItem(portal)
            case .quit:
                menu.addItem(action(entry, #selector(quitApp)))
            }
        }
    }

    private func action(_ entry: MenuEntry, _ selector: Selector, represented: MenuItem? = nil) -> NSMenuItem {
        let item = NSMenuItem(title: VisibleText.escaped(entry.title), action: selector, keyEquivalent: entry.keyEquivalent)
        item.keyEquivalentModifierMask = .command
        item.target = self
        item.isEnabled = entry.enabled
        item.representedObject = represented
        return item
    }

    /// A tool line: the name, and its Status word at the right edge (a right tab stop, so it works on macOS 12).
    private func toolLine(_ entry: MenuEntry) -> NSMenuItem {
        let item = action(entry, #selector(itemClicked(_:)), represented: entry.item)
        let style = NSMutableParagraphStyle()
        style.tabStops = [NSTextTab(textAlignment: .right, location: Self.toolLineWidth)]
        let font = NSFont.menuFont(ofSize: 0)
        let text = NSMutableAttributedString(string: entry.title + "\t",
                                             attributes: [.font: font, .paragraphStyle: style])
        text.append(NSAttributedString(string: entry.detail, attributes: [
            .font: font, .paragraphStyle: style, .foregroundColor: NSColor.secondaryLabelColor]))
        item.attributedTitle = text
        item.setAccessibilityLabel((entry.item?.title ?? entry.title) + ", " + entry.detail)
        item.toolTip = entry.item.map { VisibleText.escaped($0.title) }
        return item
    }

    /// Where the Status word's right edge sits, in points from the line's start.
    private static let toolLineWidth: CGFloat = 250

    @objc private func itemClicked(_ sender: NSMenuItem) {
        guard let item = sender.representedObject as? MenuItem else { return }
        model.open(item)
    }

    @objc private func syncNow() { Task { @MainActor in await model.syncNow() } }
    @objc private func openScenery() { model.openScenery() }
    @objc private func openPortal() { model.openPortal() }
    @objc private func quitApp() { quit() }
}
