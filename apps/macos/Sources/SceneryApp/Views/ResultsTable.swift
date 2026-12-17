import SceneryKit
import SwiftUI

/// The tools list: a bordered card with one row per tool and no header row (one column of data). Select all
/// sits in the counts line above it (`SelectAllCheckbox`). Custom layout in a lazy stack.
struct ResultsTable: View {
    @ObservedObject var model: AppModel
    /// The live rows and this page's removed rows, in list order (`AppModel.listRows`).
    let rows: [ListRow]
    let width: CGFloat
    let isBusy: Bool
    let onAction: (RowAction, RowPresentation) -> Void
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        let selectable = Set(model.selectableIDs)
        LazyVStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                if index > 0 { ScnRowDivider() }
                switch row.content {
                case .tool(let row):
                    ItemRowView(row: row, removeTitle: model.removeTitle(row.ids),
                                selectable: selectable.contains(row.id),
                                selected: model.selection.contains(row.id), showsCheck: !model.isTeamsMode,
                                isBusy: isBusy,
                                onToggle: { model.toggleSelection(row.id) }) { action in
                        onAction(action, row)
                    }
                case .removed(let removed):
                    RemovedRowView(removed: removed, isBusy: isBusy) {
                        Task { await model.undoRemove(removed.id) }
                    }
                }
            }
        }
        .frame(width: width)
        .background(Theme.card)
        .clipShape(shape)
        .overlay(shape.strokeBorder(contrast == .increased ? Theme.textMuted : Theme.border, lineWidth: Theme.Metric.borderWidth))
    }
}

/// "Select all" with its box, in a list's counts line: ticks every row that can be removed, or none when all are.
struct SelectAllCheckbox: View {
    let state: SelectionState
    let onSelectAll: () -> Void
    let onSelectNone: () -> Void

    var body: some View {
        TriStateCheckbox(state: state, label: Copy.text(state == .all ? .selectNone : .selectAll),
                         title: Copy.text(.selectAll)) {
            if state == .all { onSelectNone() } else { onSelectAll() }
        }
        .fixedSize()
    }
}

/// Action needed: the same bordered card, one row per tool waiting for the user.
struct ActionNeededTable: View {
    let rows: [ActionNeededRow]
    let showsCheck: Bool
    let width: CGFloat
    let isBusy: Bool
    /// A click on the row (outside its button): the tool's detail page.
    let onOpen: (ActionNeededRow) -> Void
    let onButton: (ActionNeededRow) -> Void
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        LazyVStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                if index > 0 { ScnRowDivider() }
                ActionNeededRowView(row: row, showsCheck: showsCheck, isBusy: isBusy, onOpen: { onOpen(row) }) { onButton(row) }
            }
        }
        .frame(width: width)
        .background(Theme.card)
        .clipShape(shape)
        .overlay(shape.strokeBorder(contrast == .increased ? Theme.textMuted : Theme.border, lineWidth: Theme.Metric.borderWidth))
    }
}

/// The empty-state card: a symbol, one line and a fainter hint.
struct EmptyStateCard: View {
    let symbol: String
    let line: String
    var hint: String? = Copy.text(.sidebarEmptyHint)

    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: symbol)
                .font(.system(size: 30))
                .foregroundColor(Theme.textMuted)
                .accessibilityHidden(true)
            Text(line)
                .font(Theme.Font.body)
                .foregroundColor(Theme.text)
                .multilineTextAlignment(.center)
            if let hint {
                Text(hint)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.textMuted)
            }
        }
        .padding(.vertical, 40)
        .frame(maxWidth: .infinity)
        .scnCard()
        .accessibilityElement(children: .combine)
    }
}
