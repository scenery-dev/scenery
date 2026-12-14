import Foundation

/// The page-level actions the main window's toolbar shows at its trailing edge, in order.
public enum ToolbarAction: Equatable, CaseIterable {
    /// Refresh (scans this Mac again; also View > Refresh, Cmd-R).
    case refresh
    /// Teams mode, the tools list: the portal's share and request pages.
    case shareWithTeam, requestMcp
    /// A repository's catalog: Refresh Repository (Shift-Cmd-R) and the menu with Remove Repository….
    case refreshRepository, repositoryMenu
    /// The Marketplace page: Add Repository… (Shift-Cmd-N).
    case addRepository
    /// Status, when management is off (a full runner). Enable sync with Scenery stays in Settings and the View
    /// menu, as before.
    case status
}

/// What the main window's chrome shows for the current screen: its title and the toolbar's page actions.
extension AppModel {
    /// The window title: the current section's name, or the open tool's name on its page.
    public var windowTitle: String {
        if isStarting { return Copy.text(.appName) }
        switch route {
        case .welcome: return Copy.text(.windowTitleWelcome)
        case .status: return Copy.text(.windowTitleStatus)
        case .enableSync: return enable == nil ? Copy.text(.windowTitleWelcome) : Copy.text(.windowTitleEnable)
        case .restoreReport: return Copy.text(.windowTitleRestore)
        case .results:
            guard saved != nil else { return Copy.text(.windowTitleWelcome) }
            if let detail { return detail.name }
            if let catalogDetail, catalogShowing { return catalogDetail.item.name }
            if marketplacePageShowing { return Copy.text(.sidebarMarketplace) }
            if catalogShowing, let source = currentSource { return source.id }
            return sidebarSelection.title
        }
    }

    /// The toolbar's page actions for the current screen, leading to trailing. Each one is also in the menu bar
    /// with its shortcut (View menu); none is shown on Welcome, the Enable screen or a restore report.
    public var toolbarActions: [ToolbarAction] {
        guard resultsShowing else { return [] }
        var out: [ToolbarAction] = []
        if catalogShowing {
            if catalogDetail == nil { out += [.refreshRepository, .repositoryMenu] }
        } else if marketplacePageShowing {
            out.append(.addRepository)
        } else {
            let list = detail == nil && sidebarSelection != .needsYou && sidebarSelection != .archive
            if list && isTeamsMode { out += [.shareWithTeam, .requestMcp] }
            out.append(.refresh)
        }
        if toolbarTrailing == .status { out.append(.status) }
        return out
    }

    /// Whether a toolbar action can run now (the same rules as its menu item).
    public func toolbarActionEnabled(_ action: ToolbarAction) -> Bool {
        switch action {
        case .refresh: return canScanAgain
        case .shareWithTeam, .requestMcp: return true
        case .refreshRepository, .repositoryMenu: return canRefreshRepository
        case .addRepository: return canAddRepository
        case .status: return canUse(.status)
        }
    }
}
