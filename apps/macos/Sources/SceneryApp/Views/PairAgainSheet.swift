import SceneryKit
import SwiftUI

/// Pair this Mac again (IT revoked it): one line saying why, a link to the portal page that issues the code on
/// the runner's own server, the code field, then Cancel and Pair. Progress and a failure (the runner's own words)
/// show inside the sheet. Return pairs, Escape cancels (and stops a pairing that is running).
struct PairAgainSheet: View {
    let progress: Bool
    let error: String?
    /// Nil when the runner's server is not known: then there is no link (never a fallback server).
    let onOpenPortal: (() -> Void)?
    let onPair: (String) -> Void
    let onCancel: () -> Void
    @State private var code: String

    init(initialCode: String = "", progress: Bool, error: String?, onOpenPortal: (() -> Void)?,
         onPair: @escaping (String) -> Void, onCancel: @escaping () -> Void) {
        _code = State(initialValue: initialCode)
        self.progress = progress
        self.error = error
        self.onOpenPortal = onOpenPortal
        self.onPair = onPair
        self.onCancel = onCancel
    }

    private var blank: Bool { code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(Copy.text(.pairSheetTitle))
            Text(Copy.text(.pairSheetBody))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            if let onOpenPortal {
                Button(action: onOpenPortal) {
                    HStack(spacing: 6) {
                        Text(Copy.text(.pairSheetPortalLink))
                        Image(systemName: "arrow.up.right").accessibilityHidden(true)
                    }
                }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .accessibilityHint(Copy.text(.opensInBrowser))
            }
            VStack(alignment: .leading, spacing: 4) {
                ScnFieldLabel(Copy.text(.pairSheetField))
                TextField(Copy.text(.pairSheetPlaceholder), text: $code)
                    .textFieldStyle(ScnTextFieldStyle())
                    .font(Theme.Font.mono)
                    .disableAutocorrection(true)
                    .disabled(progress)
                    .onSubmit(submit)
                    .accessibilityLabel(Copy.text(.pairSheetField))
            }
            if progress {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(Copy.text(.runnerPairing))
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.textMuted)
                }
            }
            if let error, !progress {
                Text(error)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .critical)
            }
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), action: onCancel)
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .keyboardShortcut(.cancelAction)
                Button(Copy.text(.pairSheetButton), action: submit)
                    .buttonStyle(ScnButtonStyle(.primary))
                    .keyboardShortcut(.defaultAction)
                    .disabled(blank || progress)
            }
        }
        .scnSheet()
        .frame(width: 460)
    }

    private func submit() {
        guard !blank, !progress else { return }
        onPair(code)
    }
}
