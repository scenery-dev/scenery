import SceneryKit
import SwiftUI

/// One catalog item's page, laid out like an installed item's: name and kind, description, where it is
/// from and where it installs, the state, the findings of the basic check with how to fix them, and the buttons.
/// A plugin also lists what it contains and its skills, each with its own button.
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
    /// A plugin's card: the plan, what the last action did, and the card's button.
    var plan: PluginPlan? = nil
    var planLoading = false
    var planError: String? = nil
    var results: [ClientResult] = []
    var resultsAfterUpdate = false
    /// The card's one button (the model decides).
    var cardAction: PluginCardAction? = nil
    var onRunPluginAction: (PluginCardAction) -> Void = { _ in }
    /// The width the page has (the column is capped at `DetailMetric.column`).
    var width: CGFloat = DetailMetric.column
    @ViewBuilder let banners: () -> Banners

    private var item: CatalogItem { detail.item }
    private var isPlugin: Bool { item.kind == "plugin" }
    private var worst: Severity? {
        detail.findings.isEmpty ? nil : (detail.findings.contains { $0.severity == .critical } ? .critical : .high)
    }

    private var column: CGFloat { min(max(width, 0), DetailMetric.column) }

    var body: some View {
        VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
            VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                header
                banners()
                if let owner = detail.partOf { partOfNotice(owner) }
                if let note = detail.note, detail.partOf == nil {
                    Text(note)
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .scnNotice(tone: .info)
                }
                if let description = item.description, !description.isEmpty {
                    Text(description)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            detailsSection
            if hasCard { installCard }
            if isPlugin && !detail.memberSkills.isEmpty { memberSkillsSection }
            if (item.check.status != .notChecked || !detail.findings.isEmpty) && !(hasCard && PluginCardPresenter.showsFindings(
                    planLoaded: plan != nil, resultsShowing: !results.isEmpty, findings: detail.findings.count)) {
                findingsSection
            }
        }
        .frame(maxWidth: column, alignment: .leading)
        .background(
            Button("", action: onBack)
                .keyboardShortcut(.cancelAction)
                .opacity(0).frame(width: 0, height: 0)
                .accessibilityHidden(true))
    }

    /// A skill installed with a plugin is managed there: its page says so and goes back to the plugin.
    private func partOfNotice(_ owner: PartOfPlugin) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(Copy.format(.catalogPartOfNote, owner.name))
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            Button(Copy.format(.catalogOpenPlugin, owner.name)) { onOpen(owner.id) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .disabled(isBusy)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnNotice(tone: .info)
    }

    /// The state in words for the header's line under the name.
    private var stateWords: String {
        switch item.state {
        case .installed: return Copy.text(.catalogInstalled)
        case .updateAvailable: return Copy.text(.catalogStateUpdate)
        case .notSupported: return Copy.text(.catalogNotSupported)
        case .nameTaken: return Copy.text(.catalogNameTaken)
        case .contentsOnly: return Copy.text(.catalogContentsOnly)
        case .available: return Copy.text(.catalogNotInstalled)
        case .unknown: return ""
        }
    }

    private var subtitle: String {
        ([Copy.text(isPlugin ? .catalogKindPlugin : .catalogKindSkill), stateWords]
            + (worst == nil ? [] : [Copy.text(.failedCheckLabel)]))
            .filter { !$0.isEmpty }.joined(separator: " · ")
    }

    private var header: some View {
        let titles = actionTitles
        return DetailHeader(
            name: item.name, subtitle: subtitle, notes: [], hasMark: worst != nil,
            width: column, actionsWidth: DetailActionsWidth.of(titles),
            mark: {
                RowMarkView(mark: worst == .critical ? .critical : .warning,
                            help: Copy.text(worst == .critical ? .catalogFindingCritical : .catalogFindingWarning),
                            size: DetailMetric.markSize)
            },
            actions: { actionButtons.disabled(isBusy) })
    }

    /// Where it comes from, where it installs, and (a plugin) what it contains.
    private var detailsSection: some View {
        DetailSection(title: Copy.text(.detailSectionDetails)) {
            DetailForm {
                DetailFieldRow(label: Copy.text(.catalogSourceLabel)) {
                    Text(detail.repoLine).font(Theme.Font.small).foregroundColor(Theme.text)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                DetailFieldRow(label: Copy.text(.catalogInstallsToLabel)) {
                    Text(detail.installsTo).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if isPlugin {
                    DetailFieldRow(label: Copy.text(.catalogContains)) {
                        Text(detail.contents.map { "\($0.label) \($0.count)" }.joined(separator: "  ·  "))
                            .font(Theme.Font.small)
                            .foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if !detail.mcpServers.isEmpty {
                        DetailFieldRow(label: Copy.text(.detailMcpServers)) {
                            Text(detail.mcpServers.joined(separator: ", "))
                                .font(Theme.Font.mono).foregroundColor(Theme.text)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
            }
        }
    }

    // MARK: Plugin

    /// A plugin Scenery can install has the card (the card shows the findings itself).
    private var hasCard: Bool {
        isPlugin && item.external == nil && [.available, .installed, .updateAvailable].contains(item.state)
    }

    private var installCard: some View {
        PluginInstallCard(plan: plan, results: results, resultsAfterUpdate: resultsAfterUpdate, loading: planLoading, error: planError,
                          findings: detail.findings, missingClients: item.installed?.missingClients ?? [],
                          action: cardAction, undo: undoFor(item.id), name: item.name, isBusy: isBusy,
                          onRun: onRunPluginAction, onRetry: { onOpen(item.id) })
    }

    /// A plugin's skills, each with its own button.
    private var memberSkillsSection: some View {
        DetailSection(title: Copy.text(.catalogPluginSkills)) {
            VStack(spacing: 0) {
                ForEach(Array(detail.memberSkills.enumerated()), id: \.element.id) { index, row in
                    if index > 0 { ScnRowDivider() }
                    memberRow(row)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .scnCard(padding: EdgeInsets(top: 4, leading: 16, bottom: 4, trailing: 16))
        }
    }

    private func memberRow(_ row: CatalogRow) -> some View {
        HStack(alignment: .center, spacing: 12) {
            Button { onOpen(row.id) } label: {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(row.name).font(.system(size: 15, weight: .medium)).foregroundColor(Theme.text)
                            .lineLimit(1).truncationMode(.tail)
                        if row.mark != .none {
                            RowMarkView(mark: row.mark, help: row.markHelp, size: 13)
                        }
                    }
                    if let description = row.description, !description.isEmpty {
                        Text(description).font(Theme.Font.meta).foregroundColor(Theme.textMuted)
                            .lineLimit(1).truncationMode(.tail)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .overlay(PointingHandCursor())
            CatalogStateView(button: row.button, isPlugin: false, reason: row.reason, isBusy: isBusy,
                             onInstall: { onInstall([row.id]) }, onUpdate: { onUpdate([row.id]) },
                             name: row.name, onUndo: undoFor(row.id))
                .frame(width: TableColumns.state, alignment: .leading)
        }
        .padding(.vertical, Theme.Metric.cellVertical)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
    }

    // MARK: Findings

    private var findingsSection: some View {
        DetailSection(title: Copy.text(.detailCheck)) {
            if detail.findings.isEmpty {
                DetailQuietLine(text: Copy.text(item.check.status == .noKnownIndicators ? .detailNoFindings : .detailNotChecked),
                                mark: item.check.status == .noKnownIndicators ? .none : .warning)
            } else {
                FindingsCard(groups: [(nil, detail.findings)])
            }
            Text(Copy.text(.basicCheckScope))
                .font(Theme.Font.note)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    // MARK: Buttons

    private var canInstall: Bool { item.kind == "skill" && item.state == .available }
    /// The skill was installed on this page: Undo stands where Install was.
    private var undo: (() -> Void)? { item.kind == "skill" ? undoFor(item.id) : nil }
    // A skill installed with a plugin is updated and removed with the plugin.
    private var canUpdate: Bool { item.kind == "skill" && item.state == .updateAvailable && detail.partOf == nil }
    private var canUninstall: Bool {
        item.kind == "skill" && (item.state == .installed || item.state == .updateAvailable) && detail.partOf == nil
    }

    private var actionTitles: [String] {
        [canInstall ? Copy.text(.catalogInstall) : nil, undo != nil ? Copy.text(.undo) : nil,
         canUpdate ? Copy.text(.catalogUpdateEllipsis) : nil,
         canUninstall ? Copy.text(.catalogUninstallEllipsis) : nil].compactMap { $0 }
    }

    /// Install or Update (prominent), Undo of an install made here, then Uninstall… (destructive). A plugin's button lives on its card.
    @ViewBuilder private var actionButtons: some View {
        if canInstall {
            Button(Copy.text(.catalogInstall)) { onInstall([item.id]) }
                .buttonStyle(ScnButtonStyle(.primary, size: .sm))
        }
        if let undo {
            Button(Copy.text(.undo), action: undo)
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .help(Copy.text(.undoInstallHelp))
                .accessibilityLabel(Copy.format(.undoInstallNamed, item.name))
        }
        if canUpdate {
            Button(Copy.text(.catalogUpdateEllipsis)) { onUpdate([item.id]) }
                .buttonStyle(ScnButtonStyle(.primary, size: .sm))
        }
        if canUninstall {
            Button(Copy.text(.catalogUninstallEllipsis)) { onUninstall([item.id]) }
                .buttonStyle(ScnButtonStyle(.danger, size: .sm))
        }
    }
}
