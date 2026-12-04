import SceneryKit
import SwiftUI

struct WelcomeView: View {
    let isBusy: Bool
    let progress: String?
    let onScan: () -> Void

    var body: some View {
        ScnCardScreen {
        VStack(alignment: .leading, spacing: 20) {
            Text(Copy.text(.welcomeTitle))
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
            Text(Copy.text(.welcomeBody))
                .font(Theme.Font.body)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 12) {
                Button(Copy.text(.getStartedButton), action: onScan)
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
                    .disabled(isBusy)
                if isBusy {
                    ProgressView().controlSize(.small)
                    Text(progress ?? Copy.text(.scanning))
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.textMuted)
                }
            }
            .padding(.top, 8)
        }
        }
    }
}
