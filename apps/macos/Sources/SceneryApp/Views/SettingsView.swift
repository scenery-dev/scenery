import AppKit
import SceneryKit
import SwiftUI

/// The Settings window's content (app menu > Settings…, Cmd-,): what is setup rather than daily use. The runner
/// (paid mode: its facts, Run a check, Restart, Sign out and the check list; free mode: a lock), the original
/// setup (the backups and Restore original setup…), Scenery for Teams (free mode), and About.
/// Outside the runner, every section is one card of rows of one shape: what it is at the leading edge, its one
/// control at the trailing edge.
struct SettingsView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            if model.runnerControlsVisible {
                runnerSection
                setupSection
            } else {
                thisMacSection
                teamsSection
            }
            aboutSection
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Runner (Teams mode)

    private var runnerSection: some View {
        SettingsSection(title: Copy.text(.settingsRunnerTitle)) {
            RunnerSectionView(model: model)
        } actions: {
            RunnerSectionView.headingActions(model)
        }
    }

    // MARK: This Mac (Teams mode): the backups, restore

    @ViewBuilder private var setupSection: some View {
        let restore = model.settingsRestore
        if model.backupFolderPath != nil || restore != .none {
            SettingsSection(title: Copy.text(.settingsThisMacTitle)) {
                SettingsGroup {
                    backupsRow
                    restoreRow(restore)
                }
            }
        }
    }

    // MARK: This Mac (free mode): the report, the backups, restore

    private var thisMacSection: some View {
        SettingsSection(title: Copy.text(.settingsThisMacTitle)) {
            SettingsGroup {
                SettingsRow(title: Copy.text(.settingsReportTitle), detail: Copy.text(.settingsReportBody)) {
                    Button(Copy.text(.getReport)) { model.openLeadForm(demo: false) }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        .disabled(model.isBusy || model.isSubmittingLead)
                }
                backupsRow
                restoreRow(model.settingsRestore)
            }
        }
    }

    @ViewBuilder private var backupsRow: some View {
        if let path = model.backupFolderPath {
            SettingsRow(title: Copy.text(.settingsBackupsLabel), detail: path, detailIsPath: true) {
                Button(Copy.text(.showInFinder)) {
                    if let url = model.backupFolderURL { ExternalLinks.revealInFinder(url) }
                }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
            }
        }
    }

    @ViewBuilder private func restoreRow(_ restore: SettingsRestore) -> some View {
        switch restore {
        case .free, .full:
            SettingsRow(title: Copy.text(.settingsRestoreLabel),
                        detail: Copy.text(restore == .free ? .settingsRestoreNote : .statusRestoreConfirmBody)) {
                Button(Copy.text(.restoreButton)) { model.requestSettingsRestore() }
                    .buttonStyle(ScnButtonStyle(.danger, size: .sm))
                    .disabled(model.isBusy)
            }
        case .managedByIT:
            SettingsRow(title: Copy.text(.settingsRestoreLabel), detail: Copy.text(.statusManagedByIT)) { EmptyView() }
        case .none:
            EmptyView()
        }
    }

    // MARK: Scenery for Teams (free mode): enable, a demo, and what Teams unlocks here

    private var teamsSection: some View {
        let busy = model.isBusy
        return SettingsSection(title: Copy.text(.settingsTeamsTitle)) {
            SettingsGroup {
                if model.enableVisible {
                    SettingsRow(title: Copy.text(.settingsSyncRow), detail: Copy.text(.settingsTeamsBody)) {
                        Button(Copy.text(.enableSync)) {
                            // The Enable screen is a page of the main window.
                            model.openEnable()
                            model.onShowMainWindow?()
                        }
                        .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                        .disabled(busy)
                    }
                }
                SettingsRow(title: Copy.text(.settingsDemoRow), detail: Copy.text(.settingsDemoBody)) {
                    Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        .disabled(busy || model.isSubmittingLead)
                }
                SettingsRow(title: Copy.text(.settingsRunnerLocked), detail: Copy.text(.teamsLockHelp)) {
                    Image(systemName: "lock.fill")
                        .font(.system(size: 13))
                        .foregroundColor(Theme.textMuted)
                        .accessibilityHidden(true)
                }
            }
        }
    }

    // MARK: About

    private var aboutSection: some View {
        SettingsSection(title: Copy.text(.settingsAboutTitle)) {
            SettingsGroup {
                SettingsRow(title: Copy.text(.settingsAppVersion)) { value(AboutInfo.appVersion) }
                if let runner = model.runnerVersion {
                    SettingsRow(title: Copy.text(model.aboutRunnerLabel)) { value(runner) }
                }
            }
        }
    }

    private func value(_ text: String) -> some View {
        Text(text).font(Theme.Font.mono).foregroundColor(Theme.textMuted).textSelection(.enabled)
    }
}

/// One card of settings rows, a hairline between each two.
struct SettingsGroup<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        _VariadicView.Tree(SettingsGroupLayout()) { content() }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnCard(padding: EdgeInsets())
    }
}

private struct SettingsGroupLayout: _VariadicView_MultiViewRoot {
    func body(children: _VariadicView.Children) -> some View {
        let last = children.last?.id
        VStack(alignment: .leading, spacing: 0) {
            ForEach(children) { child in
                child
                if child.id != last { ScnRowDivider().padding(.leading, SettingsRow<EmptyView>.inset) }
            }
        }
    }
}

/// One settings row: what it is (and one quiet line about it) at the leading edge, its one control or value at
/// the trailing edge. Every row of the window has this shape.
struct SettingsRow<Control: View>: View {
    static var inset: CGFloat { 16 }

    let title: String
    var detail: String? = nil
    /// The detail is a path: monospaced, one line, cut in the middle, whole on hover.
    var detailIsPath = false
    @ViewBuilder let control: () -> Control

    var body: some View {
        HStack(alignment: .center, spacing: 16) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(Theme.Font.body.weight(.medium)).foregroundColor(Theme.text)
                if let detail {
                    if detailIsPath {
                        Text(detail).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                            .lineLimit(1).truncationMode(.middle).help(detail).textSelection(.enabled)
                    } else {
                        Text(detail).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            control().fixedSize()
        }
        .padding(.horizontal, Self.inset)
        .padding(.vertical, 12)
        .frame(minHeight: 44)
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
