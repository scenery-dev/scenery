import SceneryKit
import SwiftUI

/// Scenery through sync on this Mac: account, counts and backups, "Open
/// Settings" for the runner, and "Restore original setup" (`scenery uninstall --yes`,
/// hidden when MDM manages Scenery) with the runner's plain output.
struct StatusView: View {
    @Environment(\.colorSchemeContrast) private var contrast
    @ObservedObject var model: AppModel

    var body: some View {
        ScnCardScreen {
        VStack(alignment: .leading, spacing: 16) {
            Text(Copy.text(.statusTitle))
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
            if let message = model.actionMessage {
                Text(message).font(Theme.Font.body).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let outcome = model.uninstallOutcome {
                uninstallBlock(outcome)
            } else if let status = model.status {
                details(StatusPresentation.make(status, bundledRunnerVersion: model.runnerOutdated ? model.bundledRunnerVersion : nil))
            } else if model.handedOver {
                Text(Copy.text(.statusSignedIn)).font(Theme.Font.body).foregroundColor(Theme.text)
            }
            HStack {
                if model.uninstallOutcome != nil {
                    Spacer()
                    Button(Copy.text(.restoreDone)) { model.closeUninstallOutcome() }
                        .buttonStyle(ScnButtonStyle(.primary))
                } else {
                    Button(Copy.text(.statusSeeResults)) { model.closeStatus() }
                        .buttonStyle(ScnButtonStyle(.secondary))
                        .disabled(model.isBusy)
                    Button(Copy.text(.openSettings)) { model.openSettingsFromStatus() }
                        .buttonStyle(ScnButtonStyle(.secondary))
                        .disabled(model.isBusy)
                    if model.isTeamsMode {
                        Button(Copy.text(.openPortal)) { model.openPortal(.home) }
                            .buttonStyle(ScnButtonStyle(.secondary))
                            .accessibilityLabel(Copy.text(.openPortal))
                    }
                    Spacer()
                    if model.isBusy { ProgressView().controlSize(.small) }
                    if !model.restoreOnStatusVisible && model.status?.hasRunner == true {
                        Text(Copy.text(.statusManagedByIT)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    }
                    if model.restoreOnStatusVisible && (model.status?.hasRunner == true || model.handedOver) {
                        Button(Copy.text(.restoreButton)) { model.requestStatusRestore() }
                            .buttonStyle(ScnButtonStyle(.danger))
                            .disabled(model.isBusy)
                    }
                }
            }
        }
        }
    }

    private func details(_ p: StatusPresentation) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(p.account).font(Theme.Font.body).foregroundColor(Theme.text)
            if let note = p.signInNote {
                Text(note).font(Theme.Font.small).foregroundColor(Theme.textMuted)
            }
            if let notice = p.notice {
                Text(notice).font(Theme.Font.small).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .blue)
            }
            ForEach([p.managed].compactMap { $0 }, id: \.self) { line in
                Text(line).font(Theme.Font.body).foregroundColor(Theme.text)
            }
            if let backups = p.backups {
                Text(backups).font(Theme.Font.mono).foregroundColor(Theme.textMuted).textSelection(.enabled)
            }
        }
    }

    private func uninstallBlock(_ outcome: UninstallOutcome) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            ScnDialogTitle(Copy.text(.statusUninstallTitle))
            Text(Copy.format(.statusExitCode, Int(outcome.exitCode)))
                .font(Theme.Font.mono)
                .foregroundColor(outcome.exitCode == 0 ? Theme.textMuted : Theme.red)
                .textSelection(.enabled)
            ScrollView {
                Text(outcome.text)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 280)
            .padding(12)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.theadBackground))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(contrast.scnBorder, lineWidth: Theme.Metric.hairline))
        }
    }
}
