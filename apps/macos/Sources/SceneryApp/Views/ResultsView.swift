import SceneryKit
import SwiftUI

struct ResultsView: View {
    @ObservedObject var model: AppModel
    let scan: SavedScan
    private var isBusy: Bool { model.isBusy }
    private var saveFailed: Bool { model.saveFailed }
    /// The tool table's sort: Name, ascending, until a header is clicked.
    @State private var sort: TableSort = (column: "name", ascending: true)

    var body: some View {
        let inventory = scan.snapshot.inventory
        GeometryReader { geo in
            if showsToolTable {
                toolTablePage(model.listedRows, width: geo.size.width)
            } else {
            let contentWidth = max(0, geo.size.width - 2 * Theme.Metric.pagePadding)
            // Lists read in a capped column, leading-aligned like the detail page.
            let listWidth = min(contentWidth, PageMetric.listColumn)
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                    if model.marketplacePageShowing {
                        MarketplaceView(model: model, width: listWidth)
                    } else if let catalogDetail = model.catalogDetail, model.catalogShowing {
                        CatalogDetailView(
                            detail: catalogDetail, isBusy: isBusy, onBack: model.closeDetail,
                            onOpen: { model.showCatalogDetail($0) },
                            onInstall: { ids in Task { await model.install(ids) } },
                            onUpdate: { ids in Task { await model.update(ids) } },
                            onUninstall: { ids in model.requestUninstall(ids) },
                            undoFor: { id in model.installUndo[id] == nil ? nil : { Task { await model.undoInstall(id) } } },
                            plan: model.currentPluginPlan, planLoading: model.pluginPlanLoading, planError: model.pluginPlanError,
                            results: model.pluginResults[catalogDetail.item.id] ?? [],
                            resultsAfterUpdate: model.pluginResultsAfterUpdate[catalogDetail.item.id] ?? false,
                            cardAction: model.pluginCardAction,
                            onRunPluginAction: { action in Task { await model.runPluginCardAction(action) } },
                            width: contentWidth) {
                            PageBanners(model: model)
                            if model.lastSummary != nil || model.actionMessage != nil {
                                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                                 onDismiss: model.dismissSummary)
                            }
                        }
                    } else if model.catalogShowing, let source = model.currentSource {
                        CatalogView(model: model, source: source, width: listWidth)
                    } else if let detail = model.detail {
                        ItemDetailView(detail: detail, isBusy: isBusy, width: contentWidth,
                                       removeTitle: model.removeTitle(detail.ids), onBack: model.closeDetail,
                                       onAction: perform(detail.ids), onReveal: { model.showPathInFinder($0) },
                                       showSyncUnavailable: model.syncUnavailableNoticeVisible) {
                            PageBanners(model: model)
                            if model.lastSummary != nil || model.actionMessage != nil {
                                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                                 onDismiss: model.dismissSummary)
                            }
                            useCopyNotice
                            removeNotice
                        }
                    } else if model.sidebarSelection == .needsYou {
                        actionNeeded(listWidth)
                    } else if model.sidebarSelection == .archive {
                        ArchiveView(model: model, width: listWidth)
                    } else {
                        emptyPage(inventory, width: listWidth)
                    }
                }
                .padding(Theme.Metric.pagePadding)
                .frame(width: geo.size.width, alignment: .topLeading)
            }
            }
        }
    }

    /// All tools and the kind lists show the native table (when there are rows to list).
    private var showsToolTable: Bool {
        let other = model.marketplacePageShowing || (model.catalogDetail != nil && model.catalogShowing)
            || (model.catalogShowing && model.currentSource != nil) || model.detail != nil
            || model.sidebarSelection == .needsYou || model.sidebarSelection == .archive
        guard !other, model.saved != nil else { return false }
        return !model.listRows(model.listedRows).isEmpty
    }

    /// The progress line beside a page's title while a run is going.
    private var busyText: String? { isBusy ? (model.progress ?? Copy.text(.scanning)) : nil }

    /// All tools and the kind lists: the notices above, then the table flush to the content area (the title and
    /// the count with its scan time are in the window's title bar, Refresh and the portal links in the toolbar).
    /// The notices above a list (also above its empty state).
    @ViewBuilder private var listNotices: some View {
        BusyLine(text: busyText)
        PageBanners(model: model)
        if model.lastSummary != nil || model.actionMessage != nil {
            ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
        }
        useCopyNotice
        removeNotice
        if model.syncUnavailableNoticeVisible {
            Text(Copy.text(.syncStateUnavailable))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .warning)
        }
        AdoptionReportCard(model: model)
    }

    private func emptyPage(_ inventory: Inventory, width: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            listNotices
            emptyList(inventory)
            footer
        }
        .frame(width: width, alignment: .leading)
    }

    private func toolTablePage(_ live: [RowPresentation], width: CGFloat) -> some View {
        let list = model.listRows(live)
        let margin: CGFloat = 8
        let tableWidth = width - 2 * margin
        let full = ToolColumns.allTools(teamsMode: model.isTeamsMode, minimum: false, anyRemovedRow: false)
        let fixed = full.compactMap(\.width).reduce(0, +)
        let columns = ToolColumns.allTools(teamsMode: model.isTeamsMode, minimum: tableWidth - fixed < 200,
                                           anyRemovedRow: list.contains { $0.isRemoved })
        let rows = sorted(Self.tableRows(list, teamsMode: model.isTeamsMode))
        return VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                listNotices
            }
            .padding(.horizontal, Theme.Metric.pagePadding)
            ToolTable(columns: columns, rows: rows, selection: $model.selection, sort: $sort,
                      onOpen: { ids in if let id = ids.first { model.showDetail(id) } },
                      onDelete: { Task { if await !model.removeSelected() { NSSound.beep() } } },
                      menu: { ids in model.menuEntries(for: ids) },
                      onPerform: { action, ids in Task { await model.performRowAction(action, ids: ids) } },
                      headerHelp: model.isTeamsMode ? [:] : ["check": Copy.text(.basicCheckScope)],
                      accessibilityTitle: model.windowTitle)
                .padding(.horizontal, margin)
            footer
                .padding(.horizontal, Theme.Metric.pagePadding)
        }
        .frame(width: width, alignment: .leading)
    }

    private func sorted(_ rows: [ToolTableRow]) -> [ToolTableRow] {
        rows.enumerated().sorted { a, b in
            let order = a.element.sortText(sort.column).localizedStandardCompare(b.element.sortText(sort.column))
            if order == .orderedSame {
                let byName = a.element.name.localizedStandardCompare(b.element.name)
                return byName == .orderedSame ? a.offset < b.offset : byName == .orderedAscending
            }
            return sort.ascending ? order == .orderedAscending : order == .orderedDescending
        }.map(\.element)
    }

    /// The table's rows: a tool on this Mac, or one just removed (muted, Removed, with Undo).
    static func tableRows(_ list: [ListRow], teamsMode: Bool) -> [ToolTableRow] {
        func symbol(_ kind: ItemKind) -> String {
            switch kind {
            case .skill: return "sparkles"
            case .mcp: return "server.rack"
            case .plugin: return "puzzlepiece.extension"
            case .unknown: return "questionmark.square"
            }
        }
        return list.map { entry in
            switch entry.content {
            case .tool(let row):
                var cells: [String: TableCellValue] = [
                    "name": .name(row.name, symbol: symbol(entry.kind)),
                    "kind": .text(row.kindLabel, secondary: true, truncation: .byTruncatingTail),
                    "where": .text(row.whereText, secondary: false, truncation: .byTruncatingMiddle),
                    "status": .status(row.status),
                ]
                if !teamsMode { cells["check"] = .status(row.check) }
                let announcement = [row.name, row.kindLabel, row.status.word, teamsMode ? "" : row.check.word]
                    .filter { !$0.isEmpty }.joined(separator: ", ")
                return ToolTableRow(id: row.id, cells: cells, accessibilityLabel: announcement,
                                moreLabel: Copy.format(.moreActionsFor, row.name), name: row.name)
            case .removed(let removed):
                let row = removed.row
                let cells: [String: TableCellValue] = [
                    "name": .name(row.name, symbol: symbol(entry.kind)),
                    "kind": .text(row.kindLabel, secondary: true, truncation: .byTruncatingTail),
                    "where": .text(row.whereText, secondary: true, truncation: .byTruncatingMiddle),
                    "status": .status(removed.status),
                    "check": .empty,
                ]
                return ToolTableRow(
                    id: removed.id, cells: cells,
                    accessibilityLabel: "\(removed.name), \(Copy.text(.removedState))",
                    moreLabel: Copy.format(.moreActionsFor, row.name), dimmed: true, selectable: false,
                    button: RowButton(title: Copy.text(.undo), accessibilityLabel: Copy.format(.undoRemoveNamed, removed.name),
                                      action: .undo, enabled: removed.canUndo),
                    name: row.name)
            }
        }
    }

    /// Action needed: the title, how many tools, the notices, then one row per tool (or a calm empty state).
    @ViewBuilder private func actionNeeded(_ width: CGFloat) -> some View {
        let rows = model.actionNeededRows
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            PageHeader(title: Copy.text(.actionNeededTitle),
                       subtitle: rows.count == 1 ? Copy.text(.actionNeededCountOne)
                           : Copy.format(.actionNeededCountMany, rows.count),
                       width: width, busyText: busyText)
            PageBanners(model: model)
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
            }
            useCopyNotice
            removeNotice
            if rows.isEmpty {
                EmptyStateCard(symbol: "tray", line: Copy.text(.actionNeededEmpty), hint: nil)
            } else {
                ActionNeededTable(rows: rows, showsCheck: !model.isTeamsMode, width: width, isBusy: isBusy,
                                  onOpen: { row in if let id = row.ids.first { model.showDetail(id) } }) { row in
                    Task { await model.performActionNeeded(row) }
                }
            }
        }
        .frame(width: width, alignment: .leading)
    }

    /// The empty list (no tool of this kind, or nothing on this Mac).
    @ViewBuilder private func emptyList(_ inventory: Inventory) -> some View {
        if ResultsSections.visible(inventory).items.isEmpty {
            EmptyStateCard(symbol: "tray", line: Copy.text(.emptyInventory))
        } else {
            EmptyStateCard(symbol: SidebarItems.symbol(.category(model.sidebarSelection)) ?? "tray",
                           line: Copy.format(.sidebarEmpty, model.sidebarSelection.title))
        }
    }

    /// What "Use this copy instead" did, under the title of the list and of the tool's page.
    @ViewBuilder private var useCopyNotice: some View {
        if let notice = model.useCopyNotice {
            UseCopyNoticeView(notice: notice, onShow: { model.showBackupInFinder($0) },
                              onPortal: { model.openUseCopyPortal() }, onDismiss: model.dismissSummary)
        }
    }

    /// What a clean Remove did, under the title of the list (the tool's page is gone by then).
    @ViewBuilder private var removeNotice: some View {
        if let notice = model.removeNotice {
            RemoveNoticeView(notice: notice, onPortal: { model.openRemovedInPortal() }, onArchive: { model.openArchive() },
                             onDismiss: model.dismissSummary)
        }
    }

    /// The same model calls for a row's buttons, its menus and the detail page; `ids` are every copy of the tool.
    private func perform(_ ids: [String]) -> (RowAction) -> Void {
        { action in
            if action == .details {
                if let id = ids.first { model.showDetail(id) }
            } else {
                // What asks first (Remove that cannot be undone, Add to Scenery, Turn on, Remove duplicate) asks.
                Task { await model.request(action, on: ids) }
            }
        }
    }

    /// Under the list: only the note that the scan could not be saved (the basic check's scope is the Check column
    /// header's tooltip, and the tool page's check section).
    private var footer: some View {
        Group {
            if saveFailed {
                Text(Copy.text(.saveFailedNote))
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
            }
        }
    }
}
