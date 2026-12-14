import AppKit
import SceneryKit
import SwiftUI

/// One skill, plugin or MCP server as a table row:
/// [checkbox] Name · State · [more]. Clicking the row opens its detail page.
struct ItemRowView: View {
    let row: RowPresentation
    let selectable: Bool
    let selected: Bool
    let isBusy: Bool
    var stateWidth: CGFloat = TableColumns.state
    let onToggle: () -> Void
    let onAction: (RowAction) -> Void
    @State private var hovering = false

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            // The whole cell toggles the row's selection, never the detail page.
            ZStack { checkboxCell }
                .frame(width: TableColumns.checkbox)
                .padding(.vertical, Theme.Metric.cellVertical)
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
                .onTapGesture { if selectable { onToggle() } }
            Group {
                nameCell.frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                StateControlView(control: row.stateControl, isTeamsFeature: row.actions.contains(.teamsFeature),
                                 isBusy: isBusy, onAction: onAction)
                    .frame(width: stateWidth, alignment: .leading)
                moreCell.frame(width: TableColumns.more, alignment: .trailing)
            }
            .padding(.vertical, Theme.Metric.cellVertical)
        }
        .padding(.horizontal, TableColumns.inset)
        .background(hovering ? Theme.accentWash : Color.clear)
        .overlay(PointingHandCursor())
        .contentShape(Rectangle())
        .onTapGesture { onAction(.details) }
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
        .contextMenu {
            switch row.stateControl {
            case .manage: Button(RowActionTitle.text(.manage)) { onAction(.manage) }.disabled(isBusy)
            case .disable: Button(RowActionTitle.text(.turnOff)) { onAction(.turnOff) }.disabled(isBusy)
            case .enable: Button(RowActionTitle.text(.turnOn)) { onAction(.turnOn) }.disabled(isBusy)
            case .remove: Button(RowActionTitle.text(.remove)) { onAction(.remove) }.disabled(isBusy)
            case .removeDuplicate:
                Button(RowActionTitle.text(.removeDuplicate)) { onAction(.removeDuplicate) }.disabled(isBusy)
            case .label:
                if row.actions.contains(.teamsFeature) {
                    Button(RowActionTitle.text(.teamsFeature)) { onAction(.teamsFeature) }.disabled(isBusy)
                }
            }
            ForEach(row.menuActions, id: \.self) { action in
                Button(RowActionTitle.text(action)) { onAction(action) }.disabled(isBusy)
            }
        }
    }

    @ViewBuilder private var checkboxCell: some View {
        if selectable {
            Toggle("", isOn: Binding(get: { selected }, set: { _ in onToggle() }))
                .toggleStyle(.checkbox)
                .labelsHidden()
                .accessibilityLabel(Copy.format(.selectRow, row.name))
        }
    }

    private var nameCell: some View {
        Button { onAction(.details) } label: {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                // A failing tool carries a warning icon; when it is turned off the name is dimmed.
                Text(row.name)
                    .font(.system(size: 15, weight: .medium))
                    .foregroundColor(row.dimmed ? Theme.textMuted : Theme.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
                FailIcon(verdict: row.verdict)
                SyncAttentionIcon(show: row.needsAttentionMark)
                Text(row.kindLabel)
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
                    .lineLimit(1)
                    .fixedSize()
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(row.failing ? "\(row.name), \(Copy.text(.failedCheckLabel))" : row.name)
    }

    private var moreCell: some View {
        PopUpMenuButton(
            title: Copy.text(.moreActions), variant: .secondary,
            items: row.menuActions.map { action in
                PopUpMenuButton.Item(title: RowActionTitle.text(action), isEnabled: !isBusy,
                                     action: { onAction(action) }, isDestructive: action == .remove)
            },
            symbol: "ellipsis", size: .sm)
            .fixedSize()
            .disabled(isBusy)
    }
}
