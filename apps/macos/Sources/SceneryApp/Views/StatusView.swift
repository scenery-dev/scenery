import SceneryKit
import SwiftUI

/// Scenery through sync on this Mac: account, sync, counts, backups,
/// registry, and "Restore original setup" (`scenery uninstall --yes`,
/// hidden when MDM manages Scenery) with the runner's plain output.
struct StatusView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(Copy.text(.statusTitle))
                .font(Theme.heading(28))
                .foregroundColor(Theme.text)
            if let message = model.actionMessage {
                Text(message).font(Theme.body).foregroundColor(Theme.textSupporting)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let outcome = model.uninstallOutcome {
                uninstallBlock(outcome)
            } else if let status = model.status {
                details(StatusPresentation.make(status))
            } else if model.handedOver {
                Text(Copy.text(.statusSignedIn)).font(Theme.bodyLarge).foregroundColor(Theme.text)
            }
            Spacer()
            HStack {
                if model.uninstallOutcome != nil {
                    Spacer()
                    Button(Copy.text(.restoreDone)) { model.closeUninstallOutcome() }
                } else {
                    Button(Copy.text(.statusSeeResults)) { model.closeStatus() }
                        .disabled(model.isBusy)
                    Spacer()
                    if model.isBusy { ProgressView().controlSize(.small) }
                    if !model.restoreOnStatusVisible && model.status?.hasRunner == true {
                        Text(Copy.text(.statusManagedByIT)).font(Theme.small).foregroundColor(Theme.textSupporting)
                    }
                    if model.restoreOnStatusVisible && (model.status?.hasRunner == true || model.handedOver) {
                        Button(Copy.text(.restoreButton)) { model.requestStatusRestore() }
                            .buttonStyle(.borderless)
                            .foregroundColor(Theme.textSupporting)
                            .disabled(model.isBusy)
                    }
                }
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.clear.alert(isPresented: confirmBinding) {
            Alert(title: Text(Copy.text(.restoreConfirmTitle)),
                  message: Text(Copy.text(.statusRestoreConfirmBody)),
                  primaryButton: .destructive(Text(Copy.text(.restoreConfirmButton))) {
                      Task { await model.runStatusRestore() }
                  },
                  secondaryButton: .cancel(Text(Copy.text(.cancel))) { model.cancelStatusRestore() })
        })
    }

    private func details(_ p: StatusPresentation) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(p.account).font(Theme.bodyLarge).foregroundColor(Theme.text)
            ForEach([p.sync, p.managed, p.lastSync].compactMap { $0 }, id: \.self) { line in
                Text(line).font(Theme.body).foregroundColor(Theme.textSecondary)
            }
            if let backups = p.backups {
                Text(backups).font(Theme.mono).foregroundColor(Theme.textSupporting).textSelection(.enabled)
            }
            if let registry = p.registry {
                Text(registry).font(Theme.mono).foregroundColor(Theme.textCaption)
            }
        }
    }

    private func uninstallBlock(_ outcome: UninstallOutcome) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(Copy.text(.statusUninstallTitle)).font(Theme.heading(20)).foregroundColor(Theme.text)
            Text(Copy.format(.statusExitCode, Int(outcome.exitCode)))
                .font(Theme.mono)
                .foregroundColor(outcome.exitCode == 0 ? Theme.textSupporting : Theme.critical)
            ScrollView {
                Text(outcome.text)
                    .font(Theme.mono)
                    .foregroundColor(Theme.textSecondary)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(12)
            .background(Theme.card)
            .clipShape(RoundedRectangle(cornerRadius: Theme.radiusCard))
        }
    }

    private var confirmBinding: Binding<Bool> {
        Binding(get: { model.pendingStatusRestore }, set: { if !$0 { model.cancelStatusRestore() } })
    }
}
