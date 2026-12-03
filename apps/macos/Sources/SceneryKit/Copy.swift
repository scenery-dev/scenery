import Foundation

/// One case per user-facing string. Views read text only through `Copy`.
public enum CopyKey: String, CaseIterable {
    // App and menus
    case appName
    case menuHide, menuHideOthers, menuShowAll, menuQuit
    case menuEdit, menuUndo, menuRedo, menuCut, menuCopy, menuPaste, menuSelectAll
    case menuWindow, menuMinimize, menuClose

    // Welcome
    case welcomeTitle
    case welcomeBody
    case scanButton
}

/// Every user-facing string. Honest wording only: never "safe" or "clean"
/// (`CopyTests` enforces it).
public enum Copy {
    public static func text(_ key: CopyKey) -> String {
        switch key {
        case .appName: return "Scenery"
        case .menuHide: return "Hide Scenery"
        case .menuHideOthers: return "Hide Others"
        case .menuShowAll: return "Show All"
        case .menuQuit: return "Quit Scenery"
        case .menuEdit: return "Edit"
        case .menuUndo: return "Undo"
        case .menuRedo: return "Redo"
        case .menuCut: return "Cut"
        case .menuCopy: return "Copy"
        case .menuPaste: return "Paste"
        case .menuSelectAll: return "Select All"
        case .menuWindow: return "Window"
        case .menuMinimize: return "Minimize"
        case .menuClose: return "Close"

        case .welcomeTitle:
            return "See the AI tools on this Mac."
        case .welcomeBody:
            return "Scenery lists your skills, plugins and MCP servers. The scan runs on this Mac and nothing is sent."
        case .scanButton:
            return "Scan this Mac"
        }
    }

    /// `text(key)` as a `String(format:)` template.
    public static func format(_ key: CopyKey, _ args: CVarArg...) -> String {
        String(format: text(key), arguments: args)
    }
}
