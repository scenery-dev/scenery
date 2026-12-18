import SceneryKit
import SwiftUI

/// Picks the screen from the model's route and shows runner errors on it.
struct RootView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(spacing: 0) {
            // Every page shows the error and the notices under its own title (`PageBanners`).
            screen
        }
        // Welcome is as tall as its own block (the window is sized to it); the other screens keep 400.
        .frame(minWidth: 560, minHeight: model.preferredContentSize == nil ? 400 : 0)
        .background(Theme.surface)
        // Every sheet (confirmations too), on a view that stays while screens change.
        .modifier(PresentationHost(model: model))
    }

    @ViewBuilder private var screen: some View {
        if model.isStarting {
            VStack(spacing: 12) {
                Spacer()
                ProgressView().controlSize(.small)
                Text(Copy.text(.checkingThisMac)).font(Theme.Font.mono).foregroundColor(Theme.textSecondary)
                Spacer()
            }
            .frame(maxWidth: .infinity)
        } else {
            routed
        }
    }

    @ViewBuilder private var routed: some View {
        switch model.route {
        case .results:
            if let scan = model.saved {
                ResultsView(model: model, scan: scan)
            } else if model.status?.hasRunner == true {
                // A Teams Mac never shows the free Welcome: the list's first scan runs by itself.
                FirstScanView(model: model)
            } else {
                WelcomeView(model: model, onScan: startScan)
            }
        case .restoreReport:
            if let report = model.restoreReport {
                RestoreReportView(model: model, report: report)
            } else {
                WelcomeView(model: model, onScan: startScan)
            }
        case .uninstallOutcome:
            // While the restore runs the page shows its own busy state; never Welcome.
            UninstallOutcomeView(model: model)
        case .enableSync:
            if let enable = model.enable {
                EnableSyncView(model: model, enable: enable)
            } else {
                WelcomeView(model: model, onScan: startScan)
            }
        case .welcome:
            WelcomeView(model: model, onScan: startScan)
        }
    }

    /// Retry is the model's call: the failed adoption run, an interrupted restore, or else a plain scan.
    static func errorBanner(_ model: AppModel, _ error: RunnerError) -> some View {
        ErrorBanner(error: error,
                    message: model.restoreInterrupted ? Copy.text(.restoreInterrupted) : nil,
                    onRetry: { Task { await model.retry() } },
                    retryDisabled: model.isBusy)
    }

    private func startScan() { Task { await model.adoptAll() } }
}

/// The Teams list before its first scan has finished: the title, the progress line and any notice or error.
struct FirstScanView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        PageScreen(column: PageMetric.listColumn) { width in
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                PageHeader(title: model.windowTitle, width: width,
                           busyText: model.isBusy ? Copy.text(.checkingThisMac) : nil) { EmptyView() }
                PageBanners(model: model)
            }
        }
    }
}
