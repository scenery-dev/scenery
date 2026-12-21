import SceneryKit
import SwiftUI

/// One catalog item's page, built like an installed tool's: the name with one meta row (kind, status, check) and
/// the actions at the top right, then a main column of unboxed sections and a 300 pt facts column beside it (under
/// it when the page is narrower than 700 pt). A plugin's main column reads what each AI client would get, its
/// skills and the basic check. Nothing actionable sits below the header.
struct CatalogDetailView<Banners: View>: View {
    let detail: CatalogDetail
    let isBusy: Bool
    /// Escape. The visible Back control is the window toolbar's (and View > Back).
    let onBack: () -> Void
    let onOpen: (String) -> Void
    let onInstall: ([String]) -> Void
    let onUpdate: ([String]) -> Void
    let onUninstall: ([String]) -> Void
    /// Undo of an Install made on this page, by catalog id; nil when there is none.
    var undoFor: (String) -> (() -> Void)? = { _ in nil }
    /// A plugin's plan, what the last action did, and the header's one action button (the model decides).
    var plan: PluginPlan? = nil
    var planLoading = false
    var planError: String? = nil
    var results: [ClientResult] = []
    var resultsAfterUpdate = false
    var cardAction: PluginCardAction? = nil
    var onRunPluginAction: (PluginCardAction) -> Void = { _ in }
    /// The width the page has.
    var width: CGFloat = 720
    @ViewBuilder let banners: () -> Banners

    private var item: CatalogItem { detail.item }
    private var isPlugin: Bool { item.kind == "plugin" }
    private static var factsWidth: CGFloat { Theme.Metric.factsWidth }
    private static var columnGap: CGFloat { 32 }
    private var sideBySide: Bool { width >= 700 }

