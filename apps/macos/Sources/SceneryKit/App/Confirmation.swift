import Foundation

public enum ConfirmationChoice: Equatable { case confirm, cancel }

public enum ConfirmationKey: Equatable { case returnKey, escape }

/// A confirmation sheet's texts and keys. Escape always cancels.
///
/// - An irreversible action (it cannot be undone from the app) has no default button: Return does nothing, only a
///   click confirms, and the action is drawn as a red-text bordered button.
/// - A reversible action keeps Return on the action (the trailing button), after Cancel.
/// - Install with findings is the one sheet whose default is Cancel: "Install anyway" comes first, Cancel trails.
public struct Confirmation: Equatable {
    public let title: String
    public let message: String
    public let confirmLabel: String
    public let cancelLabel: String
    /// The action cannot be undone from the app: no default button, drawn as a destructive button.
    public let isIrreversible: Bool

    /// Cancel is the default (Return) and trails the group: only the install-with-findings sheet.
    public let cancelIsDefault: Bool

    public init(title: String, message: String, confirmLabel: String, cancelLabel: String, isIrreversible: Bool = true,
                cancelIsDefault: Bool = false) {
        self.isIrreversible = isIrreversible
        self.cancelIsDefault = cancelIsDefault
        self.title = title
        self.message = message
        self.confirmLabel = confirmLabel
        self.cancelLabel = cancelLabel
    }

    /// The button Return presses; nil when Return does nothing (an irreversible action).
    public var defaultChoice: ConfirmationChoice? {
        if isIrreversible { return nil }
        return cancelIsDefault ? .cancel : .confirm
    }

    /// What a key does: nil when it does nothing.
    public func choice(for key: ConfirmationKey) -> ConfirmationChoice? {
        switch key {
        case .returnKey: return defaultChoice
        case .escape: return .cancel
        }
    }

    /// The sheet's buttons, leading to trailing. Normally Cancel (the cancel role, Escape) then the action at the
    /// trailing edge. When Cancel is the default the action comes first and Cancel trails.
    public var buttons: [ConfirmationButton] {
        let cancel = ConfirmationButton(label: cancelLabel, choice: .cancel, role: .cancel, isDefault: defaultChoice == .cancel)
        let confirm = ConfirmationButton(label: confirmLabel, choice: .confirm, role: isIrreversible ? .destructive : .confirm,
                                         isDefault: defaultChoice == .confirm)
        return cancelIsDefault ? [confirm, cancel] : [cancel, confirm]
    }

    /// The basic check found something in what is about to be installed. The check can miss things and a finding
    /// is not proof of harm, so Cancel is the default and installing needs a click.
    public static func installAnyway(names: [String]) -> Confirmation {
        Confirmation(
            title: names.count == 1 ? Copy.format(.installFindingsTitleOne, names[0])
                : Copy.format(.installFindingsTitleMany, names.count),
            message: Copy.text(.installFindingsBody), confirmLabel: Copy.text(.installAnyway),
            cancelLabel: Copy.text(.cancel), isIrreversible: false, cancelIsDefault: true)
    }
}

/// One button of a confirmation sheet.
public struct ConfirmationButton: Equatable {
    public enum Role: Equatable { case cancel, confirm, destructive }
    public let label: String
    public let choice: ConfirmationChoice
    public let role: Role
    /// Return presses it.
    public let isDefault: Bool
}
