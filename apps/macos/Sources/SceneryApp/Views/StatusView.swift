import SceneryKit
import SwiftUI

/// Scenery through sync on this Mac: account, counts and backups, "Open
/// Settings" for the runner, and "Restore original setup" (`scenery uninstall --yes`,
/// hidden when MDM manages Scenery) with what it did in plain words; the runner's raw output is behind "Show details".
struct StatusView: View {
    @Environment(\.colorSchemeContrast) private var contrast
    @ObservedObject var model: AppModel
    @State private var detailsOpen = false

    var body: some View {
        ScnCardScreen {
        VStack(alignment: .leading, spacing: 16) {
            Text(model.uninstallOutcome.map { UninstallSummary.make($0).title } ?? Copy.text(.statusTitle))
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
            if model.uninstallOutcome != nil {
                HStack {
                    Spacer()
                    Button(Copy.text(.restoreDone)) { model.closeUninstallOutcome() }
                        .buttonStyle(ScnButtonStyle(.primary))
                }
            } else {
                // The plain buttons share one row and Restore (or the IT note)
                // sits on its own row below, so no label wraps at the default
                // or the minimum window size.
                VStack(alignment: .leading, spacing: 12) {
                    HStack(spacing: 8) {
                        Button(Copy.text(.statusSeeResults)) { model.closeStatus() }
                            .buttonStyle(ScnButtonStyle(.secondary))
                            .fixedSize()
                            .disabled(model.isBusy)
                        Button(Copy.text(.openSettings)) { model.openSettingsFromStatus() }
                            .buttonStyle(ScnButtonStyle(.secondary))
                            .fixedSize()
                            .disabled(model.isBusy)
                        if model.isTeamsMode {
                            Button(Copy.text(.openPortal)) { model.openPortal(.home) }
                                .buttonStyle(ScnButtonStyle(.secondary))
                                .fixedSize()
                                .accessibilityLabel(Copy.text(.openPortal))
                        }
                        Spacer(minLength: 0)
                        if model.isBusy { ProgressView().controlSize(.small) }
                    }
                    if !model.restoreOnStatusVisible && model.status?.hasRunner == true {
                        Text(Copy.text(.statusManagedByIT)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if model.restoreOnStatusVisible && (model.status?.hasRunner == true || model.handedOver) {
                        Button(Copy.text(.restoreButton)) { model.requestStatusRestore() }
                            .buttonStyle(ScnButtonStyle(.danger))
                            .fixedSize()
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
        let summary = UninstallSummary.make(outcome)
        return VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(summary.lines, id: \.self) { line in
                    Text(line).font(Theme.Font.body).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if !summary.problems.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(summary.problems, id: \.self) { line in
                        Text(line).font(Theme.Font.small).foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .orange)
            }
            if !summary.setAside.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text(Copy.text(.uninstallSetAsideIntro)).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    ForEach(summary.setAside, id: \.self) { path in
                        Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                            .lineLimit(1).truncationMode(.middle).help(path).textSelection(.enabled)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .blue)
            }
            HStack(spacing: 8) {
                Button(Copy.text(detailsOpen ? .uninstallHideDetails : .uninstallShowDetails)) { detailsOpen.toggle() }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                if let url = reportURL(summary.reportPath) {
                    Button(Copy.text(.uninstallOpenReport)) { ExternalLinks.revealInFinder(url) }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
            }
            if detailsOpen || !summary.succeeded { rawOutput(outcome) }
        }
    }

    /// The runner's report file, when it is still on disk.
    private func reportURL(_ path: String?) -> URL? {
        guard let path, !path.isEmpty else { return nil }
        let url = URL(fileURLWithPath: (path as NSString).expandingTildeInPath)
        return FileManager.default.fileExists(atPath: url.path) ? url : nil
    }

    private func rawOutput(_ outcome: UninstallOutcome) -> some View {
        VStack(alignment: .leading, spacing: 8) {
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
            .frame(maxHeight: 220)
            .padding(12)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.input).fill(Theme.theadBackground))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.input)
                .stroke(contrast.scnBorder, lineWidth: Theme.Metric.hairline))
        }
    }
}
