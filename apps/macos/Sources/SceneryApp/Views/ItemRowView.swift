import AppKit
import SceneryKit
import SwiftUI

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
