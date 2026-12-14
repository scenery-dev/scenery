import SceneryKit
import SwiftUI

/// Remove, Restore original setup, Remove repository, Sign out, Restart runner and Use this copy. The title
/// names the thing ("Remove github?"). Buttons in Mac order from `Confirmation.buttons`: Cancel at the leading
/// side of the group (Escape), the confirming button at the trailing edge. A destructive confirm is drawn
/// destructive and Return never presses it (Return cancels, as Escape does); a routine one is the Return default.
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
                Spacer()
                ForEach(Array(confirmation.buttons.enumerated()), id: \.offset) { _, button in
                    self.button(button)
                }
            }
            // Return when Cancel is the default: not drawn, only its shortcut (Cancel itself holds Escape).
            .background(Group {
                if confirmation.defaultChoice == .cancel {
                    Button("") { onAnswer(confirmation.choice(for: .returnKey)) }
                        .keyboardShortcut(.defaultAction)
                        .opacity(0).frame(width: 0, height: 0)
                        .accessibilityHidden(true)
                }
            })
        }
        .scnSheet()
        .frame(minWidth: 420, maxWidth: 520)
    }

    @ViewBuilder private func button(_ b: ConfirmationButton) -> some View {
        switch b.role {
        case .cancel:
            Button(b.label, role: .cancel) { onAnswer(confirmation.choice(for: .escape)) }
                .buttonStyle(ScnButtonStyle(.secondary))
                .keyboardShortcut(.cancelAction)
        case .destructive:
            Button(b.label, role: .destructive) { onAnswer(.confirm) }
                .buttonStyle(ScnButtonStyle(.danger))
        case .confirm:
            if b.isDefault {
                Button(b.label) { onAnswer(.confirm) }
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
            } else {
                Button(b.label) { onAnswer(.confirm) }
                    .buttonStyle(ScnButtonStyle(.primary))
            }
        }
    }
}
