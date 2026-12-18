import AppKit
import Combine
import SceneryKit
import SwiftUI

/// The hand-built main window: a unified toolbar over an `NSSplitViewController` with a native sidebar and the
/// screen. The window title is the current section's name (`AppModel.windowTitle`); Back sits at the toolbar's
/// leading edge on a page, and the page's own actions (`AppModel.toolbarActions`: Refresh, the Teams portal links,
/// a catalog's Refresh and menu, Add Repository…, Status) at its trailing edge; each is also in the View menu.
/// Nothing here sets an autosave name, so the window, toolbar and split never write preferences.
@MainActor
final class WindowShell: NSObject, NSToolbarDelegate, NSWindowDelegate {
    static let defaultSize = NSSize(width: 1100, height: 680)
    static let minimumSize = NSSize(width: WelcomeWindowSizing.mainMinimumSize.width, height: WelcomeWindowSizing.mainMinimumSize.height)
    static let sidebarWidth: CGFloat = 240
    static let sidebarMinWidth: CGFloat = 200

    enum Item {
        static let back = NSToolbarItem.Identifier("scenery.back")
        static let refresh = NSToolbarItem.Identifier("scenery.refresh")
        static let share = NSToolbarItem.Identifier("scenery.share")
        static let requestMcp = NSToolbarItem.Identifier("scenery.request-mcp")
        static let refreshRepository = NSToolbarItem.Identifier("scenery.refresh-repository")
        static let repositoryMenu = NSToolbarItem.Identifier("scenery.repository-menu")
        static let status = NSToolbarItem.Identifier("scenery.status")

        static func of(_ action: ToolbarAction) -> NSToolbarItem.Identifier {
            switch action {
            case .refresh: return refresh
            case .shareWithTeam: return share
            case .requestMcp: return requestMcp
            case .refreshRepository: return refreshRepository
            case .repositoryMenu: return repositoryMenu
            case .status: return status
            }
        }
    }

    private static var drawsForSnapshot: Bool {
        #if DEBUG
        return SnapshotRenderer.isDrawing
        #else
        return false
        #endif
    }

    let window: NSWindow
    private(set) var model: AppModel?
    private let split = NSSplitViewController()
    private var sidebarItem: NSSplitViewItem?
    private var toolbar: NSToolbar?
    private var subscription: AnyCancellable?
    /// The user hid the sidebar from the View menu; it stays hidden across screens.
    private var userCollapsed = false
    /// What the shell last set the sidebar to; a difference means the user dragged the divider.
    private var appliedCollapsed = true
    /// The frame to give back when Welcome is left; set only while the shell has shrunk the window for Welcome.
    private var frameBeforeWelcome: NSRect?
    /// The user resized the window by hand while Welcome showed: the shell then leaves its size alone.
    private var userResizedOnWelcome = false

    override init() {
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: Self.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        super.init()
        // The section's name, set from the model; the app's name until the model is installed.
        window.title = Copy.text(.appName)
        window.titleVisibility = .visible
        window.isRestorable = false
        window.isReleasedWhenClosed = false
        window.contentMinSize = Self.minimumSize
        window.delegate = self
    }

    /// Welcome's minimum is its block (600 x 380), enforced here on a drag with the title bar and toolbar measured
    /// on the live window: AppKit's own `contentMinSize` turns into a frame minimum 20 points too tall for this
    /// window (it counted the toolbar twice), which snapped the fitted window back up, so Welcome sets none.
    func windowWillResize(_ sender: NSWindow, to frameSize: NSSize) -> NSSize {
        guard let preferred = model?.preferredContentSize, !sender.styleMask.contains(.fullScreen) else { return frameSize }
        let chrome = CGSize(width: sender.frame.width - sender.contentLayoutRect.width,
                            height: sender.frame.height - sender.contentLayoutRect.height)
        let content = WelcomeWindowSizing.clamped(
            CGSize(width: frameSize.width - chrome.width, height: frameSize.height - chrome.height), preferred: preferred)
        return NSSize(width: content.width + chrome.width, height: content.height + chrome.height)
    }

