import SceneryKit
import SwiftUI

/// One tool's page: the name with one meta row (kind, status, check) and the actions at the top right, then a
/// main column of unboxed sections (why it is held, the copies, what it contains, the basic check with each
/// finding) and a 300 pt facts column beside it (under it when the page is narrower than 700 pt).
/// Nothing actionable sits below the header.
struct ItemDetailView<Banners: View>: View {
    let detail: DetailPresentation
    let isBusy: Bool
    /// The width the page has.
    var width: CGFloat = 720
    /// "Remove" (runs at once, can be undone) or "Remove…" (asks first).
    var removeTitle: String = Copy.text(.removeEllipsis)
    /// Escape. The visible Back control is the window toolbar's (and View > Back).
    let onBack: () -> Void
    let onAction: (RowAction) -> Void
    /// Show in Finder for one copy's (`~`-masked) path.
    var onReveal: (String) -> Void = { _ in }
    /// Teams mode, the runner could not read the state of the tools.
    var showSyncUnavailable = false
    /// The action notice and error banner: always below the header, never above it.
    @ViewBuilder let banners: () -> Banners

    private static var factsWidth: CGFloat { Theme.Metric.factsWidth }
    private static var columnGap: CGFloat { 32 }
    private var sideBySide: Bool { width >= 700 }

