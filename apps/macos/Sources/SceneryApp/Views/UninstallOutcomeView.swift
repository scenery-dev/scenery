import SceneryKit
import SwiftUI

/// What `scenery uninstall --yes` printed, shown in the main window after Restore original setup… (asked for in
/// Settings > General): a header with Done, a summary, and the runner's raw output behind "Show details".
struct UninstallOutcomeView: View {
    @Environment(\.colorSchemeContrast) private var contrast
    @ObservedObject var model: AppModel
    @State private var detailsOpen = false

    var body: some View {
        PageScreen(column: PageMetric.formColumn) { width in
            if let outcome = model.uninstallOutcome {
                outcomePage(outcome, width: width)
            } else {
                PageHeader(title: Copy.text(.windowTitleRestore), width: width,
                           busyText: Copy.text(.restoreRunning)) { EmptyView() }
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
