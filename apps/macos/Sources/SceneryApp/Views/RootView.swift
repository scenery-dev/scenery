import SceneryKit
import SwiftUI

/// Picks the screen from the model's route and shows runner errors on it.
struct RootView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(spacing: 0) {
            if let error = model.error {
                ErrorBanner(error: error,
                            message: model.restoreInterrupted ? Copy.text(.restoreInterrupted) : nil,
                            onRetry: model.restoreInterrupted ? { Task { await model.restore() } } : startScan,
                            retryDisabled: model.isBusy)
                    .padding([.horizontal, .top], 24)
            }
            screen
        }
        .frame(minWidth: 720, minHeight: 480)
        .background(Theme.background)
    }

    @ViewBuilder private var screen: some View {
        switch model.route {
        case .results:
            if let scan = model.saved {
                ResultsView(model: model, scan: scan, onScanAgain: startScan)
            } else {
                WelcomeView(isBusy: model.isBusy, onScan: startScan)
            }
        case .restoreReport:
            if let report = model.restoreReport {
                RestoreReportView(model: model, report: report)
            } else {
                WelcomeView(isBusy: model.isBusy, onScan: startScan)
            }
        case .status:
            // The full Status screen is a later task; for now it shows the refusal.
            VStack(alignment: .leading, spacing: 16) {
                Text(Copy.text(.restoreStatusTitle)).font(Theme.heading(28)).foregroundColor(Theme.text)
                Text(model.actionMessage ?? "").font(Theme.body).foregroundColor(Theme.textSupporting)
                Button(Copy.text(.restoreBackToResults)) { model.closeStatus() }
                Spacer()
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        default:
            WelcomeView(isBusy: model.isBusy, onScan: startScan)
        }
    }

    private func startScan() { Task { await model.scan() } }
}