    var body: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            ToolDetailHeader(name: item.name, width: width, actionsWidth: DetailActionsWidth.of(actionTitles),
                             meta: { ToolMetaRow(meta: detail.meta, kind: isPlugin ? .plugin : .skill) },
                             actions: { Group { actionButtons }.disabled(isBusy) })
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                banners()
                if let owner = detail.partOf { partOfNotice(owner) }
                if let note = detail.note, detail.partOf == nil { notice(note) }
            }
            if sideBySide {
                HStack(alignment: .top, spacing: Self.columnGap) {
                    mainColumn.frame(maxWidth: .infinity, alignment: .leading)
                    DetailFactsColumn(groups: detail.factGroups).frame(width: Self.factsWidth)
                }
            } else {
                VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
                    mainColumn
                    DetailFactsColumn(groups: detail.factGroups)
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

    private func notice(_ text: String) -> some View {
        Text(shown: text)
            .font(Theme.Font.body)
            .foregroundColor(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice()
    }

    /// A skill installed with a plugin is managed there: its page says so and goes back to the plugin.
    private func partOfNotice(_ owner: PartOfPlugin) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(Copy.format(.catalogPartOfNote, owner.name))
                .font(Theme.Font.body)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Button(Copy.format(.catalogOpenPlugin, owner.name)) { onOpen(owner.id) }
                .scnButton(.secondary, size: .small)
                .disabled(isBusy)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice()
    }

    // MARK: Main column

    private var mainColumn: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            if let description = item.description, !description.isEmpty {
                Text(shown: description)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if hasCard { planSection }
            if isPlugin && !detail.memberSkills.isEmpty { memberSkillsSection }
            if item.check.status != .notChecked || !detail.findings.isEmpty { checkSection.id(DetailMetric.checkAnchor) }
        }
    }

    // MARK: Plugin plan

    /// A plugin Scenery can install has the plan (what each client gets); the header holds its button.
    private var hasCard: Bool {
        isPlugin && item.external == nil && [.available, .installed, .updateAvailable].contains(item.state)
    }

    /// At least one client would get something. Without it Install has nothing to do.
    private var canDeliver: Bool {
        plan?.clients.contains { [.everything, .skillsOnly, .someParts].contains($0.summary) } ?? false
    }

    private var heading: CardHeading { PluginCardPresenter.heading(action: cardAction, resultsShowing: !results.isEmpty) }

    private var planSection: some View {
        // The install plan says where it installs beside the title; the other states say their line under it.
        DetailSection(title: heading.title, count: cardAction == .install ? heading.intro : nil) {
            VStack(alignment: .leading, spacing: 12) {
                if cardAction != .install, let intro = heading.intro {
                    Text(shown: intro).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                planContent
            }
        }
    }

    @ViewBuilder private var planContent: some View {
        if !results.isEmpty {
            ClientPlanTable(lines: PluginCardPresenter.resultLines(results, afterUpdate: resultsAfterUpdate))
        } else if let plan {
            ClientPlanTable(lines: PluginCardPresenter.planLines(plan, action: cardAction,
                                                                 missing: item.installed?.missingClients ?? []))
            if cardAction == .install && !canDeliver {
                Text(Copy.text(.pluginNothingDeliverable))
                    .font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        } else if planLoading {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Copy.text(.pluginPlanLoadingLabel)).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
            }
            .accessibilityElement(children: .combine)
        } else if let planError {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(shown: planError)
                    .font(Theme.Font.body).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 12)
                Button(Copy.text(.tryAgain)) { onOpen(item.id) }
                    .scnButton(.secondary, size: .small)
                    .disabled(isBusy)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnNotice()
        }
    }

    // MARK: Skills in the plugin

    /// A plugin's skills as a plain list: the skill (opens its page) and its status.
    private var memberSkillsSection: some View {
        DetailSection(title: Copy.text(.catalogPluginSkills)) {
            VStack(alignment: .leading, spacing: 0) {
                ScnRowDivider()
                ForEach(Array(detail.memberSkills.enumerated()), id: \.element.id) { index, row in
                    if index > 0 { ScnRowDivider() }
                    memberRow(row)
                }
                ScnRowDivider()
            }
        }
    }

    private func memberRow(_ row: CatalogRow) -> some View {
        HStack(alignment: .center, spacing: 8) {
            Image(systemName: ItemKind.skill.symbolName)
                .font(Theme.Font.body)
                .foregroundColor(Theme.kindIcon)
                .accessibilityHidden(true)
            Button { onOpen(row.id) } label: {
                Text(shown: row.name).font(Theme.Font.body).foregroundColor(Theme.text)
                    .lineLimit(1).truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .shownHelp(row.description)
            if let status = row.status { StatusLabel(status) }
        }
        .padding(.vertical, 10)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.announcement)
    }

    // MARK: Basic check

    private var checkSection: some View {
        DetailSection(title: Copy.text(.detailCheck)) {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                if detail.findings.isEmpty {
                    if item.check.status == .noKnownIndicators {
                        Text(Copy.text(.checkNoFindings)).font(Theme.Font.body).foregroundColor(Theme.text)
                    } else {
                        DetailQuietLine(text: Copy.text(.detailNotChecked), mark: .warning)
                    }
                } else {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(detail.findings.enumerated()), id: \.offset) { index, finding in
                            if index > 0 { ScnRowDivider().padding(.vertical, 12) }
                            DetailFindingRow(finding: finding)
                        }
                    }
                }
                Text(Copy.text(.catalogCheckNote))
                    .font(Theme.Font.caption)
                    .foregroundColor(Theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    // MARK: Header buttons

    /// The skill installed on this page, or the plugin: Undo stands where Install was.
    private var undo: (() -> Void)? { undoFor(item.id) }
    private var canInstall: Bool { !isPlugin && item.state == .available && undo == nil }
    // A skill installed with a plugin is updated and removed with the plugin.
    private var canUpdate: Bool { !isPlugin && item.state == .updateAvailable && detail.partOf == nil }
    private var canUninstall: Bool {
        !isPlugin && (item.state == .installed || item.state == .updateAvailable) && detail.partOf == nil
    }
    /// The plugin's one primary button, unless Undo has taken its place.
    private var pluginButton: PluginCardAction? { isPlugin && hasCard && undo == nil ? cardAction : nil }

    private var actionTitles: [String] {
        [canInstall ? Copy.text(.catalogInstall) : nil,
         pluginButton.map(Self.title),
         undo != nil ? Copy.text(.undo) : nil,
         canUpdate ? Copy.text(.catalogUpdateEllipsis) : nil,
         canUninstall ? Copy.text(.catalogUninstallEllipsis) : nil].compactMap { $0 }
    }

    static func title(_ action: PluginCardAction) -> String {
        switch action {
        case .install: return Copy.text(.pluginInstall)
        case .update: return Copy.text(.pluginUpdate)
        case .finishInstall: return Copy.text(.pluginFinishInstall)
        }
    }

    /// Install or Update (the one prominent button), or Undo of an install made here, then Uninstall…
    /// (destructive, asks first).
    @ViewBuilder private var actionButtons: some View {
        if canInstall {
            Button(Copy.text(.catalogInstall)) { onInstall([item.id]) }.scnButton(.primary, isDefault: true)
        }
        if let action = pluginButton {
            Button(Self.title(action)) { onRunPluginAction(action) }
                .scnButton(.primary, isDefault: true)
                .disabled(planLoading || plan == nil || (action == .install && !canDeliver))
        }
        if let undo {
            Button(Copy.text(.undo), action: undo)
                .scnButton(.secondary)
                .help(Copy.text(.undoInstallHelp))
                .accessibilityLabel(Copy.format(.undoInstallNamed, item.name))
        }
        if canUpdate {
            Button(Copy.text(.catalogUpdateEllipsis)) { onUpdate([item.id]) }.scnButton(.primary, isDefault: true)
        }
        if canUninstall {
            Button(Copy.text(.catalogUninstallEllipsis)) { onUninstall([item.id]) }.scnButton(.destructive)
        }
    }
}
