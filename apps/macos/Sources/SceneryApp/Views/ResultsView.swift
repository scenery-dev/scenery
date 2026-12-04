import SceneryKit
import SwiftUI

struct ResultsView: View {
    @ObservedObject var model: AppModel
    let scan: SavedScan
    let onScanAgain: () -> Void
    private var isBusy: Bool { model.isBusy }
    private var saveFailed: Bool { model.saveFailed }

    var body: some View {
        let inventory = scan.snapshot.inventory
        let sections = ResultsSections.make(inventory, category: model.sidebarSelection,
                                            managementAllowed: model.managementAllowed,
                                            actionsAllowed: model.rowActionsAllowed)
        GeometryReader { geo in
            let contentWidth = max(0, geo.size.width - 2 * Theme.Metric.pagePadding)
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
                    titleRow(inventory)
                    Text(ResultsModel.countsLine(ResultsSections.counts(inventory)))
                        .font(Theme.Font.small)
                        .foregroundColor(Theme.textMuted)
                    if model.lastSummary != nil || model.actionMessage != nil {
                        ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                         onDismiss: model.dismissSummary)
                    }
                    QuestionBar(model: model)
                    content(inventory, sections, contentWidth)
                    footer
                }
                .padding(Theme.Metric.pagePadding)
                .frame(width: geo.size.width, alignment: .topLeading)
            }
        }
    }

    @ViewBuilder private func content(_ inventory: Inventory, _ sections: [ClientSection], _ width: CGFloat) -> some View {
        if sections.isEmpty {
            if inventory.items.isEmpty {
                EmptyStateCard(symbol: "tray", line: Copy.text(.emptyInventory))
            } else {
                EmptyStateCard(symbol: SidebarView.symbols[model.sidebarSelection] ?? "tray",
                               line: Copy.format(.sidebarEmpty, model.sidebarSelection.title))
            }
        } else {
            ResultsTable(sections: sections, width: width, isBusy: isBusy) { action, row in
                if action == .remove {
                    model.requestRemove([row.id])
                } else {
                    Task { await model.perform(action, on: [row.id]) }
                }
            }
        }
    }

    private func titleRow(_ inventory: Inventory) -> some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(Copy.text(.resultsTitle))
                    .font(Theme.Font.pageTitle)
                    .kerning(Theme.Metric.pageTitleTracking)
                    .foregroundColor(Theme.text)
                    .lineLimit(1)
                Text(ResultsModel.scannedText(inventory))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .help(ResultsModel.scannedAbsolute(inventory))
            }
            Spacer(minLength: 12)
            if isBusy {
                ProgressView().controlSize(.small)
                Text(Copy.text(.scanning))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
            }
            CollapsedManageButton(model: model)
            selectMenu
            Button(Copy.text(.scanAgain), action: onScanAgain)
                .buttonStyle(ScnButtonStyle(.secondary))
                .disabled(isBusy)
        }
    }

    private var selectMenu: some View {
        PopUpMenuButton(title: Copy.text(.selectMenu), variant: .secondary, items: [
            .init(title: Copy.text(.turnOff), isEnabled: model.hasRows(for: .turnOff)) { model.openPicker(.turnOff) },
            .init(title: Copy.text(.turnOn), isEnabled: model.hasRows(for: .turnOn)) { model.openPicker(.turnOn) },
            .init(title: Copy.text(.remove), isEnabled: model.hasRows(for: .remove)) { model.openPicker(.remove) },
        ])
        .disabled(isBusy)
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Button(Copy.text(.getReport)) { model.openLeadForm(demo: false) }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .disabled(isBusy || model.isSubmittingLead)
                Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .disabled(isBusy || model.isSubmittingLead)
                Spacer()
                if model.restoreAvailable {
                    Button(Copy.text(.restoreButton)) { model.requestRestore() }
                        .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
                        .disabled(isBusy)
                }
            }
            Text(Copy.text(.basicCheckScope))
                .font(Theme.Font.note)
                .foregroundColor(Theme.textFaint)
                .fixedSize(horizontal: false, vertical: true)
            if saveFailed {
                Text(Copy.text(.saveFailedNote))
                    .font(Theme.Font.note)
                    .foregroundColor(Theme.textFaint)
            }
        }
    }
}
