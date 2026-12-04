import SceneryKit
import SwiftUI

struct WelcomeView: View {
    let isBusy: Bool
    let onScan: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text(Copy.text(.welcomeTitle))
                .font(Theme.Font.pageTitle)
                .foregroundColor(Theme.text)
            Text(Copy.text(.welcomeBody))
                .font(Theme.Font.body)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 12) {
                Button(Copy.text(.scanButton), action: onScan)
                    .controlSize(.large)
                    .keyboardShortcut(.defaultAction)
                    .disabled(isBusy)
                if isBusy {
                    ProgressView().controlSize(.small)
                    Text(Copy.text(.scanning))
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.textMuted)
                }
            }
            .padding(.top, 8)
        }
        .frame(maxWidth: 520, alignment: .leading)
        .padding(48)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
