import SceneryKit
import SwiftUI

/// The window's only sheet, bound to the model's `PresentationCoordinator`.
/// Every presentation, the confirmations included, is shown here. The sheet
/// reports when it is on screen (onAppear) and when it has gone
/// (onDisappear), so the coordinator shows the next one only after that.
struct PresentationHost: ViewModifier {
    @ObservedObject var model: AppModel
    /// The window this host draws sheets in: the main window, or the Settings window (`PresentationWindow`).
    var window: PresentationWindow = .main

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
            get: { presentations.current.flatMap { $0.window == window ? $0 : nil } },
            set: { new in
                // The system closed it: the coordinator waits for onDisappear.
                if new == nil, let c = presentations.current, c.window == window {
                    presentations.dismiss(c.presentation.kind)
                }
            })
    }

    @ViewBuilder private func sheet(_ p: Presentation) -> some View {
        switch p {
        case .leadForm:
            LeadFormView(model: model)
        case .leadOutcome(let outcome):
            ReportSavedView(outcome: outcome, onClose: { model.closeLeadOutcome() })
        case .conflict(let group):
            CopyChoiceSheet(
                title: Copy.format(.chooseCopyTitle, ActionSummarizer.displayName(group.candidates.first ?? "")),
                text: Copy.text(group.candidates.count > 2 ? .chooseCopyBodyMany : .chooseCopyBody),
                options: CopyChoiceSheet.options(for: group, inventory: model.saved?.snapshot.inventory),
                mode: .choose(onKeep: { keep in Task { await model.resolveConflict(group, keep: keep) } },
                              onCancel: { model.cancelConflicts() }),
                onShow: { model.showCopyInFinder($0) },
                loadDiff: { await model.compareCopies(ids: group.candidates) })
        case .chooseCopy(let sheet):
            CopyChoiceSheet(
                title: Copy.format(.chooseCopyTitle, sheet.name),
                text: Copy.text(sheet.hasSeveralOthers ? .chooseCopyBodyMany : .chooseCopyBody),
                options: CopyChoiceSheet.options(for: sheet),
                mode: .choose(onKeep: { id in Task { await model.keepCopy(id) } },
                              onCancel: { model.cancelChooseCopy() }),
                onShow: { model.showCopyInFinder($0) },
                loadDiff: { await model.compareCopies(ids: sheet.copies.map(\.id)) })
        case .compareCopy(let sheet):
            let items = model.saved?.snapshot.inventory.items ?? []
            let label: (String) -> String? = { id in items.first { $0.id == id }.map { ResultsSections.clientTitle($0.client) } }
            CopyChoiceSheet(
                title: Copy.format(.compareTitle, sheet.name),
                text: Copy.text(.compareBody),
                options: CopyChoiceSheet.options(for: sheet, label: label),
                mode: .compare(canUse: sheet.canUse, canRemove: sheet.canRemoveDuplicate,
                               onUse: { model.compareUseCopy() },
                               onRemove: { Task { await model.compareRemoveDuplicate() } },
                               onDone: { model.closeCompare() }),
                onShow: { model.showCopyInFinder($0) },
                diff: sheet.copyDiff(label: label).map { .ready($0) } ?? .unavailable)
        case .removeConfirm, .restoreConfirm, .statusRestoreConfirm, .removeRepositoryConfirm,
             .restartRunnerConfirm, .signOutConfirm, .useCopyConfirm, .manageConfirm, .turnOnConfirm,
             .removeDuplicateConfirm, .marketUninstallConfirm, .marketUpdateConfirm, .addBackConfirm:
            if let confirmation = model.confirmation(for: p) {
                ConfirmationSheet(confirmation: confirmation,
                                  onAnswer: { choice in Task { await model.answer(choice, to: p) } })
            }
        case .addBackRefused(let refusal):
            AddBackRefusedSheet(refusal: refusal, onClose: { model.closeAddBackRefused() })
        case .addRepository:
            AddRepositorySheet(
                linkedIds: model.marketReport?.sources.map(\.id) ?? [],
                progress: model.addRepositoryProgress, error: model.addRepositoryError,
                onAdd: { text in Task { await model.addRepository(text) } },
                onCancel: { model.cancelAddRepository() })
        case .pairAgain:
            PairAgainSheet(
                progress: model.pairRunning, error: model.pairError,
                onOpenPortal: model.pairingPageURL == nil ? nil : { model.openPairingPage() },
                onPair: { code in Task { await model.pairAgain(code: code) } },
                onCancel: { model.cancelPairAgain() })
        case .installFindings(let items):
            InstallFindingsSheet(
                items: items,
                onInstall: { Task { await model.confirmInstallAnyway() } },
                onCancel: { model.cancelInstallAnyway() })
        }
    }
}
