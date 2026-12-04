import SceneryKit
import SwiftUI

/// A plain message for a failed runner command, with a retry button.
struct ErrorBanner: View {
    let error: RunnerError
    var message: String? = nil
    let onRetry: () -> Void
    let retryDisabled: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(message ?? Copy.message(for: error))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 12)
            if error.isRetryable {
                Button(Copy.text(.tryAgain), action: onRetry)
                    .disabled(retryDisabled)
            }
        }
        .padding(12)
        .background(Theme.card)
        .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card).stroke(Theme.border))
        .clipShape(RoundedRectangle(cornerRadius: Theme.Metric.card))
    }
}
