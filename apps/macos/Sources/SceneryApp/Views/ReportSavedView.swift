import SceneryKit
import SwiftUI

/// Shown after the form: thanks (always), and the saved report when there is one.
struct ReportSavedView: View {
    let outcome: LeadOutcome
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(Copy.text(.leadThanks))
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
            if let url = outcome.reportURL {
                Text(Copy.text(.reportSavedTitle)).font(Theme.Font.body).foregroundColor(Theme.text)
                Text(Copy.text(.reportSavedBody)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                Text(url.path).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                HStack {
                    Button(Copy.text(.reportOpen)) { ExternalLinks.openReport(url) }
                    Button(Copy.text(.showInFinder)) { ExternalLinks.revealInFinder(url) }
                    SharePicker(file: url).fixedSize()
                }
            } else if outcome.reportFailed {
                Text(Copy.text(.reportSaveFailed)).font(Theme.Font.small).foregroundColor(Theme.red)
            }
            HStack {
                Button(Copy.text(.reportSiteLink)) { ExternalLinks.openScenerySite() }
                    .buttonStyle(.borderless)
                    .foregroundColor(Theme.accent)
                Spacer()
                Button(Copy.text(.close), action: onClose)
            }
        }
        .padding(24)
        .frame(minWidth: 460)
        .background(Theme.background)
    }
}
