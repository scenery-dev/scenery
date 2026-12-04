import AppKit
import SceneryKit
import SwiftUI

/// The table's column widths for one available width. The Client column
/// hides first; below that the State chip moves under the name.
struct TableColumns: Equatable {
    enum Mode { case full, noClient, compact }

    static let gap: CGFloat = 16
    static let inset: CGFloat = Theme.Metric.cellHorizontal
    static let clientWidth: CGFloat = 110
    static let stateWidth: CGFloat = 112

    let mode: Mode
    let actions: CGFloat
    let check: CGFloat

    var showsClient: Bool { mode == .full }
    var mergesState: Bool { mode == .compact }
    var mergesCheck: Bool { mode == .compact }

    /// `width` is the card's inner width. `actions` is the widest action group.
    static func make(width: CGFloat, actions: CGFloat) -> TableColumns {
        let usable = width - 2 * inset
        // Each mode: the width its fixed columns take, and the least the check column may have.
        let tries: [(Mode, CGFloat, CGFloat)] = [
            (.full, clientWidth + stateWidth + actions + 4 * gap, 170),
            (.noClient, stateWidth + actions + 3 * gap, 160),
        ]
        let nameMin: CGFloat = 150
        for (mode, fixed, checkMin) in tries where usable - fixed >= nameMin + checkMin {
            let check = min(280, max(checkMin, usable - fixed - 210))
            return TableColumns(mode: mode, actions: actions, check: check)
        }
        // Compact: State and Check chips sit under the name, which takes the rest.
        return TableColumns(mode: .compact, actions: actions, check: 0)
    }
}

/// The buttons a row offers, in order, from its action list.
enum RowActionButtons {
    static func items(_ row: RowPresentation) -> [(action: RowAction, title: String)] {
        let order: [(RowAction, CopyKey)] = [
            (.manage, .pickerManageButton), (.turnOff, .turnOff), (.turnOn, .turnOn),
            (.shareWithTeam, .shareWithTeam), (.remove, .remove),
        ]
        return order.filter { row.actions.contains($0.0) }.map { ($0.0, Copy.text($0.1)) }
    }

    static func color(_ action: RowAction) -> Color {
        switch action {
        case .turnOff: return Theme.textMuted
        case .remove: return Theme.red
        default: return Theme.accent
        }
    }

    /// The row's primary action, shown inline.
    static func primary(_ row: RowPresentation) -> (action: RowAction, title: String)? { items(row).first }

    /// The actions behind the row's More button.
    static func overflow(_ row: RowPresentation) -> [(action: RowAction, title: String)] {
        Array(items(row).dropFirst())
    }

    static let moreWidth: CGFloat = 36

    /// The width the row's inline buttons need (labels at 13pt semibold, 12pt padding each
    /// side): the primary action, then the More button when there are other actions.
    static func width(_ row: RowPresentation) -> CGFloat {
        let font = NSFont.systemFont(ofSize: 13, weight: .semibold)
        let primary = primary(row).map { ceil(($0.title as NSString).size(withAttributes: [.font: font]).width) + 28 } ?? 0
        guard !overflow(row).isEmpty else { return primary }
        return primary + (primary > 0 ? 8 : 0) + moreWidth
    }
}

/// One skill, plugin or MCP server as a table row.
struct ItemRowView: View {
    let row: RowPresentation
    let client: String
    let columns: TableColumns
    let isBusy: Bool
    let onAction: (RowAction) -> Void
    @State private var hovering = false

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            nameCell.frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            if columns.showsClient {
                Text(client)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.textMuted)
                    .lineLimit(1)
                    .frame(width: TableColumns.clientWidth, alignment: .leading)
            }
            if !columns.mergesCheck { checkChip.frame(width: columns.check, alignment: .leading) }
            if !columns.mergesState {
                stateCell.frame(width: TableColumns.stateWidth, alignment: .leading)
            }
            actionsCell.frame(width: columns.actions, alignment: .trailing)
        }
        .padding(.vertical, Theme.Metric.cellVertical)
        .padding(.horizontal, TableColumns.inset)
        .background(hovering ? Theme.accentWash : Color.clear)
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
        .contextMenu {
            if row.actions.contains(.teamsFeature) {
                Button(Copy.text(.stateTeamsFeature)) { onAction(.teamsFeature) }.disabled(isBusy)
            }
            ForEach(RowActionButtons.items(row), id: \.title) { item in
                Button(item.title) { onAction(item.action) }.disabled(isBusy)
            }
        }
    }

    private var nameCell: some View {
        VStack(alignment: .leading, spacing: 4) {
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
            Text(row.path)
                .font(Theme.Font.mono)
                .foregroundColor(Theme.textMuted)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
            if columns.mergesState { stateCell }
            if columns.mergesCheck { checkChip }
        }
        .help(row.path)
    }

    private var checkChip: some View {
        CheckCell(text: row.checkText, tone: row.checkTone, lines: nil)
    }

    private var stateCell: some View {
        // A container, so an empty state still keeps its column.
        ZStack(alignment: .leading) { stateContent }
    }

    @ViewBuilder private var stateContent: some View {
        if row.actions.contains(.teamsFeature) {
            Button { onAction(.teamsFeature) } label: {
                ChipView(text: Copy.text(.stateTeamsFeature), tone: ChipTone(for: RowChipState.teamsFeature))
                    .frame(minHeight: 28)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(isBusy)
        } else if !row.stateText.isEmpty {
            ChipView(text: row.stateText, tone: stateTone, lines: 2)
        }
    }

    private var stateTone: ChipTone {
        let managed = [Copy.text(.stateManaged), Copy.text(.stateSynced)]
        return ChipTone(for: managed.contains(row.stateText) ? RowChipState.managed : RowChipState.off)
    }

    private var actionsCell: some View {
        HStack(spacing: 8) {
            if let primary = RowActionButtons.primary(row) {
                Button(primary.title) { onAction(primary.action) }
                    .buttonStyle(ScnButtonStyle(.outline(RowActionButtons.color(primary.action))))
                    .lineLimit(1)
                    .fixedSize()
                    .disabled(isBusy)
            }
            let more = RowActionButtons.overflow(row)
            if !more.isEmpty {
                PopUpMenuButton(
                    title: Copy.text(.moreActions), variant: .secondary,
                    items: more.map { item in
                        PopUpMenuButton.Item(title: item.title, isEnabled: !isBusy,
                                             action: { onAction(item.action) }, isDestructive: item.action == .remove)
                    },
                    symbol: "ellipsis", size: .sm)
                    .fixedSize()
                    .disabled(isBusy)
            }
        }
    }
}
