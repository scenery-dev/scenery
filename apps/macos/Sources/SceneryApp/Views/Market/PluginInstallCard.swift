import SceneryKit
import SwiftUI

/// "Install for every client": one line per AI client saying what it gets and what it does not, the hooks
/// and MCP servers the plugin would run, the basic check's findings, and one primary button (Install,
/// Update or Finish install, from the model) in the card's header, at its trailing edge as on the detail page,
/// so nothing actionable waits at the bottom of a long card. Nothing runs until that button is used. After an action the
/// card shows what happened in each client instead.
struct PluginInstallCard: View {
    let plan: PluginPlan?
    let results: [ClientResult]
    var resultsAfterUpdate = false
    let loading: Bool
    let error: String?
    let findings: [DetailFinding]
    /// Present clients that do not have the plugin yet (the Update card says they are not part of it).
    var missingClients: [ClientID] = []
    /// The card's one button, from the model.
    let action: PluginCardAction?
    /// Undo of the Install made on this page (uninstalls exactly what it added); nil when there is none.
    var undo: (() -> Void)? = nil
    var name: String = ""
    let isBusy: Bool
    let onRun: (PluginCardAction) -> Void
    let onRetry: () -> Void

    /// At least one client would get something. Without it Install has nothing to do.
    private var canDeliver: Bool {
        plan?.clients.contains { [.everything, .skillsOnly, .someParts].contains($0.summary) } ?? false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .center, spacing: 12) {
                Text(heading.title)
                    .font(Theme.Font.sectionTitle)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 12)
                if let undo {
                    Button(Copy.text(.undo), action: undo)
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                        .fixedSize()
                        .disabled(isBusy)
                        .help(Copy.text(.undoInstallHelp))
                        .accessibilityLabel(Copy.format(.undoInstallNamed, name))
                }
                if let action { button(action) }
            }
            content
            if PluginCardPresenter.showsFindings(planLoaded: plan != nil, resultsShowing: !results.isEmpty,
                                                 findings: findings.count) { findingsList }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    private var heading: CardHeading { PluginCardPresenter.heading(action: action, resultsShowing: !results.isEmpty) }

    @ViewBuilder private var content: some View {
        if !results.isEmpty {
            ClientLinesView(lines: PluginCardPresenter.resultLines(results, afterUpdate: resultsAfterUpdate))
        } else if let plan {
            if let intro = heading.intro {
                Text(intro)
                    .font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ClientLinesView(lines: PluginCardPresenter.planLines(plan, action: action, missing: missingClients))
            if action == .install && !canDeliver {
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
            .scnNotice(tone: .critical)
        }
    }

    /// The basic check's findings, at the end of the card. They never block: the button asks (Install anyway).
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

    private func button(_ action: PluginCardAction) -> some View {
        Button(Self.title(action)) { onRun(action) }
            .buttonStyle(ScnButtonStyle(.primary, size: .sm))
            .fixedSize()
            .disabled(isBusy || loading || plan == nil || (action == .install && !canDeliver))
    }

    static func title(_ action: PluginCardAction) -> String {
        switch action {
        case .install: return Copy.text(.pluginInstall)
        case .update: return Copy.text(.pluginUpdate)
        case .finishInstall: return Copy.text(.pluginFinishInstall)
        }
    }
}
