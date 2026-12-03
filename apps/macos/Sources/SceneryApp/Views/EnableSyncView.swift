import SceneryKit
import SwiftUI

/// "Enable sync with Scenery": what happens, Sign in, the browser wait
/// with Cancel, and the outcome when it did not finish.
struct EnableSyncView: View {
    @ObservedObject var model: AppModel
    @ObservedObject var enable: EnableModel

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(Copy.text(.enableSync))
                .font(Theme.heading(28))
                .foregroundColor(Theme.text)
            if let inventory = model.saved?.snapshot.inventory {
                Text(ResultsModel.countsLine(ResultsSections.counts(inventory)))
                    .font(Theme.mono)
                    .foregroundColor(Theme.textSupporting)
            }
            VStack(alignment: .leading, spacing: 8) {
                ForEach([CopyKey.enableLine1, .enableLine2, .enableLine3], id: \.self) { key in
                    Text(Copy.text(key))
                        .font(Theme.body)
                        .foregroundColor(Theme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Text(Copy.text(.enableLine4))
                    .font(Theme.small)
                    .foregroundColor(Theme.textSupporting)
                    .fixedSize(horizontal: false, vertical: true)
                Button(Copy.text(.requestDemo)) {
                    model.closeEnable()
                    // Results owns the form sheet: open it once Results is back.
                    DispatchQueue.main.async { model.openLeadForm(demo: true) }
                }
                .buttonStyle(.link)
                .disabled(enable.isRunning)
            }
            if let notice = model.registryNotice {
                Text(notice).font(Theme.mono).foregroundColor(Theme.textCaption)
            }
            outcome
            Spacer()
            HStack {
                Button(Copy.text(.enableBack)) { model.closeEnable() }
                    .disabled(enable.isRunning)
                Spacer()
                if enable.phase == .waitingForBrowser {
                    Button(Copy.text(.cancel)) { model.cancelEnable() }
                } else {
                    Button(Copy.text(.enableSignIn)) { Task { await model.signInForSync() } }
                        .disabled(enable.isRunning)
                        .keyboardShortcut(.defaultAction)
                }
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, alignment: .leading)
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
                Text(Copy.text(.enableWaiting)).font(Theme.body).foregroundColor(Theme.accent)
            }
        case .failed(let text):
            Text(text)
                .font(Theme.body)
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        case .cancelled:
            Text(enable.failureText ?? Copy.text(.enableSignInFailed))
                .font(Theme.body)
                .foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        case .explaining, .done:
            EmptyView()
        }
    }
}
