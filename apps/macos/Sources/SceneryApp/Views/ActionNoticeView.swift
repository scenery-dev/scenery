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

/// What a clean Remove did: one line, and in Teams mode a link to the user's skills in the portal.
struct RemoveNoticeView: View {
    let notice: RemoveNotice
    let onPortal: () -> Void
    let onDismiss: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 8) {
                Text(notice.text)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                if notice.portal {
                    Button(action: onPortal) {
                        HStack(spacing: 6) {
                            Text(Copy.text(.openPortal))
                            Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
                        }
                    }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .accessibilityHint(Copy.text(.opensInBrowser))
                }
            }
            Spacer(minLength: 12)
            Button(Copy.text(.dismiss), action: onDismiss)
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .blue)
    }
}
