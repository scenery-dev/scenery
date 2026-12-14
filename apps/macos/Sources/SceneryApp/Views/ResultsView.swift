import SceneryKit
import SwiftUI

struct ResultsView: View {
    @ObservedObject var model: AppModel
    let scan: SavedScan
    let onScanAgain: () -> Void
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
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                    if model.settingsShowing {
                        SettingsView(model: model)
                    } else if model.marketplacePageShowing {
                        MarketplaceView(model: model)
                    } else if let catalogDetail = model.catalogDetail, model.catalogShowing {
                        CatalogDetailView(
                            detail: catalogDetail, isBusy: isBusy, onBack: model.closeDetail,
                            onOpen: { model.showCatalogDetail($0) },
                            onInstall: { ids in Task { await model.install(ids) } },
                            onUpdate: { ids in Task { await model.update(ids) } },
                            onUninstall: { ids in Task { await model.uninstall(ids) } },
                            plan: model.currentPluginPlan, planLoading: model.pluginPlanLoading, planError: model.pluginPlanError,
                            results: model.pluginResults[catalogDetail.item.id] ?? [],
                            resultsAfterUpdate: model.pluginResultsAfterUpdate[catalogDetail.item.id] ?? false,
                            cardAction: model.pluginCardAction,
                            onRunPluginAction: { action in Task { await model.runPluginCardAction(action) } }) {
                            if let error = model.error { RootView.errorBanner(model, error) }
                            if model.lastSummary != nil || model.actionMessage != nil {
                                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                                 onDismiss: model.dismissSummary)
                            }
                        }
                    } else if model.catalogShowing, let source = model.currentSource {
                        CatalogView(model: model, source: source, width: contentWidth)
                    } else if let detail = model.detail {
                        ItemDetailView(detail: detail, isBusy: isBusy, onBack: model.closeDetail,
                                       onAction: perform(detail.ids),
                                       showSyncUnavailable: model.syncUnavailableNoticeVisible) {
                            if let error = model.error { RootView.errorBanner(model, error) }
                            if model.lastSummary != nil || model.actionMessage != nil {
                                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                                 onDismiss: model.dismissSummary)
                            }
                            useCopyNotice
                            removeNotice
                        }
                    } else {
                        titleRow(inventory)
                        Text(ResultsModel.countsLine(ResultsSections.displayCounts(inventory)))
                            .font(Theme.Font.small)
                            .foregroundColor(Theme.textMuted)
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
                                .scnNotice(tone: .orange)
                        }
                        AdoptionReportCard(model: model)
                        BulkBar(model: model)
                        content(inventory, rows, contentWidth)
                        footer
                    }
                }
                .padding(Theme.Metric.pagePadding)
                .frame(width: geo.size.width, alignment: .topLeading)
            }
        }
    }

    @ViewBuilder private func content(_ inventory: Inventory, _ rows: [RowPresentation], _ width: CGFloat) -> some View {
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
            RemoveNoticeView(notice: notice, onPortal: { model.openRemovedInPortal() }, onDismiss: model.dismissSummary)
        }
    }

    /// The same model calls for a row's buttons, its menus and the detail page; `ids` are every copy of the tool.
    private func perform(_ ids: [String]) -> (RowAction) -> Void {
        { action in
            if action == .remove {
                model.requestRemove(ids)
            } else if action == .details {
                if let id = ids.first { model.showDetail(id) }
            } else {
                Task { await model.perform(action, on: ids) }
            }
        }
    }

    private func titleRow(_ inventory: Inventory) -> some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(Copy.text(.resultsTitle))
                    .font(Theme.Font.pageTitle)
                    .kerning(Theme.Metric.pageTitleTracking)
                    .foregroundColor(Theme.text)
                    .lineLimit(1)
                Text(ResultsModel.scannedText(inventory))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .help(ResultsModel.scannedAbsolute(inventory))
            }
            Spacer(minLength: 12)
            if isBusy {
                ProgressView().controlSize(.small)
                Text(model.progress ?? Copy.text(.scanning))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
            }
            Button(action: onScanAgain) {
                HStack(spacing: 6) {
                    Image(systemName: "arrow.clockwise").accessibilityHidden(true)
                    Text(Copy.text(.refresh))
                }
            }
            .buttonStyle(ScnButtonStyle(.secondary))
            .disabled(isBusy)
        }
    }

    private func portalLink(_ title: CopyKey, _ page: PortalPage) -> some View {
        Button { model.openPortal(page) } label: {
            HStack(spacing: 6) {
                Text(Copy.text(title))
                Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
            }
        }
        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
        .accessibilityLabel(Copy.text(title))
        .accessibilityHint(Copy.text(.opensInBrowser))
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 12) {
            // Teams mode: sharing and requesting a server happen in the portal, so these are links to it.
            if model.isTeamsMode {
                HStack(spacing: 8) {
                    portalLink(.portalLinkShare, .shareSkills)
                    portalLink(.portalLinkRequestMcp, .requestMcp)
                }
            }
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
