import AppKit
import SceneryKit

/// The menu bar: app, Edit and Window menus with the standard actions.
enum MainMenu {
    static func make(target: AnyObject) -> NSMenu {
        let bar = NSMenu()
        bar.addItem(submenu(Copy.text(.appName), [
            item(.menuAbout, #selector(NSApplication.orderFrontStandardAboutPanel(_:)), ""),
            .separator(),
            item(.menuSettings, #selector(AppDelegate.openSettings), ",", target: target),
            item(.menuBarSyncNow, #selector(AppDelegate.syncNow), "", target: target),
            .separator(),
            item(.menuHide, #selector(NSApplication.hide(_:)), "h"),
            item(.menuHideOthers, #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option]),
            item(.menuShowAll, #selector(NSApplication.unhideAllApplications(_:)), ""),
            .separator(),
            item(.menuQuit, #selector(NSApplication.terminate(_:)), "q"),
        ]))
        bar.addItem(submenu(Copy.text(.menuEdit), [
            item(.menuUndo, Selector(("undo:")), "z"),
            item(.menuRedo, Selector(("redo:")), "z", [.command, .shift]),
            .separator(),
            item(.menuCut, #selector(NSText.cut(_:)), "x"),
            item(.menuCopy, #selector(NSText.copy(_:)), "c"),
            item(.menuPaste, #selector(NSText.paste(_:)), "v"),
            item(.menuSelectAll, #selector(AppDelegate.selectAllTools(_:)), "a", target: target),
            .separator(),
            item(.menuFind, #selector(AppDelegate.focusSearch), "f", target: target),
        ]))
        let view = submenu(Copy.text(.menuView), [
            item(.menuRefresh, #selector(AppDelegate.scanAgain), "r", target: target),
            item(.addRepository, #selector(AppDelegate.addRepository), "n", [.command, .shift], target: target),
            item(.refreshRepository, #selector(AppDelegate.refreshRepository), "r", [.command, .shift], target: target),
            item(.removeRepositoryMenu, #selector(AppDelegate.removeRepository), "", target: target),
            item(.back, #selector(AppDelegate.goBack), "[", target: target),
            .separator(),
            item(.menuShowSidebar, #selector(AppDelegate.toggleSidebar), "s", [.command, .control], target: target),
            .separator(),
            link(.portalOpenMyTools, #selector(AppDelegate.openMyTools), target: target),
            link(.portalLinkShare, #selector(AppDelegate.openShare), target: target),
            link(.portalLinkRequestMcp, #selector(AppDelegate.openRequestMcp), target: target),
            .separator(),
            item(.enableSync, #selector(AppDelegate.openEnableSync), "", target: target),
        ])
        bar.addItem(view)
        bar.addItem(toolMenu(target: target))
        let window = submenu(Copy.text(.menuWindow), [
            item(.menuMinimize, #selector(NSWindow.performMiniaturize(_:)), "m"),
            item(.menuClose, #selector(NSWindow.performClose(_:)), "w"),
        ])
        bar.addItem(window)
        NSApp.windowsMenu = window.submenu
        return bar
    }

    /// Tool: the row menu for the selected rows. Open, Show in Finder and Remove are always there (disabled with
    /// nothing selected); the selection's own fixes are slotted in when the menu opens (`AppDelegate.menuNeedsUpdate`).
    private static func toolMenu(target: AnyObject) -> NSMenuItem {
        let holder = submenu(Copy.text(.menuTool), [
            item(.rowMenuOpen, #selector(AppDelegate.toolOpen), "", target: target),
            item(.showInFinder, #selector(AppDelegate.toolShowInFinder), "r", [.command, .option], target: target),
            .separator(),
            item(.remove, #selector(AppDelegate.toolRemove), "\u{8}", target: target),
        ])
        holder.submenu?.delegate = target as? NSMenuDelegate
        return holder
    }

    /// A link out of the app: the Portal menu's items, with the same arrow.
    private static func link(_ key: CopyKey, _ action: Selector, target: AnyObject) -> NSMenuItem {
        let entry = item(key, action, "", target: target)
        entry.image = NSImage(systemSymbolName: "arrow.up.right", accessibilityDescription: nil)
        return entry
    }

    private static func submenu(_ title: String, _ items: [NSMenuItem]) -> NSMenuItem {
        let menu = NSMenu(title: title)
        items.forEach(menu.addItem)
        let holder = NSMenuItem()
        holder.submenu = menu
        return holder
    }

    private static func item(_ key: CopyKey, _ action: Selector, _ shortcut: String,
                             _ modifiers: NSEvent.ModifierFlags = .command, target: AnyObject? = nil) -> NSMenuItem {
        let item = NSMenuItem(title: Copy.text(key), action: action, keyEquivalent: shortcut)
        item.target = target
        item.keyEquivalentModifierMask = modifiers
        return item
    }
}
