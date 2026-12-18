import Foundation

/// The page-level actions the main window's toolbar shows at its trailing edge, in order.
public enum ToolbarAction: Equatable, CaseIterable {
    /// Refresh (scans this Mac again; also View > Refresh, Cmd-R).
    case refresh
    /// Teams mode, the tools list: the Portal menu (`PortalMenu.items`), links out to the portal.
    case portalMenu
    /// A repository's catalog: Refresh Repository (Shift-Cmd-R) and the "..." menu (View on GitHub, Remove
    /// Repository…). Add Repository… is the sidebar's row and the View menu (Shift-Cmd-N).
    case refreshRepository, repositoryMenu
    /// The bell: the Action needed popover. Last, so it sits just left of Search (or right-most with no Search).
    case actionNeededBell
}

/// What the main window's chrome shows for the current screen: its title and the toolbar's page actions.
extension AppModel {
    /// The window title: the current section's name, or the open tool's name on its page.
    public var windowTitle: String {
        if isStarting { return Copy.text(.appName) }
        switch route {
        case .welcome: return Copy.text(.windowTitleWelcome)
        case .uninstallOutcome: return Copy.text(.windowTitleRestore)
        case .enableSync: return enable == nil ? Copy.text(.windowTitleWelcome) : Copy.text(.windowTitleEnable)
        case .restoreReport: return Copy.text(.windowTitleRestore)
        case .results:
            guard saved != nil else { return Copy.text(.windowTitleWelcome) }
            if let detail { return detail.name }
            if let catalogDetail, catalogShowing { return catalogDetail.item.name }
            if catalogShowing, let source = currentSource { return source.id }
            return sidebarSelection.title
        }
    }

    /// The window's subtitle, under its title: how many tools the page lists and how fresh that is. Empty on a tool's
    /// page, on Welcome and the other full-page screens. The counts are the sidebar's.
    public var windowSubtitle: String {
        guard !isStarting, route == .results, let inventory = saved?.snapshot.inventory, detail == nil else { return "" }
        if catalogShowing {
            guard catalogDetail == nil, let source = currentSource else { return "" }
            let f = DateFormatter()
            f.dateStyle = .medium
            f.timeStyle = .short
            let downloaded = source.fetchedDate.map(f.string(from:)) ?? source.fetchedAt
            return Copy.format(.subtitleCatalog, count(source.items.count), String(source.commit.prefix(7)), downloaded)
        }
        switch sidebarSelection {
        case .needsYou:
            let n = needsYouCount
            return n == 0 ? Copy.text(.subtitleWaitNone)
                : n == 1 ? Copy.text(.subtitleWaitOne) : Copy.format(.subtitleWaitMany, n)
        case .archive:
            return count(archiveListRows.count)
        case .all, .skills, .plugins, .mcp:
            let counts = categoryCounts
            let text: String
            switch sidebarSelection {
            case .skills: text = (counts[.skills] ?? 0) == 1 ? Copy.text(.countSkillOne) : Copy.format(.countSkillMany, counts[.skills] ?? 0)
            case .plugins: text = (counts[.plugins] ?? 0) == 1 ? Copy.text(.countPluginOne) : Copy.format(.countPluginMany, counts[.plugins] ?? 0)
            case .mcp: text = (counts[.mcp] ?? 0) == 1 ? Copy.text(.countMcpOne) : Copy.format(.countMcpMany, counts[.mcp] ?? 0)
            default: text = count(counts[.all] ?? 0)
            }
            if isTeamsMode {
                // The runner's last sync (the menu bar's value); none known yet is the count alone.
                guard let synced = lastSync else { return text }
                return Copy.format(.subtitleSynced, text, ResultsModel.agoText(synced, now: now()) ?? "")
            }
            let ago = ResultsModel.agoText(inventory.scannedDate, now: now()) ?? inventory.scannedAt
            return Copy.format(.subtitleScanned, text, ago)
        }
    }

    private func count(_ n: Int) -> String { n == 1 ? Copy.text(.subtitleToolOne) : Copy.format(.subtitleToolMany, n) }

    /// The toolbar's page actions for the current screen, leading to trailing. Each one is also in the menu bar
    /// with its shortcut (View menu); none is shown on Welcome, the Enable screen or a restore report.
    public var toolbarActions: [ToolbarAction] {
        guard resultsShowing else { return [] }
        var out: [ToolbarAction] = []
        if catalogShowing {
            if catalogDetail == nil { out += [.refreshRepository, .repositoryMenu] }
        } else {
            out.append(.refresh)
            if isTeamsMode { out.append(.portalMenu) }
        }
        out.append(.actionNeededBell)
        return out
    }

