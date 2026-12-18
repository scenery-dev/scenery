import SceneryKit
import SwiftUI

/// Add back refused because the name is in use: the runner's sentence and one OK (the default button).
struct AddBackRefusedSheet: View {
    let refusal: AddBackRefusal
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ScnDialogTitle(refusal.title)
            Text(refusal.message)
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button(Copy.text(.ok), action: onClose)
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
            }
        }
        .scnSheet()
        .frame(minWidth: 420, maxWidth: 520)
    }
}
