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
    /// A plugin's card: the plan, what the last action did, and the card's button.
    var plan: PluginPlan? = nil
    var planLoading = false
    var planError: String? = nil
    var results: [ClientResult] = []
    var resultsAfterUpdate = false
    /// The card's one button (the model decides).
    var cardAction: PluginCardAction? = nil
    var onRunPluginAction: (PluginCardAction) -> Void = { _ in }
    @ViewBuilder let banners: () -> Banners

    private var item: CatalogItem { detail.item }
    private var isPlugin: Bool { item.kind == "plugin" }
    private var worst: Severity? {
        detail.findings.isEmpty ? nil : (detail.findings.contains { $0.severity == .critical } ? .critical : .high)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            titleRow
            banners()
            if let description = item.description, !description.isEmpty {
                Text(description)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            detailsCard
            if hasCard { installCard }
            if isPlugin { pluginCard }
            if (item.check.status != .notChecked || !detail.findings.isEmpty) && !(hasCard && PluginCardPresenter.showsFindings(
                    planLoaded: plan != nil, resultsShowing: !results.isEmpty, findings: detail.findings.count)) {
                findingsCard
            }
            if let owner = detail.partOf { partOfNotice(owner) }
            if let note = detail.note, detail.partOf == nil {
                Text(note)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .blue)
            }
            actionsRow
            Text(Copy.text(.basicCheckScope))
                .font(Theme.Font.note)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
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
        .scnNotice(tone: .blue)
    }

    private var titleRow: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(item.name)
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
                .lineLimit(2)
                .truncationMode(.middle)
            CatalogFailIcon(worst: worst, size: 20)
            ChipView(text: Copy.text(isPlugin ? .catalogKindPlugin : .catalogKindSkill), tone: .gray)
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    private var detailsCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            DetailFieldRow(label: Copy.text(.catalogSourceLabel)) {
                Text(detail.repoLine).font(Theme.Font.small).foregroundColor(Theme.text)
                    .textSelection(.enabled)
            }
            DetailFieldRow(label: Copy.text(.catalogInstallsToLabel)) {
                Text(detail.installsTo).font(Theme.Font.small).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            DetailFieldRow(label: Copy.text(.detailState)) { stateView }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    @ViewBuilder private var stateView: some View {
        switch item.state {
        case .installed: ChipView(text: Copy.text(.catalogInstalled), tone: .gray, symbol: Theme.Symbol.installed)
        case .updateAvailable:
            ChipView(text: Copy.text(.catalogUpdate), tone: .blue)
        case .notSupported: ChipView(text: Copy.text(.catalogNotSupported), tone: .gray)
        case .nameTaken: ChipView(text: Copy.text(.catalogNameTaken), tone: .gray)
        case .contentsOnly: ChipView(text: Copy.text(.catalogContentsOnly), tone: .gray)
        case .available: Text(Copy.text(.catalogNotInstalled)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
        case .unknown: EmptyView()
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
                          action: cardAction, isBusy: isBusy,
                          onRun: onRunPluginAction, onRetry: { onOpen(item.id) })
    }

    private var pluginCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            DetailFieldRow(label: Copy.text(.catalogContains)) {
                Text(detail.contents.map { "\($0.label) \($0.count)" }.joined(separator: "  ·  "))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !detail.mcpServers.isEmpty {
                DetailFieldRow(label: Copy.text(.catalogMcpShort)) {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(detail.mcpServers, id: \.self) { name in
                            Text(name).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                        }
                        Text(Copy.text(.catalogMcpListed))
                            .font(Theme.Font.note).foregroundColor(Theme.textMuted)
                    }
                }
            }
            if !detail.memberSkills.isEmpty {
                ScnRowDivider()
                Text(Copy.text(.catalogPluginSkills))
                    .font(Theme.Font.sectionTitle)
                    .foregroundColor(Theme.text)
                VStack(spacing: 0) {
                    ForEach(Array(detail.memberSkills.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { ScnRowDivider() }
                        memberRow(row)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    private func memberRow(_ row: CatalogRow) -> some View {
        HStack(alignment: .center, spacing: 12) {
            Button { onOpen(row.id) } label: {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(row.name).font(.system(size: 15, weight: .medium)).foregroundColor(Theme.text)
                            .lineLimit(1).truncationMode(.tail)
                        CatalogFailIcon(worst: row.failing ? (row.worst ?? .high) : nil)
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
                             onInstall: { onInstall([row.id]) }, onUpdate: { onUpdate([row.id]) })
                .frame(width: TableColumns.state, alignment: .leading)
        }
        .padding(.vertical, Theme.Metric.cellVertical)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
    }

    // MARK: Findings

    private var findingsCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(Copy.text(.detailCheck))
                .font(Theme.Font.sectionTitle)
                .foregroundColor(Theme.text)
            if detail.findings.isEmpty {
                Text(Copy.text(item.check.status == .noKnownIndicators ? .detailNoFindings : .detailNotChecked))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                ForEach(Array(detail.findings.enumerated()), id: \.offset) { index, finding in
                    if index > 0 { ScnRowDivider() }
                    FindingRow(finding: finding)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    // MARK: Buttons

    @ViewBuilder private var actionsRow: some View {
        let canInstall = item.kind == "skill" && item.state == .available
        // A skill installed with a plugin is updated and removed with the plugin.
        let alone = detail.partOf == nil
        let canUpdate = item.kind == "skill" && item.state == .updateAvailable && alone
        let canUninstall = item.kind == "skill" && (item.state == .installed || item.state == .updateAvailable) && alone
        if canInstall || canUpdate || canUninstall {
            HStack(spacing: 12) {
                if canInstall {
                    Button(Copy.text(.catalogInstall)) { onInstall([item.id]) }
                        .buttonStyle(ScnButtonStyle(.primary))
                }
                if canUpdate {
                    Button(Copy.text(.catalogUpdate)) { onUpdate([item.id]) }
                        .buttonStyle(ScnButtonStyle(.primary))
                }
                if canUninstall {
                    Button(Copy.text(.catalogUninstall)) { onUninstall([item.id]) }
                        .buttonStyle(ScnButtonStyle(.danger))
                }
            }
            .disabled(isBusy)
        }
    }
}
