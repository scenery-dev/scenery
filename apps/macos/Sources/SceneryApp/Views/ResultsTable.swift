import SceneryKit
import SwiftUI

/// The portal-style table: a bordered card with a header row, one band per
/// client and the rows under it. Custom layout in a lazy stack.
struct ResultsTable: View {
    let sections: [ClientSection]
    let width: CGFloat
    let isBusy: Bool
    let onAction: (RowAction, RowPresentation) -> Void
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let inner = width
        let actionsWidth = max(
            72,
            sections.flatMap(\.rows).map(RowActionButtons.width).max() ?? 0)
        let columns = TableColumns.make(width: inner, actions: actionsWidth)
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        VStack(spacing: 0) {
            header(columns)
            ScnRowDivider()
            LazyVStack(spacing: 0) {
                ForEach(sections) { section in
                    band(section)
                    ForEach(Array(section.rows.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { ScnRowDivider() }
                        ItemRowView(row: row, client: section.title, columns: columns, isBusy: isBusy) { action in
                            onAction(action, row)
                        }
                    }
                }
            }
        }
        .frame(width: inner)
        .background(Theme.card)
        .clipShape(shape)
        .overlay(shape.strokeBorder(contrast == .increased ? Theme.textMuted : Theme.border, lineWidth: Theme.Metric.borderWidth))
    }

    private func header(_ columns: TableColumns) -> some View {
        HStack(spacing: TableColumns.gap) {
            label(.columnName).frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            if columns.showsClient { label(.columnClient).frame(width: TableColumns.clientWidth, alignment: .leading) }
            if !columns.mergesCheck { label(.columnCheck).frame(width: columns.check, alignment: .leading) }
            if !columns.mergesState { label(.columnState).frame(width: TableColumns.stateWidth, alignment: .leading) }
            label(.columnActions).frame(width: columns.actions, alignment: .trailing)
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
