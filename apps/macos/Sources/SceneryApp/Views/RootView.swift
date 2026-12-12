import SceneryKit
import SwiftUI

/// Picks the screen from the model's route and shows runner errors on it.
struct RootView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(spacing: 0) {
            // On a detail page the banner sits under the page title instead.
            if let error = model.error, !model.detailPageShowing, !model.catalogDetailShowing {
                Self.errorBanner(model, error)
                    .padding([.horizontal, .top], Theme.Metric.pagePadding)
            }
            if let notice = model.launchNotice {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(notice)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    Button(Copy.text(.dismiss)) { model.dismissLaunchNotice() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .blue)
                .padding([.horizontal, .top], Theme.Metric.pagePadding)
            }
            if let notice = model.signInNotice {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(notice.text)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    if model.signInNoticeButtonVisible {
                        Button(Copy.text(.openSettings)) { model.openSignInNotice() }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                            .disabled(model.isBusy)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .orange)
                .padding([.horizontal, .top], Theme.Metric.pagePadding)
            }
            screen
        }
        .frame(minWidth: 560, minHeight: 400)
        .background(Theme.background)
        // Every sheet (confirmations too), on a view that stays while screens change.
        .modifier(PresentationHost(model: model))
    }

    @ViewBuilder private var screen: some View {
        if model.isStarting {
            VStack(spacing: 12) {
                Spacer()
                ProgressView().controlSize(.small)
                Text(Copy.text(.checkingThisMac)).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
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
                ResultsView(model: model, scan: scan, onScanAgain: startScan)
            } else {
                WelcomeView(isBusy: model.isBusy, progress: model.progress, onScan: startScan)
            }
        case .restoreReport:
            if let report = model.restoreReport {
                RestoreReportView(model: model, report: report)
            } else {
                WelcomeView(isBusy: model.isBusy, progress: model.progress, onScan: startScan)
            }
        case .status:
            StatusView(model: model)
        case .enableSync:
            if let enable = model.enable {
                EnableSyncView(model: model, enable: enable)
            } else {
                WelcomeView(isBusy: model.isBusy, progress: model.progress, onScan: startScan)
            }
        case .settings:
            // Settings already draws its own cards, so this page is a plain scroll view (no card around them).
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                    Button { model.closeStandaloneSettings() } label: {
                        Label(Copy.text(.back), systemImage: "chevron.left")
                    }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .keyboardShortcut(.cancelAction)
                    SettingsView(model: model)
                }
                .frame(maxWidth: 640, alignment: .leading)
                .padding(Theme.Metric.pagePadding)
                .frame(maxWidth: .infinity)
            }
            .background(Theme.background)
        case .welcome:
            WelcomeView(isBusy: model.isBusy, progress: model.progress, onScan: startScan)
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
