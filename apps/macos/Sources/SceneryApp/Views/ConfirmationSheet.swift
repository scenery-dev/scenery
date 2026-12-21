import SceneryKit
import SwiftUI

/// Remove, Restore original setup, Remove repository, Sign out, Restart runner, Use this copy and the rest. The
/// title names the thing ("Remove github?"). An irreversible confirmation has no default button: Return does
/// nothing, Escape cancels, and the action is drawn as a red-text button. A reversible one keeps Return on the
/// action at the trailing edge.
struct ConfirmationSheet: View {
    let confirmation: Confirmation
    let onAnswer: (ConfirmationChoice) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ScnDialogTitle(confirmation.title)
            Text(shown: confirmation.message)
                .font(Theme.Font.body)
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            ConfirmationButtons(confirmation: confirmation, onAnswer: onAnswer)
        }
        .scnSheet()
        .frame(minWidth: 420, maxWidth: 520)
    }
}

/// A confirmation's buttons in the order `Confirmation.buttons` gives. Exactly the default button (if any) holds
/// Return, so the filled button is always the one Return presses. Escape cancels: the cancel button holds it, or
/// when Cancel is itself the default, a hidden cancel button does.
struct ConfirmationButtons: View {
    let confirmation: Confirmation
    let onAnswer: (ConfirmationChoice) -> Void

    var body: some View {
        HStack(spacing: Theme.Metric.gapSmall) {
            Spacer()
            ForEach(Array(confirmation.buttons.enumerated()), id: \.offset) { _, button in
                self.button(button)
            }
        }
        .background(Group {
            if confirmation.defaultChoice == .cancel {
                Button("", role: .cancel) { onAnswer(.cancel) }
                    .keyboardShortcut(.cancelAction)
                    .opacity(0).frame(width: 0, height: 0)
                    .accessibilityHidden(true)
            }
        })
    }

    @ViewBuilder private func button(_ b: ConfirmationButton) -> some View {
        switch b.role {
        case .cancel:
            if b.isDefault {
                // Cancel is the default (Return); Escape is the hidden button above.
                Button(b.label) { onAnswer(.cancel) }.scnButton(.primary, isDefault: true)
            } else {
                Button(b.label, role: .cancel) { onAnswer(.cancel) }
                    .scnButton(.secondary)
                    .keyboardShortcut(.cancelAction)
            }
        case .destructive:
            // Never the default: Return does nothing on what cannot be undone.
            Button(b.label, role: .destructive) { onAnswer(.confirm) }.scnButton(.destructive)
        case .confirm:
            Button(b.label) { onAnswer(.confirm) }.scnButton(b.isDefault ? .primary : .secondary, isDefault: b.isDefault)
        }
    }
}