    /// The Portal menu's items work (View menu entries follow the toolbar: Teams, on a tools list).
    /// Every Teams page of the main window: the lists, Action needed, the Archive and a tool's page.
    public var portalMenuAvailable: Bool { toolbarActions.contains(.portalMenu) }

    /// Whether a toolbar action can run now (the same rules as its menu item).
    public func toolbarActionEnabled(_ action: ToolbarAction) -> Bool {
        switch action {
        case .refresh: return canScanAgain
        case .portalMenu: return true
        case .refreshRepository, .repositoryMenu: return canRefreshRepository
        case .actionNeededBell: return true
        }
    }
}

extension AppModel {
    /// Whether the title shows in the title bar. Welcome's is empty (the block already says "Scenery"); the title
    /// itself stays set, for VoiceOver and the Window menu.
    public var showsWindowTitle: Bool { preferredContentSize == nil }

    /// The content size the main window wants on this screen: Welcome is a small text-only window sized to its
    /// block; every other screen uses the shell's saved/default frame and its minimum (nil).
    public var preferredContentSize: CGSize? {
        !isStarting && route == .welcome ? WelcomeWindowSizing.welcomeSize : nil
    }
}

/// What the shell does to the window frame when the screen changes. Kept pure so the rules are tested.
public enum WelcomeWindowSizing {
    public static let welcomeSize = CGSize(width: 600, height: 380)

    /// The main window's minimum content size on every screen but Welcome.
    public static let mainMinimumSize = CGSize(width: 900, height: 560)

    /// The smallest content size the window may be dragged to: Welcome's own block size, else the main minimum.
    public static func minimumContentSize(preferred: CGSize?) -> CGSize { preferred ?? mainMinimumSize }

    /// A content size a drag asks for, raised to the minimum.
    public static func clamped(_ size: CGSize, preferred: CGSize?) -> CGSize {
        let minimum = minimumContentSize(preferred: preferred)
        return CGSize(width: max(size.width, minimum.width), height: max(size.height, minimum.height))
    }

    public enum Action: Equatable { case none, shrink(CGSize), restore }

    /// `preferred` is `AppModel.preferredContentSize`; `shrunk` is whether the shell has already shrunk the window
    /// (and so holds a frame to restore). A full-screen or user-resized window is never resized on entering Welcome
    /// (the block is centred instead), and a restore waits until the window is out of full screen.
    public static func action(preferred: CGSize?, isFullScreen: Bool, userResized: Bool, shrunk: Bool) -> Action {
        if let preferred {
            return isFullScreen || userResized || shrunk ? .none : .shrink(preferred)
        }
        return shrunk && !isFullScreen ? .restore : .none
    }
}

/// When the main window first appears on a normal launch: once the launch route is known (the app watches
/// `isStarting`), so a window that will be Welcome-sized is never shown at the full size first; a slow check still
/// shows one after `cap` seconds.
public enum LaunchReveal {
    public static let cap: TimeInterval = 1.5

    /// What a Dock click, Finder open or Spotlight open does while the app runs without a window.
    public enum Reopen: Equatable {
        /// The launch has not decided the window's size yet: leave it to the pending reveal (showing it now would
        /// draw it big and then shrink it).
        case waitForReveal
        case showNow
    }

    public static func reopen(isStarting: Bool) -> Reopen { isStarting ? .waitForReveal : .showNow }
}

/// One link out of the toolbar's Portal menu (also in the View menu).
public struct PortalMenuItem: Equatable {
    public let title: String
    public let page: PortalPage
    /// The SF Symbol drawn beside it: it leaves the app.
    public let symbol: String
}

public enum PortalMenu {
    public static var title: String { Copy.text(.portalMenuTitle) }

    public static var items: [PortalMenuItem] {
        [PortalMenuItem(title: Copy.text(.portalOpenMyTools), page: .mySkills, symbol: "arrow.up.right"),
         PortalMenuItem(title: Copy.text(.portalLinkShare), page: .shareSkills, symbol: "arrow.up.right"),
         PortalMenuItem(title: Copy.text(.portalLinkRequestMcp), page: .requestMcp, symbol: "arrow.up.right")]
    }
}
