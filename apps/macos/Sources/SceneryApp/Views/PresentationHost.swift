import SceneryKit
import SwiftUI

/// The window's only sheet, bound to the model's `PresentationCoordinator`.
/// Every presentation, the confirmations included, is shown here. The sheet
/// reports when it is on screen (onAppear) and when it has gone
/// (onDisappear), so the coordinator shows the next one only after that.
struct PresentationHost: ViewModifier {
    @ObservedObject var model: AppModel

    private var presentations: PresentationCoordinator { model.presentations }

    func body(content: Content) -> some View {
        content
            .sheet(item: sheetBinding) { item in
                sheet(item.presentation)
                    .onAppear { presentations.didShow(item.id) }
                    .onDisappear { presentations.didDismiss(item.id) }
            }
    }

    private var sheetBinding: Binding<PresentedItem?> {
        Binding(
            get: { presentations.current },
            set: { new in
                // The system closed it: the coordinator waits for onDisappear.
                if new == nil, let c = presentations.current {
                    presentations.dismiss(c.presentation.kind)
                }
            })
    }

    @ViewBuilder private func sheet(_ p: Presentation) -> some View {
        switch p {
        case .flaggedConfirm(let rows):
            FlaggedConfirmSheet(
                rows: rows,
                onManageAll: { Task { await model.manageAll() } },
                onChoose: { model.chooseFromFlagged() },
                onCancel: { model.cancelFlagged() })
        case .picker(let picker):
            PickerSheet(picker: picker, isBusy: model.isBusy,
                        onConfirm: { ids in
                            switch picker.mode {
                            case .manage: Task { await model.manage(ids: ids) }
                            case .turnOff: Task { await model.perform(.turnOff, on: ids) }
                            case .turnOn: Task { await model.perform(.turnOn, on: ids) }
                            case .remove: model.requestRemove(ids)
                            }
                        },
                        onCancel: { model.cancelPicker() })
        case .upgrade(let reason):
            UpgradeSheet(reason: reason,
                         onRequestDemo: { model.requestDemoFromUpgrade() },
                         onEnableSync: { model.enableFromUpgrade() },
                         onClose: { model.dismissUpgrade() })
        case .leadForm:
            LeadFormView(model: model)
        case .leadOutcome(let outcome):
            ReportSavedView(outcome: outcome, onClose: { model.closeLeadOutcome() })
        case .conflict(let group):
            ConflictSheet(
                group: group, inventory: model.saved?.snapshot.inventory,
                onKeep: { keep in Task { await model.resolveConflict(group, keep: keep) } },
                onCancel: { model.cancelConflicts() })
        case .removeConfirm, .restoreConfirm, .statusRestoreConfirm:
            if let confirmation = model.confirmation(for: p) {
                ConfirmationSheet(confirmation: confirmation,
                                  onAnswer: { choice in Task { await model.answer(choice, to: p) } })
            }
        }
    }
}