    func install(model: AppModel) {
        self.model = model
        let sidebarController = NSHostingController(rootView: SidebarView(model: model))
        // The system sidebar material (and on macOS 26 its glass) does not draw in `cacheDisplay`; the snapshot tool
        // gets a plain split item and the sidebar's own opaque `Theme.sidebar` fill instead.
        let sidebar = Self.drawsForSnapshot
            ? NSSplitViewItem(viewController: sidebarController)
            : NSSplitViewItem(sidebarWithViewController: sidebarController)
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
        let center = NotificationCenter.default
        center.addObserver(forName: NSWindow.didEndLiveResizeNotification, object: window, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                if self?.model?.preferredContentSize != nil { self?.userResizedOnWelcome = true }
            }
        }
        center.addObserver(forName: NSWindow.didExitFullScreenNotification, object: window, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.syncWindowSize() }
        }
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
        syncWindowSize()
    }

    /// Welcome is a small window sized to its text; every other screen has the saved/default frame and the 900 x 560
    /// minimum. `WelcomeWindowSizing` decides; a full-screen or hand-resized window keeps its size (the view centres).
    private func syncWindowSize() {
        guard let model else { return }
        let preferred = model.preferredContentSize
        let full = window.styleMask.contains(.fullScreen)
        // Welcome's minimum is enforced by `windowWillResize`, not here (see there).
        window.contentMinSize = preferred == nil ? Self.minimumSize : .zero
        switch WelcomeWindowSizing.action(preferred: preferred, isFullScreen: full,
                                          userResized: userResizedOnWelcome, shrunk: frameBeforeWelcome != nil) {
        case .none: break
        case .shrink(let size):
            let old = window.frame
            frameBeforeWelcome = old
            // AppKit adds the title bar and toolbar; then the window is put back on the old centre.
            window.setContentSize(size)
            var frame = window.frame
            frame.origin = NSPoint(x: old.midX - frame.width / 2, y: old.midY - frame.height / 2)
            if window.screen != nil { frame = window.constrainFrameRect(frame, to: window.screen) }
            window.setFrame(frame, display: true, animate: false)
        case .restore:
            if let saved = frameBeforeWelcome { window.setFrame(saved, display: true, animate: false) }
            frameBeforeWelcome = nil
        }
        if preferred == nil { userResizedOnWelcome = false }
    }

    /// The toolbar follows the screen: Back while there is a page to leave, then a flexible space and the page's
    /// actions. Items are swapped only when the set changes; their enabled state follows the model every time.
    private func syncToolbarItems() {
        guard let toolbar, let model else { return }
        if window.title != model.windowTitle { window.title = model.windowTitle }
        let titleVisibility: NSWindow.TitleVisibility = model.showsWindowTitle ? .visible : .hidden
        if window.titleVisibility != titleVisibility { window.titleVisibility = titleVisibility }
        if window.subtitle != model.windowSubtitle { window.subtitle = model.windowSubtitle }
        var wanted: [NSToolbarItem.Identifier] = model.canGoBack ? [Item.back] : []
        wanted.append(.flexibleSpace)
        wanted += model.toolbarActions.map(Item.of)
        if toolbar.items.map(\.itemIdentifier) != wanted {
            while !toolbar.items.isEmpty { toolbar.removeItem(at: toolbar.items.count - 1) }
            for (i, id) in wanted.enumerated() { toolbar.insertItem(withItemIdentifier: id, at: i) }
        }
        for item in toolbar.items {
            guard let action = model.toolbarActions.first(where: { Item.of($0) == item.itemIdentifier }) else { continue }
            item.isEnabled = model.toolbarActionEnabled(action)
            if action == .repositoryMenu, let menuItem = item as? NSMenuToolbarItem {
                menuItem.menu = repositoryMenu()
            }
        }
    }

    // MARK: NSToolbarDelegate

    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.flexibleSpace]
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [Item.back, .flexibleSpace] + ToolbarAction.allCases.map(Item.of)
    }

    func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier,
                 willBeInsertedIntoToolbar flag: Bool) -> NSToolbarItem? {
        switch id {
        case Item.back:
            let item = symbolItem(id, "chevron.left", Copy.text(.back), #selector(goBack))
            // Navigational items sit in the leading navigation group (macOS 13+).
            if #available(macOS 13.0, *) { item.isNavigational = true }
            return item
        case Item.refresh:
            return symbolItem(id, "arrow.clockwise", Copy.text(.toolbarRefreshLabel), #selector(refresh))
        case Item.share:
            return titledItem(id, Copy.text(.portalLinkShare), #selector(openShare), hint: true)
        case Item.requestMcp:
            return titledItem(id, Copy.text(.portalLinkRequestMcp), #selector(openRequestMcp), hint: true)
        case Item.refreshRepository:
            return symbolItem(id, "arrow.clockwise", Copy.text(.refreshRepository), #selector(refreshRepository))
        case Item.repositoryMenu:
            let item = NSMenuToolbarItem(itemIdentifier: id)
            item.image = NSImage(systemSymbolName: "ellipsis.circle",
                                 accessibilityDescription: Copy.text(.toolbarRepositoryMenu))
            item.label = Copy.text(.toolbarRepositoryMenu)
            item.paletteLabel = item.label
            item.toolTip = item.label
            item.showsIndicator = true
            item.menu = repositoryMenu()
            return item
        case Item.status:
            return titledItem(id, Copy.text(.statusButton), #selector(showStatus))
        default:
            return nil
        }
    }

    /// An icon button with its label for VoiceOver, the tooltip and the overflow menu.
    private func symbolItem(_ id: NSToolbarItem.Identifier, _ symbol: String, _ label: String,
                            _ action: Selector) -> NSToolbarItem {
        let item = NSToolbarItem(itemIdentifier: id)
        item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)
        item.label = label
        item.paletteLabel = label
        item.toolTip = label
        item.target = self
        item.action = action
        item.isBordered = true
        // The shell sets isEnabled from the model; AppKit's own validation would override it.
        item.autovalidates = false
        return item
    }

    /// A bordered button with a text title (sentence case).
    private func titledItem(_ id: NSToolbarItem.Identifier, _ title: String, _ action: Selector,
                            hint: Bool = false) -> NSToolbarItem {
        let item = NSToolbarItem(itemIdentifier: id)
        item.title = title
        item.label = title
        item.paletteLabel = title
        item.toolTip = hint ? title + " (" + Copy.text(.opensInBrowser) + ")" : nil
        item.target = self
        item.action = action
        item.isBordered = true
        // The shell sets isEnabled from the model; AppKit's own validation would override it.
        item.autovalidates = false
        return item
    }

    /// The catalog's menu: View on GitHub, then Remove Repository….
    private func repositoryMenu() -> NSMenu {
        let menu = NSMenu()
        guard let source = model?.currentSource else { return menu }
        if source.webURL != nil {
            let open = NSMenuItem(title: Copy.text(.viewOnGitHub), action: #selector(openOnGitHub), keyEquivalent: "")
            open.target = self
            menu.addItem(open)
            menu.addItem(.separator())
        }
        let remove = NSMenuItem(title: Copy.text(.removeRepositoryMenu), action: #selector(removeRepository),
                                keyEquivalent: "")
        remove.target = self
        menu.addItem(remove)
        return menu
    }

    @objc private func goBack() { model?.closeDetail() }
    @objc private func showStatus() { model?.showStatus() }
    @objc private func refresh() {
        guard let model, model.canScanAgain else { return }
        Task { @MainActor in await model.adoptAll() }
    }
    @objc private func openShare() { model?.openPortal(.shareSkills) }
    @objc private func openRequestMcp() { model?.openPortal(.requestMcp) }
    @objc private func refreshRepository() {
        guard let model, model.canRefreshRepository, let id = model.currentSource?.id else { return }
        Task { @MainActor in await model.refreshRepository(id) }
    }
    @objc private func openOnGitHub() {
        if let source = model?.currentSource { ExternalLinks.openRepository(source) }
    }
    @objc private func removeRepository() {
        guard let model, !model.isBusy, let id = model.currentSource?.id else { return }
        model.requestRemoveRepository(id)
    }
}
