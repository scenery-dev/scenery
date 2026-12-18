import SceneryKit
import SwiftUI

/// One tool's page, shown in place of the table, laid out like a Mac inspector in a reading column: a header
/// (the list's mark, the name, the kind and state in a few words, short notes, and every action at the trailing
/// edge), then where it is installed, what it contains, and the basic check with each finding and how to fix it.
/// Nothing actionable sits below the header, and nothing says the tool is fine.
struct ItemDetailView<Banners: View>: View {
    let detail: DetailPresentation
    let isBusy: Bool
    /// The width the page has (the column is capped at `DetailMetric.column`).
    var width: CGFloat = DetailMetric.column
    /// "Remove" (runs at once, can be undone) or "Remove…" (asks first).
    var removeTitle: String = Copy.text(.removeEllipsis)
    /// Escape. The visible Back control is the window toolbar's (and View > Back).
    let onBack: () -> Void
    let onAction: (RowAction) -> Void
    /// Show in Finder beside a copy's path (`~`-masked).
    var onReveal: (String) -> Void = { _ in }
    /// Teams mode, the runner could not read the state of the tools.
    var showSyncUnavailable = false
    /// The action notice and error banner: always below the header, never above it.
    @ViewBuilder let banners: () -> Banners

    private var column: CGFloat { min(max(width, 0), DetailMetric.column) }

