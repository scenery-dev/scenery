import SceneryKit
import SwiftUI

/// What the last action did: done counts, skipped items, failures.
struct ActionNoticeView: View {
    let summary: ActionSummary?
    let message: String?
    let onDismiss: () -> Void

    var body: some View {
        let lines = (summary.map(ActionSummarizer.lines) ?? []) + (message.map { [$0] } ?? [])
        if !lines.isEmpty {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                        Text(line)
                            .font(Theme.Font.small)
                            .foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                Spacer(minLength: 12)
                Button(Copy.text(.dismiss), action: onDismiss)
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.card)
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card).stroke(Theme.border))
            .clipShape(RoundedRectangle(cornerRadius: Theme.Metric.card))
        }
    }
}
