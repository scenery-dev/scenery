import SceneryKit
import SwiftUI

/// Runner (Teams): what the runner on this Mac is doing, Restart (or Homebrew's command), and the check: only the
/// lines that failed or warn, the rest counted, with Show all.
struct RunnerPane: View {
    @ObservedObject var model: AppModel
    @State private var showAll = false

    /// The Last sync row's age is re-read every 30 seconds while this pane is on screen (nothing runs once Settings
    /// closes). The window subtitle has no clock of its own: it changes when the model does.
    var body: some View {
        TimelineView(.periodic(from: Date(), by: 30)) { context in
            content(model.runnerSection(at: context.date))
        }
    }

    @ViewBuilder private func content(_ section: RunnerSectionPresentation?) -> some View {
        if let section {
            let busy = model.isBusy
            if let unknown = section.detailsUnknown {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(shown: unknown).font(Theme.Font.caption).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    Button(Copy.text(.runnerRefresh)) { Task { await model.refreshRunner() } }
                        .scnButton(.secondary, size: .small)
                        .disabled(busy)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice()
            }
            if let notice = outdatedNotice {
                Text(shown: notice).font(Theme.Font.caption).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice()
            }
            if section.state != nil || !section.rows.isEmpty || section.restartVisible || section.brewRestartCommand != nil {
                FormGroup {
                    if let state = section.state {
                        FormRow(label: Copy.text(.runnerRowState)) { StatusLabel(state) }
                    }
                    ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                        FormRow(label: row.label) { SettingsValue(text: row.value, mono: row.isCode) }
                    }
                    restartRow(section, busy: busy)
                }
            }
            RunnerWorkNotices(model: model)
            if section.checkVisible { checks(section, busy: busy) }
        }
    }

    private var outdatedNotice: String? {
        guard model.runnerOutdated, let status = model.status else { return nil }
        return StatusPresentation.make(status, bundledRunnerVersion: model.bundledRunnerVersion).notice
    }

    @ViewBuilder private func restartRow(_ section: RunnerSectionPresentation, busy: Bool) -> some View {
        if let command = section.brewRestartCommand {
            // Homebrew runs the runner: the explanation and the command instead of a button.
            FormRow(label: Copy.text(.runnerRestartRow), sub: Copy.text(.runnerBrewRestartHint)) {
                Text(shown: command).font(Theme.Font.mono).foregroundColor(Theme.text).textSelection(.enabled)
            }
        } else if section.restartVisible {
            FormRow(label: Copy.text(.runnerRestartRow), sub: Copy.text(.runnerRestartBody)) {
                Button(Copy.text(.runnerRestart)) { model.requestRestart() }
                    .scnButton(.secondary)
                    .disabled(busy)
            }
        }
    }

    @ViewBuilder private func checks(_ section: RunnerSectionPresentation, busy: Bool) -> some View {
        let summary = model.runnerCheck.map { RunnerChecks.summarize(DoctorPresentation.rows($0)) }
        SettingsSection(Copy.text(.runnerChecksTitle), trailing: {
            if model.supportCopied {
                Text(Copy.text(.runnerCopied)).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
            }
            Button(Copy.text(.runnerCopyForSupport)) { Pasteboard.copy(model.copySupportText()) }
                .scnButton(.secondary, size: .small)
            Button(Copy.text(summary == nil ? .runnerRunCheck : .runnerRunAgain)) { Task { await model.runCheck() } }
                .scnButton(.secondary, size: .small)
                .disabled(busy)
        }, rows: {
            if let summary {
                let lines = showAll ? summary.all : summary.lines
                if !lines.isEmpty || summary.summary != nil {
                    FormGroup {
                        ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                            FormRow(label: line.label, sub: line.detail) { StatusLabel(line.status) }
                        }
                        if let text = summary.summary {
                            FormRow(label: text) {
                                Button(Copy.text(showAll ? .runnerShowFewer : .runnerShowAll)) { showAll.toggle() }
                                    .scnButton(.secondary, size: .small)
                            }
                        }
                    }
                }
            }
        })
    }
}
