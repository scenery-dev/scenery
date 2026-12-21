import SceneryKit
import SwiftUI

/// Add back refused because the name is in use: the runner's sentence and one OK (the default button; Escape closes it too).
struct AddBackRefusedSheet: View {
    let refusal: AddBackRefusal
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ScnDialogTitle(refusal.title)
            Text(shown: refusal.message)
                .font(Theme.Font.body)
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button(Copy.text(.ok), action: onClose)
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
            }
            // Escape closes it too: OK holds Return, so Escape is a hidden cancel button (not drawn, not read).
            .background(
                Button("", role: .cancel, action: onClose)
                    .keyboardShortcut(.cancelAction)
                    .opacity(0).frame(width: 0, height: 0)
                    .accessibilityHidden(true))
        }
        .scnSheet()
        .frame(minWidth: 420, maxWidth: 520)
    }
}
