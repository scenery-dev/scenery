import SceneryKit
import SwiftUI

/// "Install for every client": one line per AI client saying what it gets and what it does not, the hooks
/// and MCP servers the plugin would run, the basic check's findings, and one primary button (Install,
/// Update or Finish install, from the model). Nothing runs until that button is used. After an action the
/// card shows what happened in each client instead.
struct PluginInstallCard: View {
    let plan: PluginPlan?
    let results: [ClientResult]
    let loading: Bool
    let error: String?
    let findings: [DetailFinding]
    let actions: [PluginCardAction]
    let isBusy: Bool
    let onRun: (PluginCardAction) -> Void
    let onRetry: () -> Void

    /// At least one client would get something. Without it Install has nothing to do.
    private var canDeliver: Bool {
        plan?.clients.contains { [.everything, .skillsOnly, .someParts].contains($0.summary) } ?? false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(Copy.text(.pluginCardTitle))
                .font(Theme.Font.sectionTitle)
                .foregroundColor(Theme.text)
                .accessibilityAddTraits(.isHeader)
            content
            if !findings.isEmpty && plan != nil && results.isEmpty { findingsList }
            if !actions.isEmpty { buttons }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    @ViewBuilder private var content: some View {
        if !results.isEmpty {
            Text(Copy.text(.pluginResultsTitle))
                .font(Theme.Font.small).foregroundColor(Theme.textMuted)
            ClientLinesView(lines: PluginCardPresenter.resultLines(results))
        } else if let plan {
            Text(Copy.text(.pluginCardIntro))
                .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            ClientLinesView(lines: PluginCardPresenter.planLines(plan))
            if actions.contains(.install) && !canDeliver {
                Text(Copy.text(.pluginNothingDeliverable))
                    .font(Theme.Font.meta).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        } else if loading {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Copy.text(.pluginPlanLoadingLabel)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
            }
            .accessibilityElement(children: .combine)
        } else if let error {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(error)
                    .font(Theme.Font.small).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 12)
                Button(Copy.text(.tryAgain), action: onRetry)
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .disabled(isBusy)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice(tone: .red)
        }
    }

    /// The basic check's findings, above the button. They never block: the button asks (Install anyway).
    private var findingsList: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnRowDivider()
            Text(Copy.text(.detailCheck))
                .font(Theme.Font.buttonMd).foregroundColor(Theme.text)
            ForEach(Array(findings.enumerated()), id: \.offset) { index, finding in
                if index > 0 { ScnRowDivider() }
                FindingRow(finding: finding)
            }
        }
    }

    private var buttons: some View {
        HStack(spacing: 12) {
            ForEach(Array(actions.enumerated()), id: \.offset) { index, action in
                Button(Self.title(action)) { onRun(action) }
                    .buttonStyle(ScnButtonStyle(index == 0 ? .primary : .secondary))
                    .disabled(isBusy || loading || plan == nil || (action == .install && !canDeliver))
            }
        }
    }

    static func title(_ action: PluginCardAction) -> String {
        switch action {
        case .install: return Copy.text(.pluginInstall)
        case .update: return Copy.text(.pluginUpdate)
        case .finishInstall: return Copy.text(.pluginFinishInstall)
        }
    }
}
