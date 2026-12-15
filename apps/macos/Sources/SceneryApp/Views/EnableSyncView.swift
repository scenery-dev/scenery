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
            VStack(alignment: .leading, spacing: 14) {
                step("person.crop.circle", .enableStep1, .enableLine1)
                step("externaldrive", .enableStep2, .enableLine2)
                step("arrow.triangle.2.circlepath", .enableStep3, .enableLine3)
                step("arrow.uturn.backward", .enableStep4, .enableLine4)
            }
            HStack(spacing: 12) {
                Text(Copy.text(.enableForTeams))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button(Copy.text(.requestDemo)) { model.requestDemoFromEnable() }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .disabled(enable.isRunning)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .background(RoundedRectangle(cornerRadius: 8).fill(Theme.sectionHeaderBackground))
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

    /// One step: an icon, what happens (bold) and one line about it.
    private func step(_ symbol: String, _ title: CopyKey, _ detail: CopyKey) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: symbol)
                .font(.system(size: 16, weight: .regular))
                .foregroundColor(Theme.accent)
                .frame(width: 24, alignment: .center)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(Copy.text(title)).font(Theme.Font.body.weight(.semibold)).foregroundColor(Theme.text)
                Text(Copy.text(detail))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private var outcome
: some View {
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
