import AppKit
import SceneryKit
import SwiftUI

/// The label of a list row's Remove or Undo: one line, at least as wide as the widest of them, so the buttons of
/// every row line up.
struct RowButtonLabel: View {
    let text: String

    var body: some View {
        Text(text).lineLimit(1).frame(minWidth: TableColumns.rowButtonLabel)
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