    var body: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                header
                banners()
                if showSyncUnavailable { notice([Copy.text(.syncStateUnavailable)]) }
                if !detail.holdLines.isEmpty { notice(detail.holdLines) }
            }
            installedSection
            detailsSection
            checkSection.id(DetailMetric.checkAnchor)
        }
        .frame(maxWidth: column, alignment: .leading)
        // Escape returns to the table; zero size and hidden from VoiceOver.
        .background(
            Button("", action: onBack)
                .keyboardShortcut(.cancelAction)
                .opacity(0).frame(width: 0, height: 0)
                .accessibilityHidden(true))
    }

    private func notice(_ lines: [String]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(lines, id: \.self) { line in
                Text(line)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .warning)
    }

    // MARK: Header

    private var header: some View {
        let plan = HeaderActions(detail)
        return DetailHeader(
            name: detail.name, subtitle: detail.subtitle, notes: detail.notes, hasMark: detail.mark != .none,
            width: column, actionsWidth: plan.width,
            mark: { RowMarkView(mark: detail.mark, help: detail.markHelp, size: DetailMetric.markSize) },
            actions: { Group { actionButtons(plan) }.disabled(isBusy) })
    }

    /// The page's actions, primary first, then the others, Remove (destructive) last.
    @ViewBuilder private func actionButtons(_ plan: HeaderActions) -> some View {
        ForEach(Array(plan.leading.enumerated()), id: \.offset) { index, action in
            Button(RowActionTitle.text(action)) { onAction(action) }
                .buttonStyle(ScnButtonStyle(index == 0 && plan.primaryLeads ? .primary : .secondary, size: .sm))
        }
        if let dup = plan.duplicate {
            // Remove duplicate removes a copy: destructive, never the prominent button.
            let destructive = dup.primary == .removeDuplicate
            let variant: ScnButtonStyle.Variant = destructive ? .danger : (plan.leading.isEmpty ? .primary : .secondary)
            HStack(spacing: 2) {
                Button(RowActionTitle.text(dup.primary)) { onAction(dup.primary) }
                    .buttonStyle(ScnButtonStyle(variant, size: .sm))
                if !dup.menu.isEmpty {
                    PopUpMenuButton(
                        title: Copy.text(.duplicateMoreLabel), variant: destructive ? .secondary : variant,
                        items: dup.menu.map { action in
                            PopUpMenuButton.Item(title: RowActionTitle.text(action), isEnabled: true,
                                                 action: { onAction(action) })
                        },
                        symbol: "chevron.down", size: .sm)
                        .fixedSize()
                }
            }
        }
        ForEach(Array(plan.secondary.enumerated()), id: \.offset) { _, action in
            if action == .teamsFeature {
                Button { onAction(.teamsFeature) } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "lock.fill").accessibilityHidden(true)
                        Text(RowActionTitle.text(.teamsFeature))
                    }
                }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .help(Copy.text(.teamsLockHelp))
            } else {
                Button(RowActionTitle.text(action)) { onAction(action) }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
            }
        }
        if plan.remove {
            Button(removeTitle) { onAction(.remove) }
                .buttonStyle(ScnButtonStyle(.danger, size: .sm))
        }
    }

    // MARK: Sections

    /// Where it is: one row per client copy with its path and Show in Finder, or, for an installed plugin from
    /// a repository, what each AI client got.
    @ViewBuilder private var installedSection: some View {
        if !detail.clientLines.isEmpty {
            DetailSection(title: Copy.text(.detailInstalledIn)) {
                ClientLinesView(lines: detail.clientLines)
                    .padding(.vertical, -8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnCard(padding: EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
            }
        } else if !detail.installedIn.isEmpty {
            DetailSection(title: Copy.text(.detailInstalledIn)) {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(Array(detail.installedIn.enumerated()), id: \.element.id) { index, copy in
                        if index > 0 { ScnRowDivider() }
                        DetailPathRow(label: copy.clientLabel, path: copy.path, note: copy.note,
                                      onReveal: { onReveal(copy.path) })
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnCard(padding: EdgeInsets(top: 8, leading: 16, bottom: 8, trailing: 8))
            }
        }
    }

    private var hasDetails: Bool {
        !detail.parts.isEmpty || !detail.skillNames.isEmpty || !detail.mcpServers.isEmpty
            || detail.sourceLine != nil || detail.sceneryNote == Copy.text(.detailNoteManaged)
    }

    /// What it contains (a plugin), where it came from, and what Scenery did with it.
    @ViewBuilder private var detailsSection: some View {
        if hasDetails {
            DetailSection(title: Copy.text(.detailSectionDetails)) {
                DetailForm {
                    if !detail.parts.isEmpty {
                        DetailFieldRow(label: Copy.text(.catalogContains)) {
                            value(detail.parts.map { "\($0.label) \($0.count)" }.joined(separator: "  ·  "))
                        }
                    }
                    if !detail.skillNames.isEmpty {
                        DetailFieldRow(label: Copy.text(.catalogSkillsShort)) { names(detail.skillNames) }
                    }
                    if !detail.mcpServers.isEmpty {
                        DetailFieldRow(label: Copy.text(.detailMcpServers)) { names(detail.mcpServers) }
                    }
                    if let source = detail.sourceLine {
                        DetailFieldRow(label: Copy.text(.catalogSourceLabel)) { value(source).textSelection(.enabled) }
                    }
                    if let note = detail.sceneryNote, note == Copy.text(.detailNoteManaged) {
                        DetailFieldRow(label: Copy.text(.detailSceneryLabel)) { value(note) }
                    }
                }
            }
        }
    }

    private func value(_ text: String) -> some View {
        Text(text).font(Theme.Font.small).foregroundColor(Theme.text).fixedSize(horizontal: false, vertical: true)
    }

    private func names(_ list: [String]) -> some View {
        Text(list.joined(separator: ", "))
            .font(Theme.Font.mono)
            .foregroundColor(Theme.text)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// The basic check: each finding as its own item, or one quiet line; then what it does not cover.
    private var checkSection: some View {
        DetailSection(title: Copy.text(.detailCheck)) {
            if !detail.findingGroups.isEmpty {
                FindingsCard(groups: detail.findingGroups.map { ($0.clientLabel, $0.findings) },
                             closing: detail.nextSteps)
            } else if detail.notFullyCheckedNote == nil {
                DetailQuietLine(text: Copy.text(.detailNoFindings))
            }
            if let note = detail.notFullyCheckedNote {
                DetailQuietLine(text: note, mark: .warning)
            }
            if !detail.scopeNote.isEmpty {
                Text(detail.scopeNote)
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Which buttons the header shows and in what order: the actions that move the tool forward (Add to Scenery,
/// Turn on, Update, Finish install) with the first as the one prominent button, a Teams duplicate's
/// recommended action with its menu, then Open in portal, Share and the Teams lock, and Remove last.
struct HeaderActions {
    let leading: [RowAction]
    let duplicate: (primary: RowAction, menu: [RowAction])?
    let secondary: [RowAction]
    let remove: Bool

    var primaryLeads: Bool { !leading.isEmpty }

    init(_ detail: DetailPresentation) {
        let offered = TeamsActionButtons.Offered(detail)
        leading = [RowAction.manage, .turnOn, .update, .finishInstall].filter { detail.actions.contains($0) }
        duplicate = offered.duplicate
        var rest: [RowAction] = []
        if offered.portal { rest.append(.openInPortal) }
        if detail.moreActions.contains(.shareWithTeam) { rest.append(.shareWithTeam) }
        if detail.actions.contains(.teamsFeature) { rest.append(.teamsFeature) }
        secondary = rest
        remove = detail.actions.contains(.remove)
    }

    /// The width the buttons need on one line.
    var width: CGFloat {
        var titles = (leading + secondary).map { RowActionTitle.text($0) }
        if remove { titles.append(RowActionTitle.text(.remove)) }
        var extra: CGFloat = 0
        if let dup = duplicate {
            titles.append(RowActionTitle.text(dup.primary))
            if !dup.menu.isEmpty { extra += 36 }
        }
        if secondary.contains(.teamsFeature) { extra += 20 }
        return DetailActionsWidth.of(titles, extra: extra)
    }
}

/// Teams mode: which duplicate and portal actions a page offers (the header lays them out).
struct TeamsActionButtons {
    struct Offered {
        let choose, portal, remove, compare, use: Bool
        init(_ detail: DetailPresentation) {
            choose = detail.actions.contains(.chooseCopy)
            portal = detail.actions.contains(.openInPortal)
            remove = detail.actions.contains(.removeDuplicate)
            compare = detail.actions.contains(.compareCopy)
            use = detail.actions.contains(.useCopy)
        }
        var any: Bool { choose || portal || remove || compare }

        /// The one recommended action and the choices in the menu beside it.
        var duplicate: (primary: RowAction, menu: [RowAction])? {
            let menu = [compare ? RowAction.compareCopy : nil, use ? .useCopy : nil].compactMap { $0 }
            if remove { return (.removeDuplicate, menu) }
            if choose { return (.chooseCopy, menu) }
            if compare { return (.compareCopy, use ? [.useCopy] : []) }
            return nil
        }
    }
}
