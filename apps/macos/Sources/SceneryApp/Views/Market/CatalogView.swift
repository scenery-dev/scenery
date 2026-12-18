import AppKit
import SceneryKit
import SwiftUI

/// A linked repository's catalog: the notices, then the native table (name, kind, description, check, status,
/// one small button and "..."). Selecting several rows and Tool > Install installs them together. The repository,
/// its commit and the download time are in the window's title bar; Refresh repository and the "..." menu (View on
/// GitHub, Remove repository…) are in the toolbar.
struct CatalogView: View {
    @ObservedObject var model: AppModel
    let source: MarketSource
    let width: CGFloat
    /// Name, ascending, until a header is clicked.
    @State private var sort: TableSort = (column: "name", ascending: true)

    var body: some View {
        let rows = model.catalogRows
        VStack(alignment: .leading, spacing: rows.isEmpty ? Theme.Metric.gapLarge : 0) {
            if rows.isEmpty {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) { notices }
                    .padding(.horizontal, Theme.Metric.pagePadding)
                    .padding(.top, Theme.Metric.pagePadding)
                if model.searchActive && !model.catalogRowsBeforeSearch.isEmpty {
                    SearchNoMatchesView(line: model.searchNoMatchLine)
                } else {
                    Spacer(minLength: 0)
                    empty
                    Spacer(minLength: 0)
                }
            } else {
                NoticeBlock { notices }
                table(rows)
            }
        }
        .frame(width: width, alignment: .leading)
        .frame(maxHeight: rows.isEmpty ? .infinity : nil)
    }

    @ViewBuilder private var notices: some View {
        BusyLine(text: model.isBusy ? (model.progress ?? Copy.text(.scanning)) : nil)
        PageBanners(model: model)
        if model.lastSummary != nil || model.actionMessage != nil {
            ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
        }
        if source.truncated {
            Text(Copy.format(.catalogTruncated, source.skillsFound))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .warning)
        }
    }

    /// Nothing Scenery can list: one quiet centred line, like the Archive's.
    private var empty: some View {
        VStack(spacing: 4) {
            Text(Copy.text(.catalogEmpty)).font(.system(size: 13)).foregroundColor(Theme.textSecondary)
            Text(Copy.text(.catalogEmptyHint)).font(.system(size: 11)).foregroundColor(Theme.textMuted)
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
    }

    private func table(_ list: [CatalogRow]) -> some View {
        let margin: CGFloat = 8
        let tableWidth = width - 2 * margin
        let wideFixed = ToolColumns.catalog(minimum: false).compactMap(\.width).reduce(0, +)
        let columns = ToolColumns.catalog(minimum: tableWidth - wideFixed < 200)
        let rows = Self.sorted(Self.tableRows(list, busy: model.isBusy), sort: sort)
        return ToolTable(
            columns: columns, rows: rows, selection: $model.marketSelection, sort: $sort,
            onOpen: { ids in if let id = ids.first { model.showCatalogDetail(id) } },
            onDelete: { NSSound.beep() },
            menu: { ids in model.catalogMenuEntries(for: ids) },
            onPerform: { action, ids in Task { await model.performCatalogAction(action, ids: ids) } },
            headerHelp: ["check": Copy.text(.basicCheckScope)],
            accessibilityTitle: model.windowTitle)
            .padding(.horizontal, margin)
    }

    /// The rows: name with its kind's symbol, kind, description (cut at the end, all of it on hover), the typed
    /// check and status, and the one button (Install, Install…, Update… or Undo).
    static func tableRows(_ list: [CatalogRow], busy: Bool) -> [ToolTableRow] {
        list.map { row in
            var cells: [String: TableCellValue] = [
                "name": .name(row.name, symbol: row.isPlugin ? ItemKind.plugin.symbolName : ItemKind.skill.symbolName),
                "kind": .text(row.kindText, secondary: true, truncation: .byTruncatingTail),
                "description": .text(row.description, secondary: true, truncation: .byTruncatingTail),
                "check": .status(row.check),
            ]
            cells["status"] = row.status.map(TableCellValue.status) ?? .empty
            var help: [String: String] = [:]
            if !row.description.isEmpty { help["description"] = row.description }
            if let reason = row.reason { help["status"] = reason }
            return ToolTableRow(
                id: row.id, cells: cells, accessibilityLabel: row.announcement,
                moreLabel: Copy.format(.moreActionsFor, row.name),
                button: row.button.map { button in
                    RowButton(title: button.title, accessibilityLabel: label(button, row.name),
                              action: action(button), enabled: !busy)
                },
                cellHelp: help, name: row.name)
        }
    }

    private static func action(_ button: CatalogButton) -> RowMenuAction {
        switch button {
        case .install, .installAsk: return .install
        case .update: return .row(.update)
        case .undo: return .undo
        }
    }

    private static func label(_ button: CatalogButton, _ name: String) -> String {
        switch button {
        case .install, .installAsk: return Copy.format(.catalogInstallNamed, name)
        case .update: return Copy.format(.catalogUpdateNamed, name)
        case .undo: return Copy.format(.undoInstallNamed, name)
        }
    }

    /// By the clicked column's text, then by name.
    static func sorted(_ rows: [ToolTableRow], sort: TableSort) -> [ToolTableRow] {
        rows.enumerated().sorted { a, b in
            let order = a.element.sortText(sort.column).localizedStandardCompare(b.element.sortText(sort.column))
            if order == .orderedSame {
                let byName = a.element.name.localizedStandardCompare(b.element.name)
                return byName == .orderedSame ? a.offset < b.offset : byName == .orderedAscending
            }
            return sort.ascending ? order == .orderedAscending : order == .orderedDescending
        }.map(\.element)
    }
}
