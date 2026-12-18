import Foundation

/// Who has the keyboard in the main window, as far as Select All and the tool table's focus grab care.
public enum FocusHolder: Equatable {
    /// Nothing in particular (the window itself).
    case window
    /// A text field's editor or a text view: it owns Select All and is never robbed of the keyboard.
    case textInput
    /// A tool table (or the Archive's, or the catalog's).
    case toolTable
    /// The sidebar list. `clicked` is true after a mouse click on a row: the page the click opened takes the keyboard.
    /// After arrow keys it stays false and the sidebar keeps the keyboard.
    case sidebar(clicked: Bool)
    /// Any other list or outline.
    case otherList
}

/// Where Edit > Select All goes.
public enum SelectAllTarget: Equatable {
    /// Down the responder chain: the text being edited selects its text.
    case responderChain
    /// The page's table selects every row.
    case pageTable
}

/// The keyboard rules of the main window as pure decisions (the views only report who has the keyboard).
public enum KeyboardRouting {
    /// Select All goes to the page's table whenever the keyboard is not in a text field or editor and a table is
    /// showing, wherever else the focus is (the sidebar swallows `selectAll:` otherwise).
    public static func selectAll(holder: FocusHolder, pageTableShowing: Bool) -> SelectAllTarget {
        if holder == .textInput { return .responderChain }
        return pageTableShowing ? .pageTable : .responderChain
    }

    /// A tool table that has just appeared takes the keyboard unless a text field is being typed in, or a list the
    /// user is arrowing through holds it. A table being replaced hands it to its successor, and so does the
    /// sidebar after a mouse click (the click opened this page).
    public static func tableMayTakeKeyboard(from holder: FocusHolder) -> Bool {
        switch holder {
        case .window, .toolTable: return true
        case .sidebar(let clicked): return clicked
        case .textInput, .otherList: return false
        }
    }
}
