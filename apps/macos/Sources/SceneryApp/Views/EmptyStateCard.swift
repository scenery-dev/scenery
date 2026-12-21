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
                .font(.system(size: 31))
                .foregroundColor(Theme.textSecondary)
                .accessibilityHidden(true)
            Text(shown: line)
                .font(Theme.Font.body)
                .foregroundColor(Theme.text)
                .multilineTextAlignment(.center)
            if let hint {
                Text(shown: hint)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.textSecondary)
            }
        }
        .padding(.vertical, 40)
        .frame(maxWidth: .infinity)
        .padding(EdgeInsets(top: Theme.Metric.cardVertical, leading: Theme.Metric.cardHorizontal, bottom: Theme.Metric.cardVertical, trailing: Theme.Metric.cardHorizontal))
        .accessibilityElement(children: .combine)
    }
}
