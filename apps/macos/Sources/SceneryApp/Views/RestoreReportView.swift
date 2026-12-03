import AppKit
import SceneryKit
import SwiftUI

/// What Restore did: items put back, the folders where Scenery's copy was
/// set aside (with a way to open them), and anything that failed.
struct RestoreReportView: View {
    @ObservedObject var model: AppModel
    let report: RestoreReportModel

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(title)
                .font(Theme.heading(28))
                .foregroundColor(Theme.text)
            Text(RestoreReportBuilder.body(report))
                .font(Theme.body)
                .foregroundColor(Theme.textSupporting)
                .fixedSize(horizontal: false, vertical: true)
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if !report.setAside.isEmpty { setAsideBlock }
                    if !report.failures.isEmpty { noticeList(report.failures, color: Theme.critical) }
                    if !report.lines.isEmpty { noticeList(report.lines, color: Theme.textSecondary) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack {
                Spacer()
                if report.failures.isEmpty {
                    Button(Copy.text(.restoreDone)) { model.finishRestore() }
                } else {
                    Button(Copy.text(.restoreBackToResults)) { Task { await model.backToResults() } }
                        .disabled(model.isBusy)
                    Button(Copy.text(.tryAgain)) { Task { await model.restore() } }
                        .disabled(model.isBusy)
                }
            }
        }
        .padding(24)
    }

    private var title: String {
        if !report.failures.isEmpty { return Copy.text(.restoreTitleFailed) }
        return Copy.text(report.setAside.isEmpty ? .restoreTitleDone : .restoreTitleSetAside)
    }

    private var setAsideBlock: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(Copy.text(.restoreSetAsideIntro))
                .font(Theme.small)
                .foregroundColor(Theme.accent)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(report.setAside, id: \.self) { path in
                let target = RestoreReportBuilder.revealTarget(
                    path, home: FileManager.default.homeDirectoryForCurrentUser)
                HStack {
                    Text(path).font(Theme.mono).foregroundColor(Theme.text)
                    Spacer(minLength: 12)
                    switch target {
                    case .url(let url), .nearestParent(let url):
                        Button(Copy.text(.showInFinder)) { NSWorkspace.shared.activateFileViewerSelecting([url]) }
                    case .missing:
                        Text(Copy.text(.restoreNotThere)).font(Theme.mono).foregroundColor(Theme.textCaption)
                    case .none:
                        EmptyView()
                    }
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.card)
        .overlay(RoundedRectangle(cornerRadius: Theme.radiusCard).stroke(Theme.accent.opacity(0.6)))
        .clipShape(RoundedRectangle(cornerRadius: Theme.radiusCard))
    }

    private func noticeList(_ notices: [ItemNotice], color: Color) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(notices.enumerated()), id: \.offset) { _, n in
                VStack(alignment: .leading, spacing: 2) {
                    if !n.id.isEmpty {
                        Text(ActionSummarizer.displayName(n.id)).font(Theme.small).foregroundColor(Theme.text)
                    }
                    Text(n.text).font(Theme.mono).foregroundColor(color)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }
}
