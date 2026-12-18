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
                toolTablePage(width: geo.size.width)
            } else if showsActionNeededTable {
                actionNeededPage(model.shownActionNeededRows, width: geo.size.width)
            } else if showsActionNeededEmpty {
                actionNeededEmptyPage(width: geo.size.width)
            } else if showsArchive {
                ArchiveView(model: model, width: geo.size.width)
            } else if let source = model.currentSource, showsCatalogTable {
                CatalogView(model: model, source: source, width: geo.size.width)
            } else {
            let contentWidth = max(0, geo.size.width - 2 * Theme.Metric.pagePadding)
            // Lists read in a capped column, leading-aligned like the detail page.
            let listWidth = min(contentWidth, PageMetric.listColumn)
            ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                    if let catalogDetail = model.catalogDetail, model.catalogShowing {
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
                            width: max(0, geo.size.width - 2 * Self.detailSide)) {
                            PageBanners(model: model)
                            if model.lastSummary != nil || model.actionMessage != nil {
                                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                                 onDismiss: model.dismissSummary)
                            }
                        }
                    } else if let detail = model.detail {
                        ItemDetailView(detail: detail, isBusy: isBusy, width: max(0, geo.size.width - 2 * Self.detailSide),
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
                    } else {
                        emptyPage(inventory, width: listWidth)
                    }
                }
                .padding(showsItemDetail
                    ? EdgeInsets(top: 12, leading: Self.detailSide, bottom: Theme.Metric.pagePadding,
                                 trailing: Self.detailSide)
                    : EdgeInsets(top: Theme.Metric.pagePadding, leading: Theme.Metric.pagePadding,
                                 bottom: Theme.Metric.pagePadding, trailing: Theme.Metric.pagePadding))
                .frame(width: geo.size.width, alignment: .topLeading)
            }
            // Review finding on Action needed opens the page at its basic check.
            .onAppear { scrollToCheckIfAsked(proxy) }
            .onChange(of: model.detailItemID) { _ in scrollToCheckIfAsked(proxy) }
            }
            }
        }
    }

    private func scrollToCheckIfAsked(_ proxy: ScrollViewProxy) {
        guard model.detailScrollsToCheck, model.detail != nil else { return }
        // After the page has laid out; asked for once.
        DispatchQueue.main.async {
            proxy.scrollTo(DetailMetric.checkAnchor, anchor: .top)
            model.detailScrollsToCheck = false
        }
    }

    /// A tool's page uses its own padding: 12 at the top, 28 at the sides.
    static let detailSide: CGFloat = 28

    private var showsItemDetail: Bool {
        if model.catalogDetail != nil && model.catalogShowing { return true }
        return model.detail != nil && !(model.catalogShowing && model.currentSource != nil)
    }

    /// A repository's catalog table (no item page open over it).
    private var showsCatalogTable: Bool { model.catalogShowing && model.currentSource != nil && model.catalogDetail == nil }

    /// Any page that takes the place of the sidebar's list.
    private var otherPageShowing: Bool {
        (model.catalogDetail != nil && model.catalogShowing)
            || (model.catalogShowing && model.currentSource != nil) || model.detail != nil
    }

    /// All tools and the kind lists show the native table (when there are rows to list).
    private var showsToolTable: Bool {
        let other = otherPageShowing || model.sidebarSelection == .needsYou || model.sidebarSelection == .archive
        guard !other, model.saved != nil else { return false }
        return !model.listRows(model.listedRowsBeforeSearch).isEmpty
    }

    /// The Archive: its own table page.
    private var showsArchive: Bool { !otherPageShowing && model.sidebarSelection == .archive }

    private var onActionNeeded: Bool { !otherPageShowing && model.sidebarSelection == .needsYou }

    /// Action needed with rows is the same native table.
    private var showsActionNeededTable: Bool { onActionNeeded && !model.actionNeededRows.isEmpty }

    /// Action needed with nothing in it.
    private var showsActionNeededEmpty: Bool { onActionNeeded && model.actionNeededRows.isEmpty }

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

    @ViewBuilder private func toolTablePage(width: CGFloat) -> some View {
        let list = model.shownListRows
        if list.isEmpty && model.searchActive {
            noMatchPage(width: width) { listNotices }
        } else {
            toolTablePage(list, width: width)
        }
    }

    /// The query matches no row on this page: the notices, then one quiet centred line naming the query, in place
    /// of the table. Used by every table page.
    private func noMatchPage<Notices: View>(width: CGFloat, @ViewBuilder notices: () -> Notices) -> some View {
        VStack(spacing: 0) {
            NoticeBlock { notices() }
            SearchNoMatchesView(line: model.searchNoMatchLine)
        }
        .frame(width: width, alignment: .leading)
        .frame(maxHeight: .infinity)
    }

    private func toolTablePage(_ list: [ListRow], width: CGFloat) -> some View {
        let margin: CGFloat = 8
        let tableWidth = width - 2 * margin
        let full = ToolColumns.allTools(teamsMode: model.isTeamsMode, minimum: false, anyRemovedRow: false)
        let fixed = full.compactMap(\.width).reduce(0, +)
        let columns = ToolColumns.allTools(teamsMode: model.isTeamsMode, minimum: tableWidth - fixed < 200,
                                           anyRemovedRow: list.contains { $0.isRemoved })
        let rows = sorted(Self.tableRows(list, teamsMode: model.isTeamsMode))
        return VStack(alignment: .leading, spacing: 0) {
            NoticeBlock { listNotices }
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

    /// Action needed: the notices, then the table, one row per tool that waits on the user (the title and the count
    /// are in the window's title bar).
    @ViewBuilder private func actionNeededPage(_ live: [ActionNeededRow], width: CGFloat) -> some View {
        if live.isEmpty && model.searchActive {
            noMatchPage(width: width) { actionNeededNotices }
        } else {
            actionNeededTablePage(live, width: width)
        }
    }

    private func actionNeededTablePage(_ live: [ActionNeededRow], width: CGFloat) -> some View {
        let margin: CGFloat = 8
        let rows = sorted(Self.actionNeededTableRows(live, teamsMode: model.isTeamsMode, busy: isBusy,
                                                     withMenu: Set(model.listedRowIDs)))
        let byID = Dictionary(live.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return VStack(alignment: .leading, spacing: 0) {
            NoticeBlock { actionNeededNotices }
            ToolTable(columns: ToolColumns.actionNeeded(teamsMode: model.isTeamsMode), rows: rows,
                      selection: $model.selection, sort: $sort,
                      onOpen: { ids in if let id = ids.first { model.showDetail(id) } },
                      onDelete: { Task { if await !model.removeSelected() { NSSound.beep() } } },
                      menu: { ids in model.menuEntries(for: ids) },
                      onPerform: { action, ids in
                          // The row's own button is the fix; every other entry is the row menu's.
                          if ids.count == 1, let row = ids.first.flatMap({ byID[$0] }), let button = row.button,
                             Self.menuAction(button) == action {
                              Task { await model.performActionNeeded(row) }
                          } else {
                              Task { await model.performRowAction(action, ids: ids) }
                          }
                      },
                      accessibilityTitle: model.windowTitle)
                .padding(.horizontal, margin)
        }
        .frame(width: width, alignment: .leading)
    }

    /// Nothing waits: one quiet centred line, no illustration and no button.
    private func actionNeededEmptyPage(width: CGFloat) -> some View {
        VStack(spacing: Theme.Metric.gapLarge) {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) { actionNeededNotices }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, Theme.Metric.pagePadding)
            Spacer(minLength: 0)
            Text(Copy.text(.actionNeededEmpty))
                .font(.system(size: 13))
                .foregroundColor(Theme.textSecondary)
                .multilineTextAlignment(.center)
            Spacer(minLength: 0)
        }
        .padding(.top, Theme.Metric.pagePadding)
        .frame(width: width)
        .frame(maxHeight: .infinity)
    }

    @ViewBuilder private var actionNeededNotices: some View {
        BusyLine(text: busyText)
        PageBanners(model: model)
        if model.lastSummary != nil || model.actionMessage != nil {
            ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
        }
        useCopyNotice
        removeNotice
    }

    /// The row menu action that stands for a row's visible button.
    static func menuAction(_ button: ActionNeededButton) -> RowMenuAction {
        switch button {
        case .details, .reviewFinding: return .row(.details)
        case .addToScenery: return .row(.manage)
        case .chooseCopy: return .row(.chooseCopy)
        case .compare: return .row(.compareCopy)
        case .openInPortal: return .row(.openInPortal)
        }
    }

    /// Action needed's table rows: name, kind, (Teams: Status), Why, and the fix as the row's button.
    static func actionNeededTableRows(_ list: [ActionNeededRow], teamsMode: Bool, busy: Bool,
                                      withMenu: Set<String>) -> [ToolTableRow] {
        list.map { row in
            var cells: [String: TableCellValue] = [
                "name": .name(row.name, symbol: symbol(row.kindLabel)),
                "kind": .text(row.kindLabel, secondary: true, truncation: .byTruncatingTail),
                // Teams: Status carries the dot, so Why is plain text. Free has no Status column, so Why keeps its dot.
                "why": teamsMode ? .text(row.why.word, secondary: false, truncation: .byTruncatingTail) : .status(row.why),
            ]
            if teamsMode { cells["status"] = .status(row.status) }
            let announcement = [row.name, row.kindLabel, teamsMode ? row.status.word : "", row.why.word]
                .filter { !$0.isEmpty }.joined(separator: ", ")
            // Opening a page runs nothing, so those buttons work while busy.
            let button = row.button.map { b in
                RowButton(title: b.title, accessibilityLabel: Copy.format(.rowButtonNamed, b.title, row.name),
                          action: menuAction(b), enabled: !busy || b == .details || b == .reviewFinding || b == .openInPortal)
            }
            return ToolTableRow(id: row.id, cells: cells, accessibilityLabel: announcement,
                                moreLabel: Copy.format(.moreActionsFor, row.name), button: button,
                                hasMenu: withMenu.contains(row.id), name: row.name)
        }
    }

    private static func symbol(_ kindLabel: String) -> String {
        switch kindLabel {
        case Copy.text(.kindSkill): return "sparkles"
        case Copy.text(.kindMcp): return "server.rack"
        case Copy.text(.kindPlugin): return "puzzlepiece.extension"
        default: return "questionmark.square"
        }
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

/// One quiet centred line when the toolbar search matches nothing on a table page; it names the query.
struct SearchNoMatchesView: View {
    let line: String

    var body: some View {
        VStack {
            Spacer(minLength: 0)
            Text(line)
                .font(.system(size: 13))
                .foregroundColor(Theme.textSecondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
            Spacer(minLength: 0)
        }
        .frame(maxHeight: .infinity)
    }
}
