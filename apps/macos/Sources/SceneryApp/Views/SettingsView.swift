import AppKit
import SceneryKit
import SwiftUI

/// The Settings window's content (app menu > Settings…, Cmd-,): what is setup rather than daily use. The runner
/// (paid mode: its facts, Run a check, Restart, Sign out and the check list; free mode: a lock), the original
/// setup (the backups and Restore original setup…), Scenery for Teams and the report (free mode), and About.
/// Laid out like the detail page: sentence-case sections, forms with aligned labels, each section's actions in
/// its heading row or right under it, nothing actionable at the bottom.
struct SettingsView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            if model.runnerControlsVisible {
                runnerSection
                setupSection
            } else {
                setupSection
                teamsSection
                reportSection
                runnerSection
            }
            aboutSection
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Runner

    private var runnerSection: some View {
        SettingsSection(title: Copy.text(.settingsRunnerTitle)) {
            RunnerSectionView(model: model)
        } actions: {
            RunnerSectionView.headingActions(model)
        }
    }

    // MARK: Original setup

    @ViewBuilder private var setupSection: some View {
        let restore = model.settingsRestore
        if model.backupFolderPath != nil || restore != .none {
            SettingsSection(title: Copy.text(.settingsRestoreLabel)) {
                DetailForm {
                    if let path = model.backupFolderPath {
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            DetailFieldRow(label: Copy.text(.settingsBackupsLabel)) {
                                Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                                    .lineLimit(1).truncationMode(.middle).help(path).textSelection(.enabled)
                            }
                            Button(Copy.text(.showInFinder)) {
                                if let url = model.backupFolderURL { ExternalLinks.revealInFinder(url) }
                            }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                            .fixedSize()
                        }
                    }
                    if model.backupFolderPath != nil && restore != .none { ScnRowDivider() }
                    restoreRow(restore)
                }
            }
        }
    }

    @ViewBuilder private func restoreRow(_ restore: SettingsRestore) -> some View {
        switch restore {
        case .free, .full:
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(Copy.text(restore == .free ? .settingsRestoreNote : .statusRestoreConfirmBody))
                    .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button(Copy.text(.restoreButton)) { model.requestSettingsRestore() }
                    .buttonStyle(ScnButtonStyle(.danger, size: .sm))
                    .fixedSize()
                    .disabled(model.isBusy)
            }
        case .managedByIT:
            Text(Copy.text(.statusManagedByIT)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        case .none:
            EmptyView()
        }
    }

    // MARK: Scenery for Teams and the report (free mode)

    private var teamsSection: some View {
        let busy = model.isBusy
        return SettingsSection(title: Copy.text(.settingsTeamsTitle)) {
            Text(Copy.text(.settingsTeamsBody)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        } actions: {
            if model.enableVisible {
                Button(Copy.text(.enableSync)) {
                    // The Enable screen is a page of the main window.
                    model.openEnable()
                    model.onShowMainWindow?()
                }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .disabled(busy)
            }
            Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .disabled(busy || model.isSubmittingLead)
        }
    }

    private var reportSection: some View {
        SettingsSection(title: Copy.text(.settingsReportTitle)) {
            Text(Copy.text(.settingsReportBody)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        } actions: {
            Button(Copy.text(.getReport)) { model.openLeadForm(demo: false) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .disabled(model.isBusy || model.isSubmittingLead)
        }
    }

    // MARK: About

    private var aboutSection: some View {
        SettingsSection(title: Copy.text(.settingsAboutTitle)) {
            DetailForm {
                DetailFieldRow(label: Copy.text(.settingsAppVersion)) {
                    Text(AboutInfo.appVersion).font(Theme.Font.mono).foregroundColor(Theme.text).textSelection(.enabled)
                }
                if let runner = model.runnerVersion {
                    DetailFieldRow(label: Copy.text(model.aboutRunnerLabel)) {
                        Text(runner).font(Theme.Font.mono).foregroundColor(Theme.text).textSelection(.enabled)
                    }
                }
            }
        }
    }
}

/// One section of the Settings window: a sentence-case heading with the section's actions at its trailing edge,
/// then the content.
struct SettingsSection<Content: View, Actions: View>: View {
    let title: String
    @ViewBuilder let content: () -> Content
    @ViewBuilder let actions: () -> Actions

    init(title: String, @ViewBuilder content: @escaping () -> Content, @ViewBuilder actions: @escaping () -> Actions) {
        self.title = title
        self.content = content
        self.actions = actions
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .center, spacing: DetailMetric.actionSpacing) {
                Text(title)
                    .font(Theme.Font.body.weight(.semibold))
                    .foregroundColor(Theme.text)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 12)
                actions()
            }
            .frame(minHeight: 26)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

extension SettingsSection where Actions == EmptyView {
    init(title: String, @ViewBuilder content: @escaping () -> Content) {
        self.init(title: title, content: content, actions: { EmptyView() })
    }
}

/// The Settings window's whole page: the sections in a scroll view on the window's background, with the
/// window's own sheets (confirmations asked for here show in this window).
struct SettingsWindowView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        ScrollView {
            SettingsView(model: model)
                .padding(Theme.Metric.pagePadding)
        }
        .background(Theme.background)
        .modifier(PresentationHost(model: model, window: .settings))
    }
}
