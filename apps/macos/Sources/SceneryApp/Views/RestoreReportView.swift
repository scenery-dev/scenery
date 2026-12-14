import AppKit
import SceneryKit
import SwiftUI

/// What Restore did: items put back, the folders where Scenery's copy was
/// set aside (with a way to open them), and anything that failed.
struct RestoreReportView: View {
    @ObservedObject var model: AppModel
    let report: RestoreReportModel

    var body: some View {
        ScnCardScreen(maxWidth: 640) {
        VStack(alignment: .leading, spacing: 16) {
            Text(title)
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
            PageBanners(model: model)
            Text(RestoreReportBuilder.body(report))
                .font(Theme.Font.body)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            // The card screen scrolls as a whole when the report is long.
            VStack(alignment: .leading, spacing: 16) {
                if !report.setAside.isEmpty { setAsideBlock }
                if !report.failures.isEmpty { noticeList(report.failures, color: Theme.red) }
                if !report.lines.isEmpty { noticeList(report.lines, color: Theme.text) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack {
                Spacer()
                if report.failures.isEmpty {
                    Button(Copy.text(.restoreDone)) { model.finishRestore() }
                        .buttonStyle(ScnButtonStyle(.primary))
                } else {
                    Button(Copy.text(.restoreBackToResults)) { Task { await model.backToResults() } }
                        .buttonStyle(ScnButtonStyle(.secondary))
                        .disabled(model.isBusy)
                    Button(Copy.text(.tryAgain)) { Task { await model.restore() } }
                        .buttonStyle(ScnButtonStyle(.primary))
                        .disabled(model.isBusy)
                }
            }
        }
        }
    }

    private var title: String {
        if !report.failures.isEmpty { return Copy.text(.restoreTitleFailed) }
        return Copy.text(report.setAside.isEmpty ? .restoreTitleDone : .restoreTitleSetAside)
    }

    private var setAsideBlock: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(Copy.text(.restoreSetAsideIntro))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(report.setAside, id: \.self) { path in
                let target = RestoreReportBuilder.revealTarget(
                    path, home: FileManager.default.homeDirectoryForCurrentUser)
                HStack {
                    Text(path).font(Theme.Font.mono).foregroundColor(Theme.text)
                        .lineLimit(1).truncationMode(.middle)
                        .help(path).textSelection(.enabled)
                    Spacer(minLength: 12)
                    switch target {
                    case .url(let url), .nearestParent(let url):
                        Button(Copy.text(.showInFinder)) { ExternalLinks.revealInFinder(url) }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    case .missing:
                        Text(Copy.text(.restoreNotThere)).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                    case .none:
                        EmptyView()
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .info)
    }

    private func noticeList(_ notices: [ItemNotice], color: Color) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(notices.enumerated()), id: \.offset) { _, n in
                VStack(alignment: .leading, spacing: 2) {
                    if !n.id.isEmpty {
                        Text(ActionSummarizer.displayName(n.id)).font(Theme.Font.small).foregroundColor(Theme.text)
                    }
                    Text(n.text).font(Theme.Font.mono).foregroundColor(color)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }
}
