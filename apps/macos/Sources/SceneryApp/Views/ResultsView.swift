import SceneryKit
import SwiftUI

struct ResultsView: View {
    @ObservedObject var model: AppModel
    let scan: SavedScan
    private var isBusy: Bool { model.isBusy }
    private var saveFailed: Bool { model.saveFailed }

    var body: some View {
        let inventory = scan.snapshot.inventory
        let rows = ResultsSections.rows(inventory, category: model.sidebarSelection,
                                        managementAllowed: model.managementAllowed,
                                        actionsAllowed: model.rowActionsAllowed, market: model.pluginMarketIndex,
                                        teamsMode: model.isTeamsMode, attention: model.syncAttention)
        GeometryReader { geo in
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
                        list(inventory, rows, width: listWidth)
                    }
                }
                .padding(Theme.Metric.pagePadding)
                .frame(width: geo.size.width, alignment: .topLeading)
            }
        }
    }

    /// The progress line beside a page's title while a run is going.
    private var busyText: String? { isBusy ? (model.progress ?? Copy.text(.scanning)) : nil }

    /// All tools and the kind lists: the title with when it was scanned, the notices, the counts line with
    /// Select all, then the rows. Refresh and the Teams portal links are in the toolbar.
    @ViewBuilder private func list(_ inventory: Inventory, _ rows: [RowPresentation], width: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            PageHeader(title: Copy.text(.resultsTitle), subtitle: ResultsModel.scannedText(inventory),
                       subtitleHelp: ResultsModel.scannedAbsolute(inventory), width: width, busyText: busyText)
            PageBanners(model: model)
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                 onDismiss: model.dismissSummary)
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
            countsLine(inventory)
            BulkBar(model: model)
            content(inventory, rows, width)
            footer
        }
        .frame(width: width, alignment: .leading)
    }

    /// "1 skill · 1 plugin · 1 MCP server", and Select all at its trailing end when a row can be ticked.
    private func countsLine(_ inventory: Inventory) -> some View {
        HStack(alignment: .center, spacing: 12) {
            Text(ResultsModel.countsLine(model.displayCounts ?? ResultsSections.displayCounts(inventory)))
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
            Spacer(minLength: 12)
            if !model.selectableIDs.isEmpty {
                SelectAllCheckbox(state: model.selectionState, onSelectAll: model.selectAll,
                                  onSelectNone: model.selectNone)
                    .disabled(isBusy)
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
                ActionNeededTable(rows: rows, width: width, isBusy: isBusy,
                                  onOpen: { row in if let id = row.ids.first { model.showDetail(id) } }) { row in
                    Task { await model.performActionNeeded(row) }
                }
            }
        }
        .frame(width: width, alignment: .leading)
    }

    @ViewBuilder private func content(_ inventory: Inventory, _ live: [RowPresentation], _ width: CGFloat) -> some View {
        let rows = model.listRows(live)
        if rows.isEmpty {
            if ResultsSections.visible(inventory).items.isEmpty {
                EmptyStateCard(symbol: "tray", line: Copy.text(.emptyInventory))
            } else {
                EmptyStateCard(symbol: SidebarView.symbols[model.sidebarSelection] ?? "tray",
                               line: Copy.format(.sidebarEmpty, model.sidebarSelection.title))
            }
        } else {
            ResultsTable(model: model, rows: rows, width: width, isBusy: isBusy) { action, row in
                perform(row.ids)(action)
            }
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

    private var footer: some View {
        VStack(alignment: .leading, spacing: 12) {
            if model.basicCheckFooterVisible {
                Text(Copy.text(.basicCheckScope))
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if saveFailed {
                Text(Copy.text(.saveFailedNote))
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
            }
        }
    }
}
