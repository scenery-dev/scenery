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
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
            }
            if source.truncated {
                Text(Copy.format(.catalogTruncated, source.skillsFound))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .orange)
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
    }

    private var header: some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(source.id)
                    .font(Theme.Font.pageTitle)
                    .kerning(Theme.Metric.pageTitleTracking)
                    .foregroundColor(Theme.text)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(sourceLine)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .lineLimit(1)
            }
            Spacer(minLength: 12)
            if model.isBusy { ProgressView().controlSize(.small) }
            Button { Task { await model.refreshRepository(source.id) } } label: {
                Image(systemName: "arrow.clockwise")
                    .accessibilityLabel(Copy.text(.refreshRepository))
                    .help(Copy.text(.refreshRepository))
            }
            .buttonStyle(ScnButtonStyle(.secondary))
            .disabled(model.isBusy)
            PopUpMenuButton(
                title: Copy.text(.moreActions), variant: .secondary,
                items: [PopUpMenuButton.Item(title: Copy.text(.removeRepositoryMenu), isEnabled: !model.isBusy,
                                             action: { model.requestRemoveRepository(source.id) }, isDestructive: true)],
                symbol: "ellipsis")
                .fixedSize()
                .disabled(model.isBusy)
        }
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
                Button(Copy.format(.catalogInstallMany, count)) { Task { await model.installSelection() } }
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
                        onUpdate: { Task { await model.update([row.id]) } })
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
            label(.columnName).frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            label(.columnState).frame(width: TableColumns.state, alignment: .leading)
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
}

/// The note under the installed table while no repository is linked: what the Marketplace is, and the way in.
struct MarketplaceIntroCard: View {
    let onAdd: () -> Void
    let isBusy: Bool

    var body: some View {
        HStack(alignment: .center, spacing: 16) {
            Image(systemName: "shippingbox")
                .font(.system(size: 24))
                .foregroundColor(Theme.textMuted)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(Copy.text(.sidebarMarketplace))
                    .font(Theme.Font.buttonMd)
                    .foregroundColor(Theme.text)
                Text(Copy.text(.marketplaceIntro))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 12)
            Button(Copy.text(.addRepository), action: onAdd)
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .disabled(isBusy)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }
}