    var body: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            ToolDetailHeader(name: detail.name, width: width, actionsWidth: actionsWidth,
                             meta: { ToolMetaRow(meta: detail.meta, kind: detail.kind) },
                             actions: { Group { actionButtons }.disabled(isBusy) })
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                banners()
                if showSyncUnavailable { notice(Copy.text(.syncStateUnavailable)) }
            }
            if sideBySide {
                HStack(alignment: .top, spacing: Self.columnGap) {
                    mainColumn.frame(maxWidth: .infinity, alignment: .leading)
                    facts.frame(width: Self.factsWidth)
                }
            } else {
                VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
                    mainColumn
                    facts
                }
            }
        }
        .frame(width: width, alignment: .leading)
        // Escape returns to the table; zero size and hidden from VoiceOver.
        .background(
            Button("", action: onBack)
                .keyboardShortcut(.cancelAction)
                .opacity(0).frame(width: 0, height: 0)
                .accessibilityHidden(true))
    }

    private func notice(_ line: String) -> some View {
        Text(shown: line)
            .font(Theme.Font.body)
            .foregroundColor(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice()
    }

    // MARK: Header

    private func title(_ action: DetailAction) -> String {
        action.action == .row(.remove) ? removeTitle : action.title
    }

    private var actionsWidth: CGFloat {
        let buttons = detail.headerActions.filter { $0.role != .more }
        let more: CGFloat = detail.headerActions.contains { $0.role == .more } ? 22 : 0
        // A link-role action is drawn as a secondary button with the arrow of a button that leaves the app.
        let leaves = buttons.filter { $0.role == .link }.count
        guard !buttons.isEmpty || more > 0 else { return 0 }
        return DetailActionsWidth.of(buttons.map(title), extra: more + CGFloat(leaves) * 17)
    }

    private func run(_ action: DetailAction) {
        switch action.action {
        case .showInFinder: detail.paths.forEach(onReveal)
        case .row(let row): onAction(row)
        default: break
        }
    }

    @ViewBuilder private var actionButtons: some View {
        ForEach(Array(detail.headerActions.enumerated()), id: \.offset) { _, action in
            switch action.role {
            case .more:
                QuietMoreButton(label: detail.name, menu: {
                    detail.moreEntries.map { entry in
                        PopUpMenuButton.Item(title: entry.title, isEnabled: entry.enabled, action: {
                            if case .row(let row) = entry.action { onAction(row) }
                        }, isDestructive: entry.destructive)
                    }
                })
            case .primary:
                Button(title(action)) { run(action) }.scnButton(.primary, isDefault: true)
            case .destructive:
                Button(title(action)) { run(action) }.scnButton(.destructive)
            case .link:
                Button(title(action)) { run(action) }.scnButton(.secondary, leavesApp: true)
            case .secondary:
                Button(title(action)) { run(action) }.scnButton(.secondary)
            }
        }
    }

    // MARK: Main column

    private var mainColumn: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            if let line = detail.revokedLine {
                DetailSection(title: Copy.text(.detailWhatHappened)) { value(line) }
            }
            if let reason = detail.heldReason {
                DetailSection(title: Copy.text(.detailHeldTitle)) { value(reason) }
            }
            if !detail.copiesTable.isEmpty {
                DetailSection(title: Copy.text(.detailCopiesTitle), count: String(detail.copiesTable.count)) {
                    DetailCopiesTable(copies: detail.copiesTable, onReveal: onReveal)
                }
            }
            if let restart = detail.restartNote { value(restart) }
            clientLinesSection
            detailsSection
            if showsCheck { checkSection.id(DetailMetric.checkAnchor) }
        }
    }

    private var facts: some View { DetailFactsColumn(groups: detail.factGroups, onReveal: onReveal) }

    private func value(_ text: String) -> some View {
        Text(shown: text).font(Theme.Font.body).foregroundColor(Theme.textSecondary).fixedSize(horizontal: false, vertical: true)
    }

    /// An installed plugin from a repository: what each AI client got.
    @ViewBuilder private var clientLinesSection: some View {
        if !detail.clientLines.isEmpty {
            DetailSection(title: Copy.text(.detailInstalledIn)) {
                ClientLinesView(lines: detail.clientLines).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private var hasDetails: Bool {
        !detail.parts.isEmpty || !detail.skillNames.isEmpty || !detail.mcpServers.isEmpty || detail.sourceLine != nil
    }

    /// What a plugin contains and where the tool came from.
    @ViewBuilder private var detailsSection: some View {
        if hasDetails {
            DetailSection(title: Copy.text(.detailSectionDetails)) {
                VStack(alignment: .leading, spacing: 8) {
                    if !detail.parts.isEmpty {
                        DetailFieldRow(label: Copy.text(.catalogContains)) {
                            body13(detail.parts.map { "\($0.label) \($0.count)" }.joined(separator: "  ·  "))
                        }
                    }
                    if !detail.skillNames.isEmpty {
                        DetailFieldRow(label: Copy.text(.catalogSkillsShort)) { names(detail.skillNames) }
                    }
                    if !detail.mcpServers.isEmpty {
                        DetailFieldRow(label: Copy.text(.detailMcpServers)) { names(detail.mcpServers) }
                    }
                    if let source = detail.sourceLine {
                        DetailFieldRow(label: Copy.text(.catalogSourceLabel)) { body13(source).textSelection(.enabled) }
                    }
                }
            }
        }
    }

    private func body13(_ text: String) -> some View {
        Text(shown: text).font(Theme.Font.body).foregroundColor(Theme.text).fixedSize(horizontal: false, vertical: true)
    }

    private func names(_ list: [String]) -> some View {
        Text(shown: list.joined(separator: ", "))
            .font(Theme.Font.mono)
            .foregroundColor(Theme.text)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }

    // MARK: Basic check

    /// Free mode always has its Basic check. Teams shows it only with something to say (its facts carry the result).
    private var showsCheck: Bool {
        guard detail.revokedLine == nil else { return false }
        return !detail.teamsState || !detail.findingGroups.isEmpty || detail.notFullyCheckedNote != nil
    }

    private var checkSection: some View {
        DetailSection(title: Copy.text(.detailCheck), count: detail.findingsCountText) {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                ForEach(Array(detail.findingGroups.enumerated()), id: \.offset) { groupIndex, group in
                    VStack(alignment: .leading, spacing: 0) {
                        if groupIndex > 0 { ScnRowDivider().padding(.bottom, 12) }
                        if let label = group.clientLabel {
                            Text(shown: label)
                                .font(Theme.Font.bodyMedium)
                                .foregroundColor(Theme.textSecondary)
                                .padding(.bottom, 8)
                                .accessibilityAddTraits(.isHeader)
                        }
                        ForEach(Array(group.findings.enumerated()), id: \.offset) { index, finding in
                            if index > 0 { ScnRowDivider().padding(.vertical, 12) }
                            DetailFindingRow(finding: finding)
                        }
                    }
                }
                if detail.findingGroups.isEmpty && detail.notFullyCheckedNote == nil {
                    DetailQuietLine(text: Copy.text(.detailNoFindings))
                }
                if let note = detail.notFullyCheckedNote { DetailQuietLine(text: note, mark: .warning) }
                if let note = detail.checkNote {
                    Text(shown: note)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }
}
