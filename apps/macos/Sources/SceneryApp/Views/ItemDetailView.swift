import SceneryKit
import SwiftUI

/// One item's page, shown in place of the table: what it is, every client it is installed in,
/// its state and every finding of the basic check with how to fix it. Says nothing that implies the item is fine.
struct ItemDetailView<Banners: View>: View {
    let detail: DetailPresentation
    let isBusy: Bool
    /// Escape. The visible Back control is the window toolbar's (and View > Back).
    let onBack: () -> Void
    let onAction: (RowAction) -> Void
    /// Teams mode, the runner could not read the state of the tools.
    var showSyncUnavailable = false
    /// The action notice and error banner: always below the title, never above it.
    @ViewBuilder let banners: () -> Banners

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            titleRow
            banners()
            detailsCard
            if showSyncUnavailable {
                Text(Copy.text(.syncStateUnavailable))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .orange)
            }
            if !detail.holdLines.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(detail.holdLines, id: \.self) { line in
                        Text(line)
                            .font(Theme.Font.small)
                            .foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice(tone: .orange)
            }
            if !detail.findings.isEmpty || detail.verdict == .none { findingsCard }
            if let note = detail.notFullyCheckedNote {
                Text(note)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .orange)
            }
            actionsRow
            if !detail.scopeNote.isEmpty {
                Text(detail.scopeNote)
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        // Escape returns to the table; zero size and hidden from VoiceOver.
        .background(
            Button("", action: onBack)
                .keyboardShortcut(.cancelAction)
                .opacity(0).frame(width: 0, height: 0)
                .accessibilityHidden(true))
    }

    private var titleRow: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(detail.name)
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
                .lineLimit(2)
                .truncationMode(.middle)
            FailIcon(verdict: detail.verdict).font(.system(size: 20))
            ChipView(text: detail.kindLabel, tone: .gray)
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    private var detailsCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            installedInFields
            if let source = detail.sourceLine {
                field(.catalogSourceLabel) {
                    Text(source).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if let note = detail.sceneryNote {
                field(.detailSceneryLabel) {
                    Text(note).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if detail.stateRowVisible {
                field(.detailState) {
                    HStack(spacing: 10) {
                        if !detail.stateText.isEmpty, !isLabel {
                            Text(detail.stateText).font(Theme.Font.small).foregroundColor(Theme.text)
                        }
                        StateControlView(control: detail.stateControl, isTeamsFeature: detail.actions.contains(.teamsFeature),
                                         isBusy: isBusy, onAction: onAction)
                        if let reason = detail.stateReason {
                            Text(reason).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    /// "Installed in": a whole plugin lists one line per AI client and what it contains; anything else lists each copy's path.
    @ViewBuilder private var installedInFields: some View {
        if !detail.clientLines.isEmpty {
            field(.detailInstalledIn) { ClientLinesView(lines: detail.clientLines) }
            if !detail.parts.isEmpty {
                field(.catalogContains) {
                    Text(detail.parts.map { "\($0.label) \($0.count)" }.joined(separator: "  ·  "))
                        .font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if !detail.mcpServers.isEmpty {
                field(.catalogMcpShort) {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(detail.mcpServers, id: \.self) { name in
                            Text(name).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                        }
                        Text(Copy.text(.catalogMcpListed))
                            .font(Theme.Font.note).foregroundColor(Theme.textMuted)
                    }
                }
            }
        } else {
            field(.detailInstalledIn) {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(detail.installedIn, id: \.id) { copy in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(alignment: .firstTextBaseline, spacing: 8) {
                                Text(copy.clientLabel).font(Theme.Font.small).foregroundColor(Theme.text)
                                Text(copy.path)
                                    .font(Theme.Font.mono)
                                    .foregroundColor(Theme.textMuted)
                                    .textSelection(.enabled)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            if let note = copy.note {
                                Text(note).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        .accessibilityElement(children: .combine)
                    }
                }
            }
        }
    }

    private var isLabel: Bool { if case .label = detail.stateControl { return true } else { return false } }

    private func field<Content: View>(_ key: CopyKey, @ViewBuilder _ content: @escaping () -> Content) -> some View {
        DetailFieldRow(label: Copy.text(key), content: content)
    }

    private var findingsCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(Copy.text(.detailCheck))
                .font(Theme.Font.sectionTitle)
                .foregroundColor(Theme.text)
            if detail.findingGroups.isEmpty {
                Text(Copy.text(.detailNoFindings))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                ForEach(Array(detail.findingGroups.enumerated()), id: \.offset) { _, group in
                    VStack(alignment: .leading, spacing: 12) {
                        if let client = group.clientLabel {
                            Text(client)
                                .font(Theme.Font.buttonSm)
                                .foregroundColor(Theme.text)
                        }
                        ForEach(Array(group.findings.enumerated()), id: \.offset) { index, finding in
                            if index > 0 { ScnRowDivider() }
                            findingView(finding)
                        }
                    }
                }
                if !detail.nextSteps.isEmpty {
                    ScnRowDivider()
                    Text(detail.nextSteps)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    private func findingView(_ finding: DetailFinding) -> some View { FindingRow(finding: finding) }

    @ViewBuilder private var actionsRow: some View {
        if let note = detail.turnOnNote {
            Text(note)
                .font(Theme.Font.small)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
        let share = detail.moreActions.contains(.shareWithTeam)
        let remove = detail.moreActions.contains(.remove)
        let update = detail.actions.contains(.update)
        let finish = detail.actions.contains(.finishInstall)
        let teams = TeamsActionButtons.Offered(detail)
        if share || remove || update || finish || teams.any {
            HStack(spacing: 12) {
                // Both open the plugin's card with a fresh plan; nothing runs until its button is used.
                if update {
                    Button(RowActionTitle.text(.update)) { onAction(.update) }
                        .buttonStyle(ScnButtonStyle(.primary))
                }
                if finish {
                    Button(RowActionTitle.text(.finishInstall)) { onAction(.finishInstall) }
                        .buttonStyle(ScnButtonStyle(update ? .secondary : .primary))
                }
                TeamsActionButtons(offered: teams, onAction: onAction)
                if share {
                    Button(RowActionTitle.text(.shareWithTeam)) { onAction(.shareWithTeam) }
                        .buttonStyle(ScnButtonStyle(.secondary))
                }
                if remove {
                    Button(RowActionTitle.text(.remove)) { onAction(.remove) }
                        .buttonStyle(ScnButtonStyle(.danger))
                }
            }
            .disabled(isBusy)
        }
    }
}


/// Teams mode: the state is a label, so Disable (a plugin Claude Code installed) is a button here; a duplicate's recommended
/// action (Remove duplicate, or Choose a copy for a plain pair) with a menu of the other choices right beside
/// it, and the portal page.
struct TeamsActionButtons: View {
    struct Offered {
        let choose, turnOff, portal, remove, compare, use: Bool
        init(_ detail: DetailPresentation) {
            choose = detail.actions.contains(.chooseCopy)
            turnOff = detail.moreActions.contains(.turnOff)
            portal = detail.actions.contains(.openInPortal)
            remove = detail.actions.contains(.removeDuplicate)
            compare = detail.actions.contains(.compareCopy)
            use = detail.actions.contains(.useCopy)
        }
        var any: Bool { choose || turnOff || portal || remove || compare }

        /// The one recommended action and the choices in the menu beside it.
        var duplicate: (primary: RowAction, menu: [RowAction])? {
            let menu = [compare ? RowAction.compareCopy : nil, use ? .useCopy : nil].compactMap { $0 }
            if remove { return (.removeDuplicate, menu) }
            if choose { return (.chooseCopy, menu) }
            if compare { return (.compareCopy, use ? [.useCopy] : []) }
            return nil
        }
    }

    let offered: Offered
    let onAction: (RowAction) -> Void

    var body: some View {
        if let dup = offered.duplicate {
            HStack(spacing: 2) {
                Button(RowActionTitle.text(dup.primary)) { onAction(dup.primary) }
                    .buttonStyle(ScnButtonStyle(.primary))
                if !dup.menu.isEmpty {
                    PopUpMenuButton(
                        title: Copy.text(.duplicateMoreLabel), variant: .primary,
                        items: dup.menu.map { action in
                            PopUpMenuButton.Item(title: RowActionTitle.text(action), isEnabled: true,
                                                 action: { onAction(action) })
                        },
                        symbol: "chevron.down")
                        .fixedSize()
                }
            }
        }
        if offered.turnOff {
            Button(RowActionTitle.text(.turnOff)) { onAction(.turnOff) }
                .buttonStyle(ScnButtonStyle(.secondary))
        }
        if offered.portal {
            Button(RowActionTitle.text(.openInPortal)) { onAction(.openInPortal) }
                .buttonStyle(ScnButtonStyle(.secondary))
        }
    }
}

/// One labelled line of a detail page's card: the micro label, then the content.
struct DetailFieldRow<Content: View>: View {
    let label: String
    @ViewBuilder let content: () -> Content

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 16) {
            Text(label.uppercased())
                .font(Theme.Font.micro)
                .kerning(Theme.Metric.microTracking)
                .foregroundColor(Theme.textMuted)
                .frame(width: 92, alignment: .leading)
            content().frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// One finding of the basic check: severity chip, what failed, the rule and `file:line`, and how to fix it.
struct FindingRow: View {
    let finding: DetailFinding

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            ChipView(text: finding.severityLabel, tone: finding.severity == .critical ? .red : .orange,
                     symbol: finding.severity == .critical ? Theme.Symbol.critical : Theme.Symbol.warning)
                .frame(width: 84, alignment: .leading)
            VStack(alignment: .leading, spacing: 6) {
                Text(finding.what)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                Text(finding.reason)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.textMuted)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(Copy.text(.detailHowToFix).uppercased())
                        .font(Theme.Font.micro)
                        .kerning(Theme.Metric.microTracking)
                        .foregroundColor(Theme.textMuted)
                    Text(finding.remediation)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
    }
}
