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
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(Copy.text(.resultsTitle))
                    .font(Theme.Font.pageTitle)
                    .foregroundColor(Theme.text)
                Text(ResultsModel.scannedText(inventory))
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.textMuted)
                    .help(ResultsModel.scannedAbsolute(inventory))
                Spacer()
                if isBusy {
                    ProgressView().controlSize(.small)
                    Text(Copy.text(.scanning))
                        .font(Theme.Font.mono)
                        .foregroundColor(Theme.textMuted)
                }
                Menu(Copy.text(.selectMenu)) {
                    Button(Copy.text(.turnOff)) { model.openPicker(.turnOff) }
                        .disabled(!model.hasRows(for: .turnOff))
                    Button(Copy.text(.turnOn)) { model.openPicker(.turnOn) }
                        .disabled(!model.hasRows(for: .turnOn))
                    Button(Copy.text(.remove)) { model.openPicker(.remove) }
                        .disabled(!model.hasRows(for: .remove))
                }
                .fixedSize()
                .disabled(isBusy)
                Button(Copy.text(.scanAgain), action: onScanAgain)
                    .disabled(isBusy)
            }
            Text(ResultsModel.countsLine(ResultsSections.counts(inventory)))
                .font(Theme.Font.mono)
                .foregroundColor(Theme.textMuted)
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                 onDismiss: model.dismissSummary)
            }
            QuestionBar(model: model)
            if inventory.items.isEmpty {
                Text(Copy.text(.emptyInventory))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            if !inventory.items.isEmpty && model.sidebarSelection != .all
                && !inventory.items.contains(where: { model.sidebarSelection.includes($0.kind) }) {
                Text(Copy.format(.sidebarEmpty, model.sidebarSelection.title))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnCard()
            }
            List {
                ForEach(ResultsSections.make(inventory, category: model.sidebarSelection, managementAllowed: model.managementAllowed,
                                             actionsAllowed: model.rowActionsAllowed)) { section in
                    Section(header: Text(section.title)) {
                        ForEach(section.rows) { row in
                            ItemRowView(row: row, isBusy: isBusy) { action in
                                if action == .remove {
                                    model.requestRemove([row.id])
                                } else {
                                    Task { await model.perform(action, on: [row.id]) }
                                }
                            }
                        }
                    }
                }
            }
            HStack {
                Button(Copy.text(.getReport)) { model.openLeadForm(demo: false) }
                    .disabled(isBusy || model.isSubmittingLead)
                Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                    .disabled(isBusy || model.isSubmittingLead)
                Spacer()
                if model.restoreAvailable {
                    Button(Copy.text(.restoreButton)) { model.requestRestore() }
                        .buttonStyle(.borderless)
                        .foregroundColor(Theme.textMuted)
                        .disabled(isBusy)
                }
            }
            Text(Copy.text(.basicCheckScope))
                .font(Theme.Font.mono)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            if saveFailed {
                Text(Copy.text(.saveFailedNote))
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.textMuted)
            }
        }
        .padding(24)
    }
}
