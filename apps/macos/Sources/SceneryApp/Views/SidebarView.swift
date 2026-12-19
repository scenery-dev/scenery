import SceneryKit
import SwiftUI

/// The results screen's category list: a native source list (`SidebarList`) with arrow-key navigation. In free mode
/// the Marketplace and its repositories are rows of the same list. Settings is not here: it is its own window
/// (the app menu's Settings…, Cmd-,).
struct SidebarView: View {
    @ObservedObject var model: AppModel

    /// The one place the rows come from: `SidebarItems` for the order, `categoryCounts` for the numbers
    /// (the same source as the window subtitle).
    private var rows: [SidebarRowData] {
        let repositories = model.marketReport?.sources ?? []
        let counts = model.categoryCounts
        return SidebarItems.items(teamsMode: model.isTeamsMode, marketplaceVisible: model.marketplaceVisible,
                                  repositories: repositories).map { item in
            let count = SidebarItems.count(item, categoryCounts: counts, repositories: repositories)
            let title = SidebarItems.title(item)
            var label = title
            if let count { label += ", " + (count == 1 ? Copy.text(.sidebarCountOne) : Copy.format(.sidebarCountMany, count)) }
            if case .repository(let id) = item, id != title { label += ", " + id }
            return SidebarRowData(
                item: item, title: title, symbol: SidebarItems.symbol(item), count: count,
                tooltip: { if case .repository(let id) = item { return id } else { return nil } }(),
                accessibilityLabel: label)
        }
    }

    private func select(_ item: SidebarItem) {
        switch item {
        case .category(let category): model.selectSidebar(.category(category))
        case .repository(let id): model.selectSidebar(.repository(id))
        case .addRepository: model.requestAddRepository()
        case .sectionHeader, .separator: break
        }
    }

    private func menu(_ item: SidebarItem) -> [SidebarMenuEntry] {
        guard case .repository(let id) = item, let source = model.marketReport?.sources.first(where: { $0.id == id })
        else { return [] }
        var entries: [SidebarMenuEntry] = []
        if source.webURL != nil {
            entries.append(SidebarMenuEntry(title: Copy.text(.viewOnGitHub), linksOut: true) { ExternalLinks.openRepository(source) })
        }
        entries.append(SidebarMenuEntry(title: Copy.text(.refreshRepository), enabled: !model.isBusy) {
            Task { await model.refreshRepository(id) }
        })
        entries.append(SidebarMenuEntry(title: Copy.text(.removeRepositoryMenu), enabled: !model.isBusy) {
            model.requestRemoveRepository(id)
        })
        return entries
    }

    var body: some View {
        // The list scrolls above the footer; the footer is never part of the list, so it stays at any window height.
        VStack(spacing: 0) {
            SidebarList(rows: rows, selected: SidebarItems.item(for: model.sidebarTarget), onSelect: select, menu: menu,
                        accessibilityTitle: Copy.text(.sidebarLabel), opaque: Self.drawsOpaque)
            Rectangle().fill(Theme.hairline).frame(height: Theme.Metric.hairline)
            AccountFooterView(model: model)
        }
        .background(Self.drawsOpaque ? Theme.sidebar : Color.clear)
    }

    /// Only the snapshot tool needs an opaque fill; the window keeps the split view's sidebar vibrancy.
    private static var drawsOpaque: Bool {
        #if DEBUG
        return SnapshotRenderer.isDrawing
        #else
        return false
        #endif
    }
}

#if DEBUG
/// The sidebar and the screen side by side. The real window builds the same
/// split with an `NSSplitViewController`; this is what the snapshot tool draws.
struct ShellPreview: View {
    @ObservedObject var model: AppModel

    var body: some View {
        HStack(spacing: 0) {
            if model.resultsShowing {
                SidebarView(model: model).frame(width: WindowShell.sidebarWidth)
                Rectangle().fill(Theme.hairline).frame(width: Theme.Metric.hairline)
            }
            RootView(model: model)
        }
    }
}
#endif
