import SceneryKit
import SwiftUI

/// The Settings page: what Scenery did here and the backups, Scenery for
/// Teams and the report (free mode only), the Runner and About.
struct SettingsView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        let busy = model.isBusy
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            Text(Copy.text(.sidebarSettings))
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
                .accessibilityAddTraits(.isHeader)
            if model.setupMessage != nil || model.backupFolderPath != nil || model.restoreAvailable {
            section(.settingsSetupTitle) {
                if let message = model.setupMessage {
                    Text(message).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let attention = model.setupAttention {
                    SetupAttentionLines(attention: attention, onOpen: model.reviewTool, teamsMode: model.isTeamsMode)
                }
                if let path = model.backupFolderPath {
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(Copy.text(.settingsBackupIntro)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                                .fixedSize(horizontal: false, vertical: true)
                                .textSelection(.enabled)
                        }
                        Spacer(minLength: 12)
                        Button(Copy.text(.showInFinder)) {
                            if let url = model.backupFolderURL { ExternalLinks.revealInFinder(url) }
                        }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    }
                }
                if model.restoreAvailable {
                    Divider()
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Text(Copy.text(.settingsRestoreNote)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                        Spacer(minLength: 12)
                        Button(Copy.text(.restoreButton)) { model.requestRestore() }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                            .disabled(busy)
                    }
                }
            }
            }
            if model.settingsFreeCardsVisible {
            section(.settingsTeamsTitle) {
                Text(Copy.text(.settingsTeamsBody)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    if model.enableVisible {
                        Button(Copy.text(.enableSync)) { model.openEnable() }
                            .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                            .disabled(busy)
                    }
                    Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        .disabled(busy || model.isSubmittingLead)
                }
            }
            section(.settingsReportTitle) {
                Text(Copy.text(.settingsReportBody)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                Button(Copy.text(.getReport)) { model.openLeadForm(demo: false) }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .disabled(busy || model.isSubmittingLead)
            }
            }
            section(.settingsRunnerTitle) {
                RunnerSectionView(model: model)
            }
            section(.settingsAboutTitle) {
                aboutRow(.settingsAppVersion, AboutInfo.appVersion)
                if let runner = model.runnerVersion {
                    aboutRow(model.aboutRunnerLabel, runner)
                }
            }
        }
        .task {
            await model.loadRunnerVersion()
            await model.refreshRunner()
        }
    }

    private func aboutRow(_ label: CopyKey, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(Copy.text(label)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
            Text(value).font(Theme.Font.mono).foregroundColor(Theme.text)
                .textSelection(.enabled)
        }
    }

    private func section<Content: View>(_ title: CopyKey, @ViewBuilder _ content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(Copy.text(title)).font(Theme.Font.sectionTitle).foregroundColor(Theme.text)
                .accessibilityAddTraits(.isHeader)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }
}
