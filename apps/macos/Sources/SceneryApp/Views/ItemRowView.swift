import AppKit
import SceneryKit
import SwiftUI

/// One skill, plugin or MCP server as a list row:
/// [checkbox] mark, name and kind, a bordered Remove where the tool can be removed ("Remove…" when a confirmation
/// follows). Clicking the row opens its detail page, where every other action lives. A right-click offers the same
/// actions as the detail page.
struct ItemRowView: View {
    let row: RowPresentation
    /// "Remove" (runs at once, can be undone) or "Remove…" (asks first).
    let removeTitle: String
    let selectable: Bool
    let selected: Bool
    /// Free mode: the Check word follows the name.
    let showsCheck: Bool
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
                StatusLabel(row.status).help(row.markHelp).frame(width: TableColumns.status, alignment: .leading)
                nameCell.frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                if showsCheck { StatusLabel(row.check).frame(width: TableColumns.check, alignment: .leading) }
                // A ZStack, so the column keeps its width on a row with nothing to remove.
                ZStack(alignment: .trailing) { removeCell }.frame(width: TableColumns.action, alignment: .trailing)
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
        .accessibilityLabel(announcement)
        .contextMenu {
            ForEach(row.menuActions, id: \.self) { action in
                Button(action == .remove ? removeTitle : RowActionTitle.text(action)) { onAction(action) }.disabled(isBusy)
            }
        }
    }

    /// "name, kind, status, check" (the check only where the row shows it).
    private var announcement: String {
        [row.name, row.kindLabel, row.status.word, showsCheck ? row.check.word : ""].filter { !$0.isEmpty }
            .joined(separator: ", ")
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
        .accessibilityLabel(announcement)
    }

    @ViewBuilder private var removeCell: some View {
        if row.removable {
            // Red like every destructive action; the label says it too.
            Button { onAction(.remove) } label: { RowButtonLabel(text: removeTitle) }
                .buttonStyle(ScnButtonStyle(.danger, size: .sm))
                .lineLimit(1)
                .fixedSize()
                .disabled(isBusy)
                .accessibilityLabel(Copy.format(.removeNamed, row.name))
        }
    }
}

/// A tool just removed with a Remove that can be undone, in the place it had: no checkbox, the name muted, a typed
/// "Removed" state, and Undo where Remove was. It does not open a page (the tool is no longer on this Mac).
struct RemovedRowView: View {
    let removed: RemovedRow
    let isBusy: Bool
    let onUndo: () -> Void

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            Color.clear.frame(width: TableColumns.checkbox)
            Color.clear.frame(width: TableColumns.mark)
            HStack(alignment: .center, spacing: 8) {
                Text(removed.name)
                    .font(.system(size: 15, weight: .medium))
                    .foregroundColor(Theme.textMuted)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(removed.row.kindLabel)
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
                    .lineLimit(1)
                    .fixedSize()
                ChipView(text: Copy.text(.removedState), tone: .info, symbol: Theme.Symbol.removed)
                    .fixedSize()
                    .help(Copy.text(.removedStateHelp))
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            Button(action: onUndo) { RowButtonLabel(text: Copy.text(.undo)) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .lineLimit(1)
                .fixedSize()
                .disabled(isBusy || !removed.canUndo)
                .accessibilityLabel(Copy.format(.undoRemoveNamed, removed.name))
                .frame(width: TableColumns.action, alignment: .trailing)
        }
        .padding(.vertical, Theme.Metric.cellVertical)
        .padding(.horizontal, TableColumns.inset)
        .frame(minHeight: 44)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(removed.name), \(Copy.text(.removedState))")
    }
}

/// One row of Action needed: mark, name and kind, one line saying why, one button. A click anywhere on the row
/// (outside its button) opens the detail page, by keyboard too (the name is a plain button, as in All tools).
struct ActionNeededRowView: View {
    let row: ActionNeededRow
    /// Free mode: the Check word follows the text.
    let showsCheck: Bool
    let isBusy: Bool
    let onOpen: () -> Void
    let onButton: () -> Void
    @State private var hovering = false

    /// A Teams item the last scan does not list has no page to open.
    private var canOpen: Bool { row.button != nil }

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            StatusLabel(row.status).help(row.markHelp).frame(width: TableColumns.status, alignment: .leading)
            VStack(alignment: .leading, spacing: 2) {
                nameLine
                Text(row.reason)
                    .font(Theme.Font.meta)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            if showsCheck { StatusLabel(row.check).frame(width: TableColumns.check, alignment: .leading) }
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
                .accessibilityLabel([row.name, row.kindLabel, row.status.word, showsCheck ? row.check.word : ""]
                    .filter { !$0.isEmpty }.joined(separator: ", "))
        } else {
            line
        }
    }
}

/// The label of a list row's Remove or Undo: one line, at least as wide as the widest of them, so the buttons of
/// every row line up.
struct RowButtonLabel: View {
    let text: String

    var body: some View {
        Text(text).lineLimit(1).frame(minWidth: TableColumns.rowButtonLabel)
    }
}
