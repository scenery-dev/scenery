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
            .scnNotice(tone: hasFailures ? .warning : .info)
        }
    }
}

/// What a clean Remove did: one line, and the button that leads back to the tool (the portal in Teams mode, the
/// Archive in free mode; none for a Marketplace tool).
struct RemoveNoticeView: View {
    let notice: RemoveNotice
    let onPortal: () -> Void
    let onArchive: () -> Void
    let onDismiss: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 8) {
                Text(notice.text)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                switch notice.link {
                case .portal?:
                    Button(action: onPortal) {
                        HStack(spacing: 6) {
                            Text(Copy.text(.openPortal))
                            Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
                        }
                    }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .accessibilityHint(Copy.text(.opensInBrowser))
                case .archive?:
                    Button(Copy.text(.openArchive), action: onArchive)
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                case nil:
                    EmptyView()
                }
            }
            Spacer(minLength: 12)
            Button(Copy.text(.dismiss), action: onDismiss)
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .info)
    }
}

/// One plain line with a Dismiss button (Add back worked).
struct PlainNoticeView: View {
    let text: String
    let onDismiss: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Text(text)
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 12)
            Button(Copy.text(.dismiss), action: onDismiss)
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .info)
    }
}
