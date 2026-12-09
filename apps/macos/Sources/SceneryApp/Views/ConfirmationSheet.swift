import SceneryKit
import SwiftUI

/// Remove, Restore original setup, the Status-screen restore, Sign out and
/// Restart runner. Return and Escape go through `Confirmation`: for a
/// destructive sheet Cancel is the default button and only a click confirms;
/// a routine confirmation (Restart runner) is a primary default button, so
/// Return confirms it. Escape always cancels.
struct ConfirmationSheet: View {
    let confirmation: Confirmation
    let onAnswer: (ConfirmationChoice) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ScnDialogTitle(confirmation.title)
            Text(confirmation.message)
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: Theme.Metric.gapSmall) {
                // Escape: not drawn, only its shortcut.
                Button(confirmation.cancelLabel) { onAnswer(confirmation.choice(for: .escape)) }
                    .keyboardShortcut(.cancelAction)
                    .opacity(0)
                    .frame(width: 0, height: 0)
                    .accessibilityHidden(true)
                Spacer()
                if confirmation.defaultChoice == .confirm {
                    Button(confirmation.cancelLabel) { onAnswer(.cancel) }
                        .buttonStyle(ScnButtonStyle(.secondary))
                    // Return.
                    Button(confirmation.confirmLabel) { onAnswer(confirmation.choice(for: .returnKey)) }
                        .buttonStyle(ScnButtonStyle(.primary))
                        .keyboardShortcut(.defaultAction)
                } else {
                    if confirmation.isDestructive {
                        Button(confirmation.confirmLabel, role: .destructive) { onAnswer(.confirm) }
                            .buttonStyle(ScnButtonStyle(.danger))
                    } else {
                        Button(confirmation.confirmLabel) { onAnswer(.confirm) }
                            .buttonStyle(ScnButtonStyle(.primary))
                    }
                    // Return.
                    Button(confirmation.cancelLabel) { onAnswer(confirmation.choice(for: .returnKey)) }
                        .buttonStyle(ScnButtonStyle(.secondary))
                        .keyboardShortcut(.defaultAction)
                }
            }
        }
        .scnSheet()
        .frame(minWidth: 420, maxWidth: 520)
    }
}
