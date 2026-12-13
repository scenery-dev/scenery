import Foundation

public enum ConfirmationChoice: Equatable { case confirm, cancel }

public enum ConfirmationKey: Equatable { case returnKey, escape }

/// A confirmation sheet's texts and keys. Escape always cancels. Return
/// cancels a destructive sheet (only a click confirms it) and confirms a
/// routine one.
public struct Confirmation: Equatable {
    public let title: String
    public let message: String
    public let confirmLabel: String
    public let cancelLabel: String
    /// Drawn as a destructive button (data loss, removal). A routine action is not.
    public let isDestructive: Bool

    /// Cancel is the default (Return) although the action is not destructive (it changes content, with backups).
    public let cancelIsDefault: Bool

    public init(title: String, message: String, confirmLabel: String, cancelLabel: String, isDestructive: Bool = true,
                cancelIsDefault: Bool = false) {
        self.isDestructive = isDestructive
        self.cancelIsDefault = cancelIsDefault
        self.title = title
        self.message = message
        self.confirmLabel = confirmLabel
        self.cancelLabel = cancelLabel
    }

    /// The button drawn as the default one (Return).
    public var defaultChoice: ConfirmationChoice { isDestructive || cancelIsDefault ? .cancel : .confirm }

    public func choice(for key: ConfirmationKey) -> ConfirmationChoice {
        switch key {
        case .returnKey: return defaultChoice
        case .escape: return .cancel
        }
    }
}
