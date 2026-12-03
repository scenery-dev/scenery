import SceneryKit
import SwiftUI

/// The window's only sheet and only alert, both bound to the model's
/// `PresentationCoordinator`. Each reports when it is on screen and when it
/// has gone, so the coordinator shows the next one only after that.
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
            .background(Color.clear.alert(item: alertBinding) { item in
                // Reported after this view update, not during it.
                DispatchQueue.main.async { presentations.didShow(item.id) }
                return alert(item.presentation)
            })
    }

    private var sheetBinding: Binding<PresentedItem?> {
        Binding(
            get: { presentations.current.flatMap { $0.presentation.isAlert ? nil : $0 } },
            set: { new in
                // The system closed it: the coordinator waits for onDisappear.
                if new == nil, let c = presentations.current, !c.presentation.isAlert {
                    presentations.dismiss(c.presentation.kind)
                }
            })
    }

    private var alertBinding: Binding<PresentedItem?> {
        Binding(
            get: { presentations.current.flatMap { $0.presentation.isAlert ? $0 : nil } },
            set: { new in
                // An alert's binding going false is its "gone" report.
                guard new == nil else { return }
                if let c = presentations.current, c.presentation.isAlert {
                    presentations.didDismiss(c.id)
                } else if let id = presentations.closingID {
                    presentations.didDismiss(id)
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
            EmptyView()
        }
    }

    private func alert(_ p: Presentation) -> Alert {
        switch p {
        case .removeConfirm(let ids):
            // The ids are captured now: SwiftUI may clear the binding before a button runs.
            return Alert(title: Text(Copy.text(.remove)),
                         message: Text(model.confirmRemove(ids)),
                         primaryButton: .destructive(Text(Copy.text(.removeConfirmButton))) {
                             Task { await model.confirmPendingRemove(ids) }
                         },
                         secondaryButton: .cancel(Text(Copy.text(.cancel))) { model.cancelRemove() })
        case .statusRestoreConfirm:
            return Alert(title: Text(Copy.text(.restoreConfirmTitle)),
                         message: Text(Copy.text(.statusRestoreConfirmBody)),
                         primaryButton: .destructive(Text(Copy.text(.restoreConfirmButton))) {
                             Task { await model.runStatusRestore() }
                         },
                         secondaryButton: .cancel(Text(Copy.text(.cancel))) { model.cancelStatusRestore() })
        default:
            return Alert(title: Text(Copy.text(.restoreConfirmTitle)),
                         message: Text(Copy.text(.restoreConfirmBody)),
                         primaryButton: .destructive(Text(Copy.text(.restoreConfirmButton))) {
                             Task { await model.confirmPendingRestore() }
                         },
                         secondaryButton: .cancel(Text(Copy.text(.cancel))) { model.cancelRestore() })
        }
    }
}
