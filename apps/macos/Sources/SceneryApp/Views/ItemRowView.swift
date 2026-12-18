import AppKit
import SceneryKit
import SwiftUI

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
