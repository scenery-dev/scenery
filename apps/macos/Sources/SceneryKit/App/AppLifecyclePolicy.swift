import Foundation

/// The menu bar item's lifecycle decisions, as pure functions over plain inputs. `AppDelegate` calls these and
/// performs what they return; it decides nothing itself.
public enum AppLifecyclePolicy {
    public enum LaunchOutcome: Equatable {
        /// A normal launch (or one that cannot be judged): the window shows.
        case normal
        /// Opened at login on a Teams Mac: no window, no Dock icon, only the menu bar item.
        case menuBarOnly
        /// Opened at login but this Mac is no longer on Teams: turn the login item off and quit without a sound.
        case turnOffAndQuit
    }

    /// How the app first presents itself, before the status is known.
    public enum Presentation: Equatable {
        case window
        /// Opened at login: no window yet and no Dock icon (`.accessory`).
        case menuBarOnly
    }

    public enum WindowClosedAction: Equatable { case stay, becomeAccessory }
    public enum ItemRemovedAction: Equatable { case nothing, showWindow }

    public static func initialPresentation(launchedAsLoginItem: Bool) -> Presentation {
        launchedAsLoginItem ? .menuBarOnly : .window
    }

    /// A login launch withheld the window; when it cannot be judged as Teams or not, show it after all.
    public static func showsWithheldWindow(launchedAsLoginItem: Bool, outcome: LaunchOutcome) -> Bool {
        launchedAsLoginItem && outcome == .normal
    }

    /// After the first status is known. A status that could not be read (`statusKnown == false`) never
    /// concludes "not Teams": the app then shows its window rather than quitting.
    public static func launchOutcome(launchedAsLoginItem: Bool, isTeamsMode: Bool, statusKnown: Bool) -> LaunchOutcome {
        guard launchedAsLoginItem else { return .normal }
        if isTeamsMode { return .menuBarOnly }
        return statusKnown ? .turnOffAndQuit : .normal
    }

    /// At EVERY launch once the status is known: a Mac that is not on Teams has nothing at login, even if
    /// login-launch detection failed. Never the other way round: launching registers nothing.
    public static func shouldUnregisterLoginItem(isTeamsMode: Bool, statusKnown: Bool, loginItemRegistered: Bool) -> Bool {
        !isTeamsMode && statusKnown && loginItemRegistered
    }

    /// At EVERY launch once the status is known: a Mac on Teams starts at login (covers a Mac signed in by an older
    /// build or a runner installed another way). A registered item, including one the user switched off in System
    /// Settings (still "registered", awaiting approval), is never touched again.
    public static func shouldRegisterLoginItem(isTeamsMode: Bool, statusKnown: Bool, loginItemRegistered: Bool) -> Bool {
        isTeamsMode && statusKnown && !loginItemRegistered
    }

    /// Free mode: closing the last window quits. While the status item exists the app keeps running.
    public static func shouldTerminateAfterLastWindowClosed(hasStatusItem: Bool) -> Bool { !hasStatusItem }

    /// The main window closed: leave the Dock only when the item exists and no other window of the app is showing.
    public static func windowClosed(hasStatusItem: Bool, otherWindowVisible: Bool) -> WindowClosedAction {
        hasStatusItem && !otherWindowVisible ? .becomeAccessory : .stay
    }

    /// Teams mode ended while the app ran only in the menu bar: show the window rather than linger unseen.
    public static func statusItemRemoved(windowVisible: Bool) -> ItemRemovedAction {
        windowVisible ? .nothing : .showWindow
    }
}
