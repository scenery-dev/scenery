import SceneryKit
import SwiftUI

/// A linked repository's catalog in place of the installed table: the repository line with Refresh and a
/// "..." menu, the bulk bar for ticked rows, and the table.
struct CatalogView: View {
    @ObservedObject var model: AppModel
    let source: MarketSource
    let width: CGFloat
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let rows = model.catalogRows
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            header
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
            bulkBar
            if rows.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "shippingbox")
                        .font(.system(size: 30))
                        .foregroundColor(Theme.textMuted)
                        .accessibilityHidden(true)
                    Text(Copy.text(.catalogEmpty))
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .multilineTextAlignment(.center)
                    Text(Copy.text(.catalogEmptyHint))
                        .font(Theme.Font.meta)
                        .foregroundColor(Theme.textMuted)
                }
                .padding(.vertical, 40)
                .frame(maxWidth: .infinity)
                .scnCard()
                .accessibilityElement(children: .combine)
            } else {
                table(rows)
            }
        }
        .frame(width: width, alignment: .leading)
    }

    /// The repository's name, its commit and download date. Refresh, View on GitHub and Remove Repository… are
    /// in the toolbar (and the View menu, and the sidebar row's context menu).
    private var header: some View {
        PageHeader(title: source.id, subtitle: sourceLine, subtitleHelp: source.url, width: width,
                   busyText: model.isBusy ? (model.progress ?? Copy.text(.scanning)) : nil)
    }

    private var sourceLine: String {
        let repo = Copy.format(.catalogCommitLine, String(source.commit.prefix(7)))
        guard let date = source.fetchedDate else { return repo }
        let f = DateFormatter()
        f.dateStyle = .medium
        f.timeStyle = .short
        return repo + "  ·  " + Copy.format(.catalogFetchedAt, f.string(from: date))
    }

    @ViewBuilder private var bulkBar: some View {
        let count = model.marketSelection.count
        if count > 0 {
            let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
            HStack(spacing: 12) {
                Text(Copy.format(.selectionCount, count))
                    .font(Theme.Font.buttonMd)
                    .foregroundColor(Theme.text)
                Button(model.marketBulkTitle) { Task { await model.installSelection() } }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .disabled(model.isBusy)
                Spacer(minLength: 8)
                Button(Copy.text(.selectNone)) { model.clearMarketSelection() }
                    .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
            }
            .padding(.vertical, 10)
            .padding(.horizontal, Theme.Metric.cardHorizontal)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(Theme.card))
            .overlay(shape.stroke(Theme.accent, lineWidth: Theme.Metric.borderWidth))
        }
    }

    private func table(_ rows: [CatalogRow]) -> some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        return VStack(spacing: 0) {
            tableHeader
            ScnRowDivider()
            LazyVStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                    if index > 0 { ScnRowDivider() }
                    CatalogRowView(
                        row: row, selected: model.marketSelection.contains(row.id), isBusy: model.isBusy,
                        onToggle: { model.toggleMarketSelection(row.id) },
                        onOpen: { model.showCatalogDetail(row.id) },
                        onInstall: { Task { await model.install([row.id]) } },
                        onUpdate: { Task { await model.update([row.id]) } },
                        onUndo: model.installUndo[row.id] == nil ? nil : { Task { await model.undoInstall(row.id) } })
                }
            }
        }
        .frame(width: width)
        .background(Theme.card)
        .clipShape(shape)
        .overlay(shape.strokeBorder(contrast == .increased ? Theme.textMuted : Theme.border, lineWidth: Theme.Metric.borderWidth))
    }

    private var tableHeader: some View {
        let state = model.marketSelectionState
        let anySelectable = model.catalogRows.contains(where: \.selectable)
        return HStack(spacing: TableColumns.gap) {
            ZStack {
                if anySelectable {
                    TriStateCheckbox(state: state, label: Copy.text(state == .all ? .selectNone : .selectAll)) {
                        if state == .all { model.clearMarketSelection() } else { model.selectAllMarketRows() }
                    }
                }
            }
            .frame(width: TableColumns.checkbox)
            .offset(x: 2)
            Color.clear.frame(width: TableColumns.mark, height: 1)
            label(.columnName).frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            label(.columnState).frame(width: TableColumns.state, alignment: .leading)
        }
        .padding(.vertical, Theme.Metric.cellVertical)
        .padding(.horizontal, TableColumns.inset)
        .background(Theme.theadBackground)
    }

    private func label(_ key: CopyKey) -> some View {
        // Sentence case, in the detail page's heading style: the catalog has two columns of data.
        Text(Copy.text(key))
            .font(Theme.Font.meta.weight(.semibold))
            .foregroundColor(Theme.textMuted)
            .lineLimit(1)
    }
}
