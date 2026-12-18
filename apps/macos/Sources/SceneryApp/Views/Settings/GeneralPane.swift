import SceneryKit
import SwiftUI

/// General (free and Teams): this Mac (the report, the backups, the original setup) and About.
struct GeneralPane: View {
    @ObservedObject var model: AppModel

    var body: some View {
        SettingsSection(Copy.text(.settingsThisMacTitle)) {
            FormGroup {
                FormRow(label: Copy.text(.settingsReportTitle), sub: Copy.text(.settingsReportBody)) {
                    Button(Copy.text(.getReport)) { model.openLeadForm(demo: false) }
                        .scnButton(.secondary)
                        .disabled(model.isBusy || model.isSubmittingLead)
                }
                if let path = model.backupFolderPath {
                    FormRow(label: Copy.text(.settingsBackupsLabel), sub: path, subIsPath: true) {
                        Button(Copy.text(.showInFinder)) {
                            if let url = model.backupFolderURL { ExternalLinks.revealInFinder(url) }
                        }
                        .scnButton(.secondary)
                    }
                }
                restoreRow
            }
        }
        SettingsSection(Copy.text(.settingsAboutTitle)) {
            FormGroup {
                FormRow(label: Copy.text(.settingsAppVersion)) { SettingsValue(text: AboutInfo.appVersion, mono: true) }
                if let scanner = model.runnerVersion {
                    FormRow(label: Copy.text(.settingsScannerVersion)) { SettingsValue(text: scanner, mono: true) }
                }
            }
        }
    }

    @ViewBuilder private var restoreRow: some View {
        switch model.settingsRestore {
        case .free, .full:
            FormRow(label: Copy.text(.settingsRestoreLabel), sub: Copy.text(.settingsRestoreNote)) {
                Button(Copy.text(.restoreButton)) { model.requestSettingsRestore() }
                    .scnButton(.destructive)
                    .disabled(model.isBusy)
            }
        case .managedByIT:
            FormRow(label: Copy.text(.settingsRestoreLabel), sub: Copy.text(.statusManagedByIT)) { EmptyView() }
        case .none:
            EmptyView()
        }
    }
}
