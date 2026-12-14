import SceneryKit
import SwiftUI

/// "Enable sync with Scenery": what happens, Sign in, the browser wait
/// with Cancel, and the outcome when it did not finish.
struct EnableSyncView: View {
    @ObservedObject var model: AppModel
    @ObservedObject var enable: EnableModel

    var body: some View {
        ScnCardScreen {
        VStack(alignment: .leading, spacing: 16) {
            Text(Copy.text(.enableSync))
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
            PageBanners(model: model)
            if let inventory = model.saved?.snapshot.inventory {
                Text(ResultsModel.countsLine(ResultsSections.displayCounts(inventory)))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
            }
            VStack(alignment: .leading, spacing: 8) {
                ForEach([CopyKey.enableLine1, .enableLine2, .enableLine3], id: \.self) { key in
                    Text(Copy.text(key))
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Text(Copy.text(.enableLine4))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                Button(Copy.text(.requestDemo)) { model.requestDemoFromEnable() }
                .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
                .disabled(enable.isRunning)
            }
            if let notice = model.registryNotice {
                Text(notice).font(Theme.Font.meta).foregroundColor(Theme.textMuted)
            }
            outcome
            HStack {
                Button(Copy.text(.enableBack)) { model.closeEnable() }
                    .buttonStyle(ScnButtonStyle(.secondary))
                    .disabled(enable.isRunning)
                Spacer()
                if enable.phase == .waitingForBrowser {
                    Button(Copy.text(.cancel)) { model.cancelEnable() }
                        .buttonStyle(ScnButtonStyle(.secondary))
                } else {
                    Button(Copy.text(.enableSignIn)) { Task { await model.signInForSync() } }
                        .buttonStyle(ScnButtonStyle(.primary))
                        .disabled(enable.isRunning)
                        .keyboardShortcut(.defaultAction)
                }
            }
        }
        }
    }

    @ViewBuilder private var outcome: some View {
        switch enable.phase {
        case .installing:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
            }
        case .waitingForBrowser:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Copy.text(.enableWaiting)).font(Theme.Font.body).foregroundColor(Theme.textMuted)
            }
        case .failed(let text):
            Text(text)
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .critical)
        case .cancelled:
            Text(enable.failureText ?? Copy.text(.enableSignInFailed))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .critical)
        case .explaining, .done:
            EmptyView()
        }
    }
}
