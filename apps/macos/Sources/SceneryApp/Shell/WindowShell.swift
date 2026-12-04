import AppKit
import Combine
import SceneryKit
import SwiftUI

/// The hand-built main window: unified toolbar (brand at the leading edge,
/// Status / Enable sync at the trailing edge) over an `NSSplitViewController`
/// with a native sidebar item and the screen. Nothing here sets an autosave
/// name, so the window, toolbar and split never write preferences.
/// A toolbar item that decides for itself whether it is enabled. AppKit re-validates toolbar items
/// on its own and re-enables one whose target answers its action, which would overwrite a flag set
/// by hand; `validate()` is the documented hook, so the answer always comes from `isAvailable`.
final class ValidatingToolbarItem: NSToolbarItem {
    var isAvailable: () -> Bool = { true }
    override func validate() { isEnabled = isAvailable() }
}

@MainActor
final class WindowShell: NSObject, NSToolbarDelegate {
    static let defaultSize = NSSize(width: 1100, height: 680)
    static let minimumSize = NSSize(width: 900, height: 560)
    static let sidebarWidth: CGFloat = 248
    static let sidebarMinWidth: CGFloat = 200

    private enum Item {
        static let back = NSToolbarItem.Identifier("scenery.back")
        static let brand = NSToolbarItem.Identifier("scenery.brand")
        static let status = NSToolbarItem.Identifier("scenery.status")
        static let enable = NSToolbarItem.Identifier("scenery.enable")
    }

    let window: NSWindow
    private(set) var model: AppModel?
    private let split = NSSplitViewController()
    private var sidebarItem: NSSplitViewItem?
    private var toolbar: NSToolbar?
    private var subscription: AnyCancellable?
    private var backItem: ValidatingToolbarItem?
    private var statusButton: NSButton?
    private var enableButton: NSButton?
    /// The user hid the sidebar from the View menu; it stays hidden across screens.
    private var userCollapsed = false
    /// What the shell last set the sidebar to; a difference means the user dragged the divider.
    private var appliedCollapsed = true

    override init() {
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: Self.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        super.init()
        // The wordmark is the visible title; the text stays for the Window menu and VoiceOver.
        window.title = Copy.text(.appName)
        window.titleVisibility = .hidden
        window.isRestorable = false
        window.isReleasedWhenClosed = false
        window.contentMinSize = Self.minimumSize
    }

    func install(model: AppModel) {
        self.model = model
        let sidebar = NSSplitViewItem(sidebarWithViewController: NSHostingController(rootView: SidebarView(model: model)))
        sidebar.minimumThickness = Self.sidebarMinWidth
        sidebar.maximumThickness = 400
        sidebar.canCollapse = true
        sidebar.holdingPriority = NSLayoutConstraint.Priority(260)
        let content = NSSplitViewItem(viewController: NSHostingController(rootView: RootView(model: model)))
        content.minimumThickness = 500
        split.addSplitViewItem(sidebar)
        split.addSplitViewItem(content)
        sidebarItem = sidebar
        window.contentViewController = split
        window.setContentSize(Self.defaultSize)
        window.contentMinSize = Self.minimumSize
        split.splitView.setPosition(Self.sidebarWidth, ofDividerAt: 0)

        let toolbar = NSToolbar(identifier: "scenery.main")
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        toolbar.allowsUserCustomization = false
        toolbar.autosavesConfiguration = false
        self.toolbar = toolbar
        window.toolbar = toolbar
        window.toolbarStyle = .unified

        subscription = model.objectWillChange.sink { [weak self] _ in
            // `objectWillChange` fires before the change lands; read after it.
            DispatchQueue.main.async { self?.syncChrome() }
        }
        sidebar.isCollapsed = true
        appliedCollapsed = true
        syncChrome()
    }

    /// The sidebar can be shown or hidden on the results screen only.
    var sidebarAvailable: Bool { model?.resultsShowing == true }

    var sidebarCollapsed: Bool { sidebarItem?.isCollapsed ?? true }

    func toggleSidebar() {
        guard sidebarAvailable, let item = sidebarItem else { return }
        item.isCollapsed.toggle()
        appliedCollapsed = item.isCollapsed
        userCollapsed = item.isCollapsed
    }

