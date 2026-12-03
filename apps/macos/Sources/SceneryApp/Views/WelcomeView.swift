import SceneryKit
import SwiftUI

struct WelcomeView: View {
    let onScan: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text(Copy.text(.welcomeTitle))
                .font(Theme.heading(40))
                .foregroundColor(Theme.text)
            Text(Copy.text(.welcomeBody))
                .font(Theme.bodyLarge)
                .foregroundColor(Theme.textSupporting)
                .fixedSize(horizontal: false, vertical: true)
            Button(Copy.text(.scanButton), action: onScan)
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
                .padding(.top, 8)
        }
        .frame(maxWidth: 520, alignment: .leading)
        .padding(48)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
