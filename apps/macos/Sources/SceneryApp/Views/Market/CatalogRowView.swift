import SceneryKit
import SwiftUI

/// What a catalog item's state cell shows: a button for Install and Update, a muted label for the rest.
struct CatalogStateView: View {
    let button: CatalogButton
    let isPlugin: Bool
    let reason: String?
    let isBusy: Bool
    let onInstall: () -> Void
    let onUpdate: () -> Void
    /// Undo of an Install made on this page (shown in place of the state); nil when there is none.
    var name: String = ""
    var onUndo: (() -> Void)? = nil

    var body: some View {
        if let onUndo {
            Button(action: onUndo) { RowButtonLabel(text: Copy.text(.undo)) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .lineLimit(1).fixedSize().disabled(isBusy)
                .help(Copy.text(.undoInstallHelp))
                .accessibilityLabel(Copy.format(.undoInstallNamed, name))
        } else {
            state
        }
    }

    @ViewBuilder private var state: some View {
        switch button {
        case .install:
            Button(Copy.text(.catalogInstall), action: onInstall)
                .buttonStyle(ScnButtonStyle(.pill(Theme.accent), size: .sm))
                .lineLimit(1).fixedSize().disabled(isBusy)
        case .update:
            Button(Copy.text(.catalogUpdateEllipsis), action: onUpdate)
                .buttonStyle(ScnButtonStyle(.pill(Theme.accent), size: .sm))
                .lineLimit(1).fixedSize().disabled(isBusy)
        case .installed:
            ChipView(text: Copy.text(.catalogInstalled), tone: .installed, symbol: Theme.Symbol.installed)
        case .notSupported:
            muted(Copy.text(.catalogNotSupported))
        case .nameTaken:
            muted(Copy.text(.catalogNameTaken))
        case .withPlugin:
            muted(Copy.text(.catalogWithPlugin))
        case .none:
            // A plugin Scenery cannot read (another repository, an unknown source) has a reason; the rest list contents.
            if isPlugin { muted(Copy.text(reason == nil ? .catalogContentsOnly : .catalogNotSupported)) }
        }
    }

    private func muted(_ text: String) -> some View {
        Text(text)
            .font(Theme.Font.meta)
            .foregroundColor(Theme.textMuted)
            .lineLimit(2)
            .fixedSize(horizontal: false, vertical: true)
            .help(reason ?? "")
            .accessibilityLabel(reason.map { "\(text). \($0)" } ?? text)
    }
}

/// One catalog item as a table row, laid out like an installed one:
/// [checkbox] mark, name and description · State. Clicking the row opens its detail page.
struct CatalogRowView: View {
    let row: CatalogRow
    let selected: Bool
    let isBusy: Bool
    let onToggle: () -> Void
    let onOpen: () -> Void
    let onInstall: () -> Void
    let onUpdate: () -> Void
    var onUndo: (() -> Void)? = nil
    @State private var hovering = false

    var body: some View {
        HStack(alignment: .center, spacing: TableColumns.gap) {
            ZStack { checkboxCell }
                .frame(width: TableColumns.checkbox)
                .padding(.vertical, Theme.Metric.cellVertical)
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
                .onTapGesture { if row.selectable { onToggle() } }
            Group {
                // The tools list's marks: critical is the cross in a circle, any other finding the triangle.
                RowMarkView(mark: row.mark, help: row.markHelp).frame(width: TableColumns.mark)
                nameCell.frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                CatalogStateView(button: row.button, isPlugin: row.kindLabel == Copy.text(.catalogKindPlugin),
                                 reason: row.reason, isBusy: isBusy, onInstall: onInstall, onUpdate: onUpdate,
                                 name: row.name, onUndo: onUndo)
                    .frame(width: TableColumns.state, alignment: .leading)
            }
            .padding(.vertical, Theme.Metric.cellVertical)
        }
        .padding(.horizontal, TableColumns.inset)
        .background(hovering ? Theme.accentWash : Color.clear)
        .overlay(PointingHandCursor())
        .contentShape(Rectangle())
        .onTapGesture(perform: onOpen)
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
    }

    @ViewBuilder private var checkboxCell: some View {
        if row.selectable {
            Toggle("", isOn: Binding(get: { selected }, set: { _ in onToggle() }))
                .toggleStyle(.checkbox)
                .labelsHidden()
                .accessibilityLabel(Copy.format(.selectRow, row.name))
        }
    }

    private var nameCell: some View {
        Button(action: onOpen) {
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
                    if let plugin = row.inPlugin {
                        Text(Copy.format(.catalogInPlugin, plugin))
                            .font(Theme.Font.note)
                            .foregroundColor(Theme.textMuted)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
                if let description = row.description, !description.isEmpty {
                    Text(description)
                        .font(Theme.Font.meta)
                        .foregroundColor(Theme.textMuted)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(row.mark == .none ? row.name : "\(row.name), \(row.markHelp)")
    }
}
