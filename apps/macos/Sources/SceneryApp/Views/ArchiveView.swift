import SceneryKit
import SwiftUI

/// The Archive: what was removed from this Mac and can be added back. Title and count, the Teams line about the
/// portal, the notices, then one row per tool (or a calm empty state). The list is read when the page opens.
struct ArchiveView: View {
    @ObservedObject var model: AppModel
    let width: CGFloat

    var body: some View {
        let listRows = model.archiveListRows
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            PageHeader(
                title: Copy.text(.archiveTitle),
                subtitle: model.archive == nil ? ""
                    // The rows listed, an "Added back" one included (it is on screen with its Undo).
                    : (listRows.count == 1 ? Copy.text(.archiveCountOne) : Copy.format(.archiveCountMany, listRows.count)),
                width: width,
                busyText: model.isBusy ? (model.progress ?? Copy.text(.scanning))
                    : (model.archiveLoading ? Copy.text(.archiveLoading) : nil))
            PageBanners(model: model)
            if model.archivePortalLineVisible { portalLine }
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
            }
            if let notice = model.addBackNotice {
                PlainNoticeView(text: notice, onDismiss: model.dismissSummary)
            }
            if model.archiveError != nil {
                loadFailed
            } else if model.archive != nil {
                if listRows.isEmpty {
                    EmptyStateCard(symbol: "archivebox", line: Copy.text(.archiveEmpty), hint: nil)
                } else {
                    ArchiveTable(rows: listRows, width: width, isBusy: model.isBusy,
                                 onAddBack: { row in Task { await model.addBack(row.id) } },
                                 onUndo: { row in Task { await model.undoAddBack(row.id) } })
                }
            }
        }
        .frame(width: width, alignment: .leading)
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

/// The Archive's rows in one card, like Action needed.
struct ArchiveTable: View {
    let rows: [ArchiveListRow]
    let width: CGFloat
    let isBusy: Bool
    let onAddBack: (ArchiveRow) -> Void
    let onUndo: (AddedBackRow) -> Void
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        LazyVStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                if index > 0 { ScnRowDivider() }
                switch row {
                case .archived(let r):
                    ArchiveRowView(row: r, isBusy: isBusy) { onAddBack(r) }
                case .addedBack(let r):
                    AddedBackRowView(added: r, isBusy: isBusy) { onUndo(r) }
                }
            }
        }
        .frame(width: width)
        .background(Theme.card)
        .clipShape(shape)
        .overlay(shape.strokeBorder(contrast == .increased ? Theme.textMuted : Theme.border, lineWidth: Theme.Metric.borderWidth))
    }
}

/// Name and kind, when it was removed, and Add back.
struct ArchiveRowView: View {
    let row: ArchiveRow
    let isBusy: Bool
    let onAddBack: () -> Void

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(row.name)
                        .font(.system(size: 15, weight: .medium))
                        .foregroundColor(Theme.text)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Text(row.kindLabel)
                        .font(Theme.Font.note)
                        .foregroundColor(Theme.textMuted)
                        .lineLimit(1)
                        .fixedSize()
                }
                Text(row.removedText)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.textMuted)
                    .help(row.removedHelp)
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            Button(action: onAddBack) { RowButtonLabel(text: Copy.text(.archiveAddBack)) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .lineLimit(1)
                .fixedSize()
                .disabled(isBusy)
                .accessibilityLabel(Copy.format(.archiveAddBackLabel, row.name))
        }
        .padding(.vertical, 10)
        .padding(.horizontal, TableColumns.inset)
    }
}

/// A tool just added back from the Archive (free mode), in the place it had: name and kind, a typed "Added back"
/// state (no time line beside it), and Undo where Add back was.
struct AddedBackRowView: View {
    let added: AddedBackRow
    let isBusy: Bool
    let onUndo: () -> Void

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            HStack(alignment: .center, spacing: 8) {
                Text(added.name)
                    .font(.system(size: 15, weight: .medium))
                    .foregroundColor(Theme.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(added.row.kindLabel)
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
                    .lineLimit(1)
                    .fixedSize()
                ChipView(text: Copy.text(.addedBackState), tone: .info, symbol: Theme.Symbol.addedBack)
                    .fixedSize()
                    .help(Copy.text(.addedBackStateHelp))
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            Button(action: onUndo) { RowButtonLabel(text: Copy.text(.undo)) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .lineLimit(1)
                .fixedSize()
                .disabled(isBusy)
                .accessibilityLabel(Copy.format(.undoAddBackNamed, added.name))
        }
        .padding(.vertical, 10)
        .padding(.horizontal, TableColumns.inset)
        .frame(minHeight: 44)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(added.name), \(Copy.text(.addedBackState))")
    }
}
