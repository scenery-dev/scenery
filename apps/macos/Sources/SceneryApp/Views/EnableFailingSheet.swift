import SceneryKit
import SwiftUI

/// Shown before a tool that failed the basic check is turned on. Return and
/// Escape cancel: turning it on needs a deliberate click.
struct EnableFailingSheet: View {
    @Environment(\.colorSchemeContrast) private var contrast
    let rows: [RowPresentation]
    let title: String
    let message: String
    let onConfirm: () -> Void
    let onCancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(title)
            Text(message)
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { Divider().background(Theme.borderSubtle) }
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(row.name).font(Theme.Font.body).foregroundColor(Theme.text)
                                .lineLimit(1).truncationMode(.middle)
                            Spacer(minLength: 8)
                            CheckCell(text: row.checkText, tone: row.checkTone)
                                .frame(maxWidth: 260, alignment: .leading)
                        }
                        .padding(.vertical, Theme.Metric.cellVertical)
                        .padding(.horizontal, Theme.Metric.cellHorizontal)
                    }
                }
            }
            .background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.background))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(contrast.scnBorder, lineWidth: Theme.Metric.borderWidth))
            HStack(spacing: Theme.Metric.gapSmall) {
                // Escape: not drawn, only its shortcut.
                Button(Copy.text(.cancel), action: onCancel)
                    .keyboardShortcut(.cancelAction)
                    .opacity(0)
                    .frame(width: 0, height: 0)
                    .accessibilityHidden(true)
                Spacer()
                // Return cancels: confirming needs a deliberate click.
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.defaultAction)
                Button(Copy.text(.enable), action: onConfirm)
                    .buttonStyle(ScnButtonStyle(.primary))
            }
        }
        .scnSheet()
        .frame(minWidth: 520, minHeight: 300)
    }
}
