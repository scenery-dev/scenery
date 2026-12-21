import SceneryKit
import SwiftUI

/// Shown after the form: thanks (always), and the saved report when there is one.
struct ReportSavedView: View {
    let outcome: LeadOutcome
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ScnDialogTitle(Copy.text(.leadThanks))
            if let url = outcome.reportURL {
                Text(Copy.text(.reportSavedTitle)).font(Theme.Font.body).foregroundColor(Theme.text)
                Text(Copy.text(.reportSavedBody)).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text(shown: url.path).font(Theme.Font.mono).foregroundColor(Theme.textSecondary)
                    .lineLimit(1).truncationMode(.middle)
                    .shownHelp(url.path).textSelection(.enabled)
                HStack(spacing: Theme.Metric.gapSmall) {
                    Button(Copy.text(.reportOpen)) { ExternalLinks.openReport(url) }
                        .buttonStyle(ScnButtonStyle(.primary))
                    Button(Copy.text(.showInFinder)) { ExternalLinks.revealInFinder(url) }
                        .buttonStyle(ScnButtonStyle(.secondary))
                    SharePicker(file: url).fixedSize()
                }
            } else if outcome.reportFailed {
                Text(Copy.text(.reportSaveFailed)).font(Theme.Font.body).foregroundColor(Theme.text)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice()
            }
            HStack {
                Button { ExternalLinks.openScenerySite() } label: {
                    HStack(spacing: 6) {
                        Text(Copy.text(.reportSiteLink))
                        Image(systemName: "arrow.up.right").accessibilityHidden(true)
                    }
                }
                    .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
                Spacer()
                Button(Copy.text(.close), role: .cancel, action: onClose)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
            }
        }
        .scnSheet()
        .frame(width: 460)
    }
}