    // MARK: Following the model

    func syncChrome() {
        guard let model, let item = sidebarItem else { return }
        let show = model.resultsShowing
        // Dragged shut (or open) by the user since the last sync: remember it.
        if show, item.isCollapsed != appliedCollapsed { userCollapsed = item.isCollapsed }
        if !show, !item.isCollapsed { item.isCollapsed = true }
        if show, item.isCollapsed, !userCollapsed { item.isCollapsed = false }
        appliedCollapsed = item.isCollapsed
        syncToolbarItems()
    }

    /// The trailing button the results header used to show: Enable sync, else Status.
    private var wantedTrailing: NSToolbarItem.Identifier? {
        switch model?.toolbarTrailing {
        case .enableSync: return Item.enable
        case .status: return Item.status
        case nil: return nil
        }
    }

    private func syncToolbarItems() {
        guard let toolbar, let model else { return }
        let wanted = wantedTrailing
        let current = toolbar.items.map(\.itemIdentifier)
        if current.last != wanted && !(wanted == nil && !current.contains(Item.status) && !current.contains(Item.enable)) {
            for (i, id) in current.enumerated().reversed() where id == Item.status || id == Item.enable {
                toolbar.removeItem(at: i)
            }
            if let wanted { toolbar.insertItem(withItemIdentifier: wanted, at: toolbar.items.count) }
        }
        // Re-run validation now: the model changed (a detail page opened or closed).
        backItem?.validate()
        toolbar.validateVisibleItems()
        statusButton?.isEnabled = !model.isBusy
        enableButton?.isEnabled = !model.isBusy
    }

    // MARK: NSToolbarDelegate

    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [Item.back, Item.brand, .flexibleSpace]
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [Item.back, Item.brand, .flexibleSpace, Item.status, Item.enable]
    }

    func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier,
                 willBeInsertedIntoToolbar flag: Bool) -> NSToolbarItem? {
        let item: NSToolbarItem = id == Item.back
            ? ValidatingToolbarItem(itemIdentifier: id) : NSToolbarItem(itemIdentifier: id)
        switch id {
        case Item.back:
            let back = item as! ValidatingToolbarItem
            back.isAvailable = { [weak self] in self?.model?.canGoBack ?? false }
            item.image = NSImage(systemSymbolName: "chevron.left", accessibilityDescription: Copy.text(.back))
            item.label = Copy.text(.back)
            item.paletteLabel = item.label
            item.toolTip = Copy.text(.back)
            item.target = self
            item.action = #selector(goBack)
            item.isEnabled = back.isAvailable()
            // Navigational items sit in the leading navigation group (macOS 13+);
            // older systems show the same bordered button.
            if #available(macOS 13.0, *) { item.isNavigational = true }
            if #available(macOS 15.0, *) { item.isBordered = true }
            backItem = back
        case Item.brand:
            let host = NSHostingView(rootView: BrandView())
            host.frame.size = host.fittingSize
            item.view = host
            item.label = Copy.text(.brandName)
            item.paletteLabel = Copy.text(.brandName)
        case Item.status:
            let button = makeButton(Copy.text(.statusButton), #selector(showStatus))
            statusButton = button
            item.view = button
            item.label = Copy.text(.statusButton)
            item.paletteLabel = item.label
        case Item.enable:
            let button = makeButton(Copy.text(.enableSync), #selector(openEnable))
            enableButton = button
            item.view = button
            item.label = Copy.text(.enableSync)
            item.paletteLabel = item.label
        default:
            return nil
        }
        return item
    }

    private func makeButton(_ title: String, _ action: Selector) -> NSButton {
        let button = NSButton(title: title, target: self, action: action)
        button.bezelStyle = .texturedRounded
        button.setAccessibilityLabel(title)
        button.isEnabled = !(model?.isBusy ?? false)
        return button
    }

    @objc private func goBack() { model?.closeDetail() }
    @objc private func showStatus() { model?.showStatus() }
    @objc private func openEnable() { model?.openEnable() }
}
