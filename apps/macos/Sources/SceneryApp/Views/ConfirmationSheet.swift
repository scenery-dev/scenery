import SceneryKit
import SwiftUI

/// Remove, Restore original setup and the Status-screen restore. Cancel is
/// the default button: Return and Escape go through `Confirmation`, which
/// answers cancel for both, so only a click on the destructive button
/// confirms.
struct ConfirmationSheet: View {
    let confirmation: Confirmation
    let onAnswer: (ConfirmationChoice) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(confirmation.title)
                .font(Theme.Font.dialogTitle)
                .foregroundColor(Theme.text)
            Text(confirmation.message)
                .font(Theme.Font.body)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                // Escape: not drawn, only its shortcut.
                Button(confirmation.cancelLabel) { onAnswer(confirmation.choice(for: .escape)) }
                    .keyboardShortcut(.cancelAction)
                    .opacity(0)
                    .frame(width: 0, height: 0)
                    .accessibilityHidden(true)
                Spacer()
                Button(confirmation.confirmLabel, role: .destructive) { onAnswer(.confirm) }
                    .foregroundColor(Theme.red)
                // Return.
                Button(confirmation.cancelLabel) { onAnswer(confirmation.choice(for: .returnKey)) }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(24)
        .frame(minWidth: 420, maxWidth: 520)
        .background(Theme.background)
    }
}
