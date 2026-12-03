import SceneryKit
import SwiftUI

struct ResultsView: View {
    @ObservedObject var model: AppModel
    let scan: SavedScan
    let onScanAgain: () -> Void
    private var isBusy: Bool { model.isBusy }
    private var saveFailed: Bool { model.saveFailed }
    @State private var presentedOutcome: LeadOutcome?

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
                if model.enableVisible {
                    Button(Copy.text(.enableSync)) { model.openEnable() }
                        .disabled(isBusy)
                } else if !model.managementAllowed {
                    Button(Copy.text(.statusButton)) { model.showStatus() }
                        .disabled(isBusy)
                }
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
                ForEach(ResultsSections.make(inventory, managementAllowed: model.managementAllowed)) { section in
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
                    .disabled(model.isSubmittingLead)
                Button(Copy.text(.requestDemo)) { model.openLeadForm(demo: true) }
                    .disabled(model.isSubmittingLead)
                Spacer()
                if model.restoreAvailable {
                    Button(Copy.text(.restoreButton)) { model.requestRestore() }
                        .buttonStyle(.borderless)
                        .foregroundColor(Theme.textSupporting)
                        .disabled(isBusy)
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
                            onConfirm: { ids in
                                switch picker.mode {
                                case .manage: Task { await model.manage(ids: ids) }
                                case .turnOff: Task { await model.perform(.turnOff, on: ids) }
                                case .turnOn: Task { await model.perform(.turnOn, on: ids) }
                                case .remove: model.requestRemove(ids)
                                }
                            },
                            onCancel: { model.cancelPicker() })
            }
        }
        .background(Color.clear.sheet(isPresented: confirmBinding) {
            FlaggedConfirmSheet(
                rows: model.confirmFlagged ?? [],
                onManageAll: { Task { await model.manageAll() } },
                onChoose: { model.confirmFlagged = nil; model.openPicker(.manage) },
                onCancel: { model.confirmFlagged = nil })
        })
        .background(Color.clear.sheet(item: upgradeBinding) { reason in
            UpgradeSheet(reason: reason,
                         onRequestDemo: {
                             model.dismissUpgrade()
                             // Let this sheet finish closing before the next one opens.
                             DispatchQueue.main.async { model.openLeadForm(demo: true) }
                         },
                         onEnableSync: {
                             model.dismissUpgrade()
                             // Let this sheet finish closing before the screen changes.
                             DispatchQueue.main.async { model.enableFromUpgrade() }
                         },
                         onClose: { model.dismissUpgrade() })
        })
        .background(Color.clear.sheet(isPresented: leadFormBinding) { LeadFormView(model: model) })
        .background(Color.clear.sheet(isPresented: outcomeBinding) {
            if let outcome = presentedOutcome {
                ReportSavedView(outcome: outcome, onClose: { model.closeLeadOutcome() })
            }
        })
        // The thanks sheet waits one runloop tick so the form sheet is gone first.
        .onReceive(model.$leadOutcome) { outcome in
            DispatchQueue.main.async { presentedOutcome = outcome }
        }
        .background(Color.clear.alert(isPresented: removeBinding) {
            // The ids are captured now: SwiftUI may clear the binding before a button runs.
            let ids = model.pendingRemove ?? []
            return Alert(title: Text(Copy.text(.remove)),
                  message: Text(model.confirmRemove(ids)),
                  primaryButton: .destructive(Text(Copy.text(.removeConfirmButton))) {
                      Task { await model.perform(.remove, on: ids) }
                  },
                  secondaryButton: .cancel(Text(Copy.text(.cancel))) { model.cancelRemove() })
        })
        .background(Color.clear.alert(isPresented: restoreBinding) {
            Alert(title: Text(Copy.text(.restoreConfirmTitle)),
                  message: Text(Copy.text(.restoreConfirmBody)),
                  primaryButton: .destructive(Text(Copy.text(.restoreConfirmButton))) {
                      Task { await model.confirmPendingRestore() }
                  },
                  secondaryButton: .cancel(Text(Copy.text(.cancel))) { model.cancelRestore() })
        })
        .background(Color.clear.sheet(item: conflictBinding) { group in
            ConflictSheet(
                group: group, inventory: inventory,
                onKeep: { keep in Task { await model.resolveConflict(group, keep: keep) } },
                onCancel: { model.cancelConflicts() })
        })
    }

    private var pickerBinding: Binding<PickerSheetID?> {
        Binding(get: { model.picker == nil ? nil : PickerSheetID() }, set: { if $0 == nil { model.picker = nil } })
    }

    private var confirmBinding: Binding<Bool> {
        Binding(get: { model.confirmFlagged != nil }, set: { if !$0 { model.confirmFlagged = nil } })
    }

    private var upgradeBinding: Binding<UpgradeReason?> {
        Binding(get: { model.upgradePrompt }, set: { if $0 == nil { model.dismissUpgrade() } })
    }

    private var leadFormBinding: Binding<Bool> {
        Binding(get: { model.leadFlow != nil }, set: { if !$0 { model.closeLeadForm() } })
    }

    private var outcomeBinding: Binding<Bool> {
        Binding(get: { presentedOutcome != nil }, set: { if !$0 { model.closeLeadOutcome() } })
    }

    private var removeBinding: Binding<Bool> {
        Binding(get: { model.pendingRemove != nil }, set: { if !$0 { model.dismissRemoveAlert() } })
    }

    private var restoreBinding: Binding<Bool> {
        Binding(get: { model.pendingRestore }, set: { if !$0 { model.cancelRestore() } })
    }

    private var conflictBinding: Binding<ConflictGroup?> {
        Binding(get: { model.pendingConflict }, set: { if $0 == nil { model.hideConflict() } })
    }
}

private struct PickerSheetID: Identifiable { let id = 0 }

extension UpgradeReason: Identifiable {
    public var id: String {
        switch self {
        case .mcp(let n): return "mcp:" + n
        case .shareWithTeam(let n): return "share:" + n
        }
    }
}
