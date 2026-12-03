import SceneryKit
import SwiftUI

/// Picks the screen from the model's route and shows runner errors on it.
struct RootView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(spacing: 0) {
            if let error = model.error {
                ErrorBanner(error: error, onRetry: startScan, retryDisabled: model.isBusy)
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
                ResultsView(scan: scan, isBusy: model.isBusy, saveFailed: model.saveFailed, onScanAgain: startScan)
            } else {
                WelcomeView(isBusy: model.isBusy, onScan: startScan)
            }
        default:
            WelcomeView(isBusy: model.isBusy, onScan: startScan)
        }
    }

    private func startScan() { Task { await model.scan() } }
}
