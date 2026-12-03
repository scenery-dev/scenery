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
                    .font(Theme.heading(28))
                    .foregroundColor(Theme.text)
                Text(ResultsModel.scannedText(inventory))
                    .font(Theme.mono)
                    .foregroundColor(Theme.textCaption)
                    .help(ResultsModel.scannedAbsolute(inventory))
                Spacer()
                if isBusy {
                    ProgressView().controlSize(.small)
                    Text(Copy.text(.scanning))
                        .font(Theme.mono)
                        .foregroundColor(Theme.textCaption)
                }
                Button(Copy.text(.scanAgain), action: onScanAgain)
                    .disabled(isBusy)
            }
            Text(ResultsModel.countsLine(ResultsSections.counts(inventory)))
                .font(Theme.mono)
                .foregroundColor(Theme.textSupporting)
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                                 onDismiss: model.dismissSummary)
            }
            QuestionBar(model: model)
            if inventory.items.isEmpty {
                Text(Copy.text(.emptyInventory))
                    .font(Theme.small)
                    .foregroundColor(Theme.textSupporting)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            List {
                ForEach(ResultsSections.make(inventory, managementAllowed: true)) { section in
                    Section(header: Text(section.title)) {
                        ForEach(section.rows) { row in
                            ItemRowView(row: row, isBusy: isBusy) { Task { await model.manage(ids: [row.id]) } }
                        }
                    }
                }
            }
            Text(Copy.text(.basicCheckScope))
                .font(Theme.mono)
                .foregroundColor(Theme.textCaption)
                .fixedSize(horizontal: false, vertical: true)
            if saveFailed {
                Text(Copy.text(.saveFailedNote))
                    .font(Theme.mono)
                    .foregroundColor(Theme.textCaption)
            }
        }
        .padding(24)
        .sheet(item: pickerBinding) { _ in
            if let picker = model.picker {
                PickerSheet(picker: picker, isBusy: isBusy,
                            onConfirm: { ids in Task { await model.manage(ids: ids) } },
                            onCancel: { model.picker = nil })
            }
        }
        .background(Color.clear.sheet(isPresented: confirmBinding) {
            FlaggedConfirmSheet(
                rows: model.confirmFlagged ?? [],
                onManageAll: { Task { await model.manageAll() } },
                onChoose: { model.confirmFlagged = nil; model.openPicker(.manage) },
                onCancel: { model.confirmFlagged = nil })
        })
        .background(Color.clear.sheet(item: conflictBinding) { group in
            ConflictSheet(
                group: group, inventory: inventory,
                onKeep: { keep in Task { await model.resolveConflict(group, keep: keep) } },
                onCancel: { model.dismissConflict() })
        })
    }

    private var pickerBinding: Binding<PickerSheetID?> {
        Binding(get: { model.picker == nil ? nil : PickerSheetID() }, set: { if $0 == nil { model.picker = nil } })
    }

    private var confirmBinding: Binding<Bool> {
        Binding(get: { model.confirmFlagged != nil }, set: { if !$0 { model.confirmFlagged = nil } })
    }

    private var conflictBinding: Binding<ConflictGroup?> {
        Binding(get: { model.pendingConflict }, set: { if $0 == nil { model.dismissConflict() } })
    }
}

private struct PickerSheetID: Identifiable { let id = 0 }
