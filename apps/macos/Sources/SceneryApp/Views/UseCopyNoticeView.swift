import SceneryKit
import SwiftUI

/// After "Use this copy instead": the runner's words as they are, each backup with Show in Finder, and for a
/// catalog skill the portal page where its branch is submitted for IT review.
struct UseCopyNoticeView: View {
    let notice: UseCopyNotice
    let onShow: (String) -> Void
    let onPortal: () -> Void
    let onDismiss: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(notice.lines.enumerated()), id: \.offset) { _, line in
                    Text(line)
                        .font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !notice.backups.isEmpty {
                    Text(Copy.text(.useCopyBackupsIntro)).font(Theme.Font.small).foregroundColor(Theme.text)
                    ForEach(notice.backups, id: \.self) { path in
                        HStack {
                            Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                                .lineLimit(1).truncationMode(.middle).help(path).textSelection(.enabled)
                            Spacer(minLength: 12)
                            Button(Copy.text(.showInFinder)) { onShow(path) }
                                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        }
                    }
                }
                if notice.portalItemID != nil {
                    Button(action: onPortal) {
                        HStack(spacing: 6) {
                            Text(Copy.text(.openInPortal))
                            Image(systemName: "arrow.up.right.square").accessibilityHidden(true)
                        }
                    }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .accessibilityHint(Copy.text(.opensInBrowser))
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
