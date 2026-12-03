import Foundation

public enum QuestionState: Equatable { case asking, collapsed }

public enum PickerMode: Equatable { case manage, turnOff, turnOn, remove }

/// The rows a picker offers for one action, and which are ticked.
public struct PickerModel: Equatable {
    public let mode: PickerMode
    public let rows: [RowPresentation]
    public var selected: Set<String>

    public init(mode: PickerMode, rows: [RowPresentation], selected: Set<String> = []) {
        self.mode = mode
        self.rows = rows
        self.selected = selected
    }

    /// Rows whose actions contain the mode's action, in the results order.
    public static func make(_ mode: PickerMode, inventory: Inventory, managementAllowed: Bool = true,
                            actionsAllowed: Bool = true) -> PickerModel {
        let wanted: RowAction
        switch mode {
        case .manage: wanted = .manage
        case .turnOff: wanted = .turnOff
        case .turnOn: wanted = .turnOn
        case .remove: wanted = .remove
        }
        let rows = ResultsSections.make(inventory, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed)
            .flatMap(\.rows).filter { $0.actions.contains(wanted) }
        return PickerModel(mode: mode, rows: rows)
    }

    /// Ids in row order, for passing to the runner.
    public var selectedIds: [String] { rows.map(\.id).filter(selected.contains) }
}
