import Foundation

/// The owner's rule: a button whose action can be undone acts at once and then offers Undo in place; one that
/// cannot asks first and says what is lost and the only way back. A confirmation whose own text says the app cannot
/// undo it has no default button (Return does nothing, Esc cancels); one the app can reverse (Turn on: Remove takes
/// the tool out again) keeps Return on the action. This file holds the buttons that ask
/// (Add to Scenery, Turn on, Remove duplicate, and Teams Add back) and what every Undo shares.
extension AppModel {
    /// The confirmations of this rule: Cancel (or Escape, or the sheet going away) runs nothing.
    static let asksFirst: Set<Presentation.Kind> = [.manageConfirm, .turnOnConfirm, .removeDuplicateConfirm,
                                                     .marketUninstallConfirm, .marketUpdateConfirm, .addBackConfirm]

    /// Every Undo on screen goes: the user left the page (a sidebar click), or a whole-Mac restore ran.
    func forgetUndo() {
        removedRows = []
        installUndo = [:]
        addedBackRows = []
    }

    /// A row's buttons, its right-click menu and the detail page: what asks first asks, the rest runs.
    public func request(_ action: RowAction, on ids: [String]) async {
        switch action {
        case .remove: await requestRemove(ids)
        case .manage: await requestManage(ids)
        case .turnOn: await requestTurnOn(ids)
        case .removeDuplicate: requestRemoveDuplicate(ids)
        default: await perform(action, on: ids)
        }
    }

    /// Add to Scenery takes the tool over (its original is backed up and only a whole-Mac restore puts it back),
    /// so it asks first. When the copies differ the choose-a-copy sheet is the question, so it runs at once.
    public func requestManage(_ ids: [String]) async {
        guard !isBusy else { return }
        let rows = itemRowsByID
        let eligible = ids.filter { rows[$0]?.actions.contains(.manage) == true }
        let differ = actionNeededRows.contains { $0.copiesDiffer && !Set($0.ids).isDisjoint(with: eligible) }
        if eligible.isEmpty || differ {
            await perform(.manage, on: ids)
        } else {
            presentations.present(.manageConfirm(eligible))
        }
    }

    /// Turn on has no Turn off in the app, so it asks first.
    public func requestTurnOn(_ ids: [String]) async {
        guard !isBusy else { return }
        let rows = itemRowsByID
        let eligible = ids.filter { rows[$0]?.actions.contains(.turnOn) == true }
        if eligible.isEmpty {
            await perform(.turnOn, on: ids)
        } else {
            presentations.present(.turnOnConfirm(eligible))
        }
    }

    /// Remove duplicate moves the copy to the restore backups (only a whole-Mac restore brings it back): asks first.
    public func requestRemoveDuplicate(_ ids: [String]) {
        guard !isBusy, let dup = duplicate(ids), dup.canRemove else { return }
        presentations.present(.removeDuplicateConfirm(ids))
    }

    func manageConfirmation(_ ids: [String]) -> Confirmation {
        let (count, name) = removedTools(ids)
        let one = count == 1 && name != nil
        return Confirmation(
            title: one ? Copy.format(.manageConfirmTitle, name ?? "") : Copy.format(.manageConfirmTitleMany, count),
            message: one ? Copy.format(.manageConfirmBody, name ?? "") : Copy.text(.manageConfirmBodyMany),
            confirmLabel: Copy.text(.manage), cancelLabel: Copy.text(.cancel))
    }

    /// Turn on has no Turn off in the app, but Remove takes the tool out of the AI clients again wherever the app may
    /// remove tools: then Return stays on the action and the text names Remove. Under a full runner (or an outdated
    /// one) the app removes nothing, so there is no way back: no default button, and the text says it stays on.
    func turnOnConfirmation(_ ids: [String]) -> Confirmation {
        let (count, name) = removedTools(ids)
        let one = count == 1 && name != nil
        // True for THIS row: the row offers Remove, or (Teams) it is turned off by sync and Remove comes with it
        // once it is on. A tool the app cannot remove has no way back.
        let rows = itemRowsByID
        let items = Dictionary((saved?.snapshot.inventory.items ?? []).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let eligible = ids.filter { rows[$0]?.actions.contains(.turnOn) == true }
        let canRemove = managementAllowed && !eligible.isEmpty && eligible.allSatisfy { id in
            rows[id]?.actions.contains(.remove) == true || (isTeamsMode && items[id]?.sync?.state == .turnedOff)
        }
        let body = one ? Copy.format(canRemove ? .turnOnConfirmBody : .turnOnConfirmBodyStays, name ?? "")
            : Copy.text(canRemove ? .turnOnConfirmBodyMany : .turnOnConfirmBodyStaysMany)
        return Confirmation(
            title: one ? Copy.format(.turnOnConfirmTitle, name ?? "") : Copy.format(.turnOnConfirmTitleMany, count),
            message: body, confirmLabel: Copy.text(.enable), cancelLabel: Copy.text(.cancel), isIrreversible: !canRemove)
    }

    func removeDuplicateConfirmation(_ ids: [String]) -> Confirmation {
        let dup = duplicate(ids)
        let items = saved?.snapshot.inventory.items ?? []
        let held = (dup?.heldIDs ?? []).compactMap { id in items.first { $0.id == id } }
        let name = held.first?.name ?? removedTools(ids).name ?? ""
        let message = held.count == 1
            ? Copy.format(.removeDuplicateConfirmBody, held[0].path)
            : Copy.format(.removeDuplicateConfirmBodyMany, held.count)
        return Confirmation(title: Copy.format(.removeDuplicateConfirmTitle, name), message: message,
                            confirmLabel: Copy.text(.removeDuplicate), cancelLabel: Copy.text(.cancel))
    }

    /// One confirmation for the whole selection, not one per tool.
    func addBackConfirmation(_ ids: [String]) -> Confirmation {
        if ids.count > 1 {
            return Confirmation(title: Copy.format(.addBackConfirmTitleMany, ids.count),
                                message: Copy.text(.addBackConfirmBodyMany),
                                confirmLabel: Copy.text(.archiveAddBack), cancelLabel: Copy.text(.cancel))
        }
        let id = ids.first ?? ""
        let name = archive?.items.first { $0.id == id }?.name ?? ActionSummarizer.displayName(id)
        return Confirmation(title: Copy.format(.addBackConfirmTitle, name), message: Copy.format(.addBackConfirmBody, name),
                            confirmLabel: Copy.text(.archiveAddBack), cancelLabel: Copy.text(.cancel))
    }
}

/// What Undo on a catalog item just installed uninstalls (`scenery market uninstall <id>`).
public struct InstallUndo: Equatable {
    public let itemID: String
    public let name: String
}

/// Free mode: a tool added back from the Archive on this visit. It keeps its place in the Archive list, reads
/// "Added back" and offers Undo, which removes it again (to the Archive).
public struct AddedBackRow: Equatable, Identifiable {
    /// The Archive row as it was listed.
    public let row: ArchiveRow
    /// Its place in the list when it was added back.
    let index: Int
    /// The copies Undo removes (`scenery local remove`).
    public let ids: [String]
    /// `ResultsSections.toolKey` of the tool in the scan.
    let toolKey: String

    public var id: String { "addedBack\u{1F}" + row.id }
    public var name: String { row.name }
}

/// One row of the Archive list: a tool that can be added back, or one just added back.
public enum ArchiveListRow: Equatable, Identifiable {
    case archived(ArchiveRow)
    case addedBack(AddedBackRow)

    public var id: String {
        switch self {
        case .archived(let r): return r.id
        case .addedBack(let r): return r.id
        }
    }
}
