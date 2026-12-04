import SceneryKit
import SwiftUI

/// The portal-style table: a bordered card with a header row, one band per
/// client and the rows under it. Custom layout in a lazy stack.
struct ResultsTable: View {
    @ObservedObject var model: AppModel
    let sections: [ClientSection]
    let width: CGFloat
    let isBusy: Bool
    let onAction: (RowAction, RowPresentation) -> Void
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        let selectable = Set(model.selectableIDs)
        VStack(spacing: 0) {
            header
            ScnRowDivider()
            LazyVStack(spacing: 0) {
                ForEach(sections) { section in
                    band(section)
                    ForEach(Array(section.rows.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { ScnRowDivider() }
                        ItemRowView(row: row, selectable: selectable.contains(row.id),
                                    selected: model.selection.contains(row.id), isBusy: isBusy,
                                    onToggle: { model.toggleSelection(row.id) }) { action in
                            onAction(action, row)
                        }
                    }
                }
            }
        }
        .frame(width: width)
        .background(Theme.card)
        .clipShape(shape)
        .overlay(shape.strokeBorder(contrast == .increased ? Theme.textMuted : Theme.border, lineWidth: Theme.Metric.borderWidth))
    }

    private var header: some View {
        let state = model.selectionState
        return HStack(spacing: TableColumns.gap) {
            ZStack {
                if !model.selectableIDs.isEmpty {
                    TriStateCheckbox(state: state, label: Copy.text(state == .all ? .selectNone : .selectAll)) {
                        if state == .all { model.selectNone() } else { model.selectAll() }
                    }
                }
            }
            .frame(width: TableColumns.checkbox)
            .offset(x: 2)  // lines the bare NSButton up with the rows' Toggle
            label(.columnName).frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            label(.columnCheck).frame(width: TableColumns.check, alignment: .leading)
            label(.columnState).frame(width: TableColumns.state, alignment: .leading)
            Color.clear.frame(width: TableColumns.more, height: 1)
        }
        .padding(.vertical, Theme.Metric.cellVertical)
        .padding(.horizontal, TableColumns.inset)
        .background(Theme.theadBackground)
    }

    private func label(_ key: CopyKey) -> some View {
        Text(Copy.text(key).uppercased())
            .font(Theme.Font.micro)
            .kerning(Theme.Metric.microTracking)
            .foregroundColor(Theme.textMuted)
            .lineLimit(1)
    }

    private func band(_ section: ClientSection) -> some View {
        HStack(spacing: 8) {
            Text(section.title)
                .font(Theme.Font.buttonSm)
                .foregroundColor(Theme.text)
            Text("\(section.rows.count)")
                .font(Theme.Font.note)
                .monospacedDigit()
                .foregroundColor(Theme.textMuted)
                .padding(.horizontal, 7)
                .padding(.vertical, 1)
                .background(Capsule().fill(Theme.borderSubtle))
                .accessibilityLabel(section.rows.count == 1 ? Copy.text(.sidebarCountOne)
                                    : Copy.format(.sidebarCountMany, section.rows.count))
            Spacer()
        }
        .padding(.vertical, 6)
        .padding(.horizontal, TableColumns.inset)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.sectionHeaderBackground)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

/// The empty-state card: a symbol, one line and a fainter hint.
struct EmptyStateCard: View {
    let symbol: String
    let line: String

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
            Text(Copy.text(.sidebarEmptyHint))
                .font(Theme.Font.meta)
                .foregroundColor(Theme.textMuted)
        }
        .padding(.vertical, 40)
        .frame(maxWidth: .infinity)
        .scnCard()
        .accessibilityElement(children: .combine)
    }
}
