import SceneryKit
import SwiftUI

/// What the last automatic run did: skills now managed, where the originals are
/// backed up, tools turned off, copies waiting for a choice, and what is only listed.
struct AdoptionReportCard: View {
    @ObservedObject var model: AppModel
    @State private var adoptedExpanded = false
    /// A list longer than this starts collapsed.
    private static let shortList = 6

    var body: some View {
        if let report = model.adoptionReportToShow {
            VStack(alignment: .leading, spacing: 12) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(title(report))
                        .font(Theme.Font.sectionTitle)
                        .foregroundColor(Theme.text)
                    Spacer(minLength: 12)
                    Button(Copy.text(.dismiss)) { model.dismissAdoptionReport() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                if !report.adopted.isEmpty {
                    adoptedList(report.adopted)
                    if let folder = report.backupFolder { backup(folder) }
                }
                if !report.turnedOff.isEmpty {
                    section(report.turnedOff.count == 1
                            ? Copy.text(.reportTurnedOffOne)
                            : Copy.format(.reportTurnedOffMany, report.turnedOff.count), report.turnedOff)
                }
                if !report.needsChoice.isEmpty {
                    section(report.needsChoice.count == 1
                            ? Copy.text(.reportNeedsChoiceOne)
                            : Copy.format(.reportNeedsChoiceMany, report.needsChoice.count), report.needsChoice)
                }
                if report.mcpCount > 0 { line(Copy.text(.reportMcpListedOnly)) }
                line(Copy.text(.reportRestoreHint), muted: true)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice(tone: .blue)
        }
    }

    private func title(_ report: AdoptionReport) -> String {
        switch report.adopted.count {
        case 0: return Copy.text(.reportCardTitleNone)
        case 1: return Copy.text(.reportCardTitleOne)
        default: return Copy.format(.reportCardTitleMany, report.adopted.count)
        }
    }

    private func line(_ text: String, muted: Bool = false) -> some View {
        Text(text)
            .font(Theme.Font.small)
            .foregroundColor(muted ? Theme.textMuted : Theme.text)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func names(_ tools: [ReportTool]) -> String { tools.map(\.name).joined(separator: ", ") }

    private func adoptedList(_ tools: [ReportTool]) -> some View {
        let collapsible = tools.count > Self.shortList
        return VStack(alignment: .leading, spacing: 6) {
            if !collapsible || adoptedExpanded {
                line(names(tools))
            }
            if collapsible {
                Button(Copy.text(adoptedExpanded ? .reportHideList : .reportShowList)) { adoptedExpanded.toggle() }
                    .buttonStyle(.link)
                    .font(Theme.Font.small)
            }
        }
    }

    private func backup(_ folder: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                line(Copy.text(.reportBackupIntro))
                Text(folder)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 12)
            Button(Copy.text(.showInFinder)) {
                if let url = model.backupFolderURL { ExternalLinks.revealInFinder(url) }
            }
            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
            .disabled(model.backupFolderURL == nil)
        }
    }

    /// A sentence and the tools it counts; each name opens its detail page.
    private func section(_ heading: String, _ tools: [ReportTool]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            line(heading)
            VStack(alignment: .leading, spacing: 2) {
                ForEach(tools) { tool in
                    Button(tool.name) { model.showDetail(tool.id) }
                        .buttonStyle(.link)
                        .font(Theme.Font.small)
                }
            }
        }
    }
}
