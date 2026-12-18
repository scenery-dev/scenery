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

    /// The window's subtitle, under its title: how many tools the page lists and how fresh that is. Empty on a tool's
    /// page, on Welcome, Status and the other full-page screens. The counts are the sidebar's.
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
        if marketplacePageShowing { return "" }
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
