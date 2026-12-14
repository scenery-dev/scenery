import SceneryKit
import SwiftUI

/// Scenery through sync on this Mac, laid out like a detail page: a header with the account line and the
/// actions at its trailing edge (See what's on this Mac, Settings…, the portal), then the facts (what Scenery
/// manages, the backups). Restore original setup lives in Settings; its result (what `scenery uninstall --yes`
/// printed) shows here, with Done in the header and the runner's raw output behind "Show details".
struct StatusView: View {
    @Environment(\.colorSchemeContrast) private var contrast
    @ObservedObject var model: AppModel
    @State private var detailsOpen = false

    var body: some View {
        PageScreen(column: PageMetric.formColumn) { width in
            if let outcome = model.uninstallOutcome {
                outcomePage(outcome, width: width)
            } else {
                statusPage(width: width)
            }
        }
    }

    private func statusPage(width: CGFloat) -> some View {
        let p = model.status.map {
            StatusPresentation.make($0, bundledRunnerVersion: model.runnerOutdated ? model.bundledRunnerVersion : nil)
        }
        let subtitle = p?.account ?? (model.handedOver ? Copy.text(.statusSignedIn) : "")
        var titles = [Copy.text(.statusSeeResults), Copy.text(.openSettings)]
        if model.isTeamsMode { titles.append(Copy.text(.openPortal)) }
        return Group {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                PageHeader(
                    title: Copy.text(.statusTitle), subtitle: subtitle, notes: [p?.signInNote].compactMap { $0 },
                    width: width, busyText: model.isBusy ? (model.progress ?? Copy.text(.scanning)) : nil,
                    actionsWidth: DetailActionsWidth.of(titles)) {
                    Button(Copy.text(.statusSeeResults)) { model.closeStatus() }
                        .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                        .disabled(model.isBusy)
                    Button(Copy.text(.openSettings)) { model.openSettings() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    if model.isTeamsMode {
                        Button(Copy.text(.openPortal)) { model.openPortal(.home) }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                            .accessibilityHint(Copy.text(.opensInBrowser))
                    }
                }
                PageBanners(model: model)
                if let message = model.actionMessage { notice(message, tone: .warning) }
                if let notice = p?.notice { self.notice(notice, tone: .info) }
            }
            if let p, p.managedCounts != nil || p.backupPath != nil {
                DetailForm {
                    if let counts = p.managedCounts {
                        DetailFieldRow(label: Copy.text(.statusManagedLabel)) {
                            Text(counts).font(Theme.Font.small).foregroundColor(Theme.text)
                        }
                    }
                    if let path = p.backupPath {
                        DetailFieldRow(label: Copy.text(.statusBackupsLabel)) {
                            Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                                .lineLimit(1).truncationMode(.middle).help(path).textSelection(.enabled)
                        }
                    }
                }
            }
        }
    }

    private func outcomePage(_ outcome: UninstallOutcome, width: CGFloat) -> some View {
        Group {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                PageHeader(
                    title: UninstallSummary.make(outcome).title, width: width,
                    actionsWidth: DetailActionsWidth.of([Copy.text(.restoreDone)])) {
                    Button(Copy.text(.restoreDone)) { model.closeUninstallOutcome() }
                        .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                        .keyboardShortcut(.defaultAction)
                }
                PageBanners(model: model)
                if let message = model.actionMessage { notice(message, tone: .warning) }
            }
            uninstallBlock(outcome)
        }
    }

    private func notice(_ text: String, tone: ChipTone) -> some View {
        Text(text).font(Theme.Font.small).foregroundColor(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice(tone: tone)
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
                .scnNotice(tone: .warning)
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
                .scnNotice(tone: .info)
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
