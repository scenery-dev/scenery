import AppKit
import SceneryKit
import SwiftUI

/// The Archive: what was removed from this Mac and can be added back. The notices, then the native table (name,
/// kind, when it was removed, Add back and "..."), or one quiet centred line when nothing was removed. The title
/// and the count are in the window's title bar. The list is read when the page opens.
struct ArchiveView: View {
    @ObservedObject var model: AppModel
    let width: CGFloat
    /// Removed, newest first, until a header is clicked.
    @State private var sort: TableSort = (column: "removed", ascending: false)
    @State private var selection: Set<String> = []

    var body: some View {
        let all = model.archiveListRows
        let list = model.shownArchiveListRows
        let busy = model.isBusy
        let noMatch = model.searchActive && list.isEmpty && !all.isEmpty
        let showsTable = model.archiveError == nil && model.archive != nil && !list.isEmpty
        let showsEmpty = model.archiveError == nil && model.archive != nil && all.isEmpty
        VStack(alignment: .leading, spacing: showsTable ? 0 : Theme.Metric.gapLarge) {
            if showsTable {
                NoticeBlock { notices }
            } else {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) { notices }
                    .padding(.horizontal, Theme.Metric.pagePadding)
                    .padding(.top, Theme.Metric.pagePadding)
            }
            if showsTable {
                table(list, busy: busy)
            } else if model.archiveError == nil && model.archive != nil && noMatch {
                SearchNoMatchesView(line: model.searchNoMatchLine)
            } else if showsEmpty {
                Spacer(minLength: 0)
                Text(Copy.text(.archiveEmpty))
                    .font(.system(size: 13))
                    .foregroundColor(Theme.textSecondary)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity)
                Spacer(minLength: 0)
            } else {
                Spacer(minLength: 0)
            }
        }
        .frame(width: width, alignment: .leading)
        .frame(maxHeight: showsTable ? nil : .infinity)
        // A selection never holds a row that is not showing.
        .onChange(of: model.searchQuery) { _ in
            selection = selection.intersection(Set(model.shownArchiveListRows.map(\.id)))
        }
    }

    @ViewBuilder private var notices: some View {
        BusyLine(text: model.isBusy ? (model.progress ?? Copy.text(.scanning))
                    : (model.archiveLoading ? Copy.text(.archiveLoading) : nil))
        PageBanners(model: model)
        if model.archivePortalLineVisible { portalLine }
        if model.lastSummary != nil || model.actionMessage != nil {
            ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
        }
        if let notice = model.addBackNotice {
            PlainNoticeView(text: notice, onDismiss: model.dismissSummary)
        }
        if model.archiveError != nil { loadFailed }
    }

    private func table(_ list: [ArchiveListRow], busy: Bool) -> some View {
        let rows = Self.sorted(Self.tableRows(list, busy: busy), list: list, sort: sort)
        let byID = Dictionary(list.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return ToolTable(
            columns: ToolColumns.archive(), rows: rows, selection: $selection, sort: $sort,
            onOpen: { _ in }, onDelete: { NSSound.beep() },
            menu: { ids in
                // Add back and the backup folder; a tool already added back has its Undo button only.
                guard let first = ids.first, case .archived(let r)? = byID[first] else { return [] }
                return RowMenu.archiveEntries(canUndo: false, hasBackup: !r.backup.isEmpty)
            },
            onPerform: { action, ids in
                for id in ids {
                    switch (action, byID[id]) {
                    case (.addBack, .archived?): Task { await model.addBack(id) }
                    case (.undo, .addedBack?): Task { await model.undoAddBack(id) }
                    case (.showInFinder, .archived(let r)?): if !r.backup.isEmpty { model.showBackupInFinder(r.backup) }
                    default: break
                    }
                }
            },
            accessibilityTitle: model.windowTitle)
            .padding(.horizontal, 8)
    }

    /// The Archive's rows: name with its kind symbol, kind, when it was removed (an added-back row says so with a
    /// typed "Added back" instead), and Add back or Undo as the row's button.
    static func tableRows(_ list: [ArchiveListRow], busy: Bool) -> [ToolTableRow] {
        func symbol(_ label: String) -> String {
            switch label {
            case Copy.text(.kindSkill): return "sparkles"
            case Copy.text(.kindMcp): return "server.rack"
            case Copy.text(.kindPlugin): return "puzzlepiece.extension"
            default: return "questionmark.square"
            }
        }
        return list.map { entry in
            switch entry {
            case .archived(let r):
                let cells: [String: TableCellValue] = [
                    "name": .name(r.name, symbol: symbol(r.kindLabel)),
                    "kind": .text(r.kindLabel, secondary: true, truncation: .byTruncatingTail),
                    "removed": .text(r.removedText, secondary: false, truncation: .byTruncatingTail),
                ]
                return ToolTableRow(
                    id: r.id, cells: cells, accessibilityLabel: "\(r.name), \(r.kindLabel), \(r.removedText)",
                    moreLabel: Copy.format(.moreActionsFor, r.name),
                    button: RowButton(title: Copy.text(.archiveAddBack),
                                      accessibilityLabel: Copy.format(.archiveAddBackLabel, r.name),
                                      action: .addBack, enabled: !busy),
                    cellHelp: r.removedHelp.isEmpty ? [:] : ["removed": r.removedHelp], name: r.name)
            case .addedBack(let a):
                let cells: [String: TableCellValue] = [
                    "name": .name(a.name, symbol: symbol(a.row.kindLabel)),
                    "kind": .text(a.row.kindLabel, secondary: true, truncation: .byTruncatingTail),
                    "removed": .status(StatusWord(word: Copy.text(.addedBackState), tone: .ok)),
                ]
                return ToolTableRow(
                    id: a.id, cells: cells, accessibilityLabel: "\(a.name), \(Copy.text(.addedBackState))",
                    moreLabel: Copy.format(.moreActionsFor, a.name),
                    button: RowButton(title: Copy.text(.undo),
                                      accessibilityLabel: Copy.format(.undoAddBackNamed, a.name),
                                      action: .undo, enabled: !busy),
                    hasMenu: false, name: a.name)
            }
        }
    }

    /// Name and Kind by their text; Removed by the time (newest first when descending), unknown times last.
    static func sorted(_ rows: [ToolTableRow], list: [ArchiveListRow], sort: TableSort) -> [ToolTableRow] {
        let dates = Dictionary(list.map { entry -> (String, Date) in
            switch entry {
            case .archived(let r): return (r.id, r.removedDate ?? .distantPast)
            case .addedBack(let a): return (a.id, a.row.removedDate ?? .distantPast)
            }
        }, uniquingKeysWith: { a, _ in a })
        return rows.enumerated().sorted { a, b in
            let order: ComparisonResult
            if sort.column == "removed" {
                let (x, y) = (dates[a.element.id] ?? .distantPast, dates[b.element.id] ?? .distantPast)
                order = x == y ? .orderedSame : (x < y ? .orderedAscending : .orderedDescending)
            } else {
                order = a.element.sortText(sort.column).localizedStandardCompare(b.element.sortText(sort.column))
            }
            if order == .orderedSame {
                let byName = a.element.name.localizedStandardCompare(b.element.name)
                return byName == .orderedSame ? a.offset < b.offset : byName == .orderedAscending
            }
            return sort.ascending ? order == .orderedAscending : order == .orderedDescending
        }.map(\.element)
    }

    /// Teams mode: skills in the portal are added again there.
    private var portalLine: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(Copy.text(.archiveTeamsLine))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 12)
            Button { model.openArchivedInPortal() } label: {
                HStack(spacing: 6) {
                    Text(Copy.text(.openPortal))
                    Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
                }
            }
            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
            .fixedSize()
            .accessibilityHint(Copy.text(.opensInBrowser))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .info)
    }

    private var loadFailed: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(Copy.text(.archiveLoadFailed))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 12)
            Button(Copy.text(.tryAgain)) { Task { await model.loadArchive() } }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .disabled(model.archiveLoading)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .warning)
    }
}
