import AppKit
import SceneryKit
import SwiftUI

/// One skill, plugin or MCP server as a list row:
/// [checkbox] mark, name and kind, a quiet Remove where the tool can be removed. Clicking the row opens its
/// detail page, where every other action lives. A right-click offers the same actions as the detail page.
struct ItemRowView: View {
    let row: RowPresentation
    let selectable: Bool
    let selected: Bool
    let isBusy: Bool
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
                RowMarkView(mark: row.mark, help: row.markHelp).frame(width: TableColumns.mark)
                nameCell.frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                removeCell.frame(width: TableColumns.action, alignment: .trailing)
            }
            .padding(.vertical, Theme.Metric.cellVertical)
        }
        .padding(.horizontal, TableColumns.inset)
        .frame(minHeight: 44)
        .background(hovering ? Theme.accentWash : Color.clear)
        .overlay(PointingHandCursor())
        .contentShape(Rectangle())
        .onTapGesture { onAction(.details) }
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
        .contextMenu {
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
        }
        .buttonStyle(.plain)
        .accessibilityLabel(row.mark == .none ? row.name : "\(row.name), \(row.mark.label)")
    }

    @ViewBuilder private var removeCell: some View {
        if row.removable {
            Button(RowActionTitle.text(.remove)) { onAction(.remove) }
                .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
                .lineLimit(1)
                .fixedSize()
                .disabled(isBusy)
                .accessibilityLabel("\(Copy.text(.remove)) \(row.name)")
        }
    }
}

/// One row of Action needed: mark, name and kind, one line saying why, one button. A click anywhere on the row
/// (outside its button) opens the detail page, by keyboard too (the name is a plain button, as in All tools).
struct ActionNeededRowView: View {
    let row: ActionNeededRow
    let isBusy: Bool
    let onOpen: () -> Void
    let onButton: () -> Void
    @State private var hovering = false

    /// A Teams item the last scan does not list has no page to open.
    private var canOpen: Bool { row.button != nil }

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            RowMarkView(mark: row.mark, help: row.markHelp).frame(width: TableColumns.mark)
            VStack(alignment: .leading, spacing: 2) {
                nameLine
                Text(row.reason)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            if let button = row.button {
                Button(button.title, action: onButton)
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .lineLimit(1)
                    .fixedSize()
                    .disabled(isBusy && button != .details)
            }
        }
        .padding(.vertical, 10)
        .padding(.horizontal, TableColumns.inset)
        .background(hovering && canOpen ? Theme.accentWash : Color.clear)
        .contentShape(Rectangle())
        .onTapGesture { if canOpen { onOpen() } }
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
    }

    @ViewBuilder private var nameLine: some View {
        let line = HStack(alignment: .firstTextBaseline, spacing: 8) {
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
        if canOpen {
            Button(action: onOpen) { line }.buttonStyle(.plain)
                .accessibilityLabel("\(row.name), \(row.mark.label)")
        } else {
            line
        }
    }
}
