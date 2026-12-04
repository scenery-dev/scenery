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
            let hasFailures = !(summary?.failures.isEmpty ?? true)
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
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice(tone: hasFailures ? .orange : .blue)
        }
    }
}
