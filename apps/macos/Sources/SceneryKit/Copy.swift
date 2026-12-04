import Foundation

/// One case per user-facing string. Views read text only through `Copy`.
public enum CopyKey: String, CaseIterable {
    // App and menus
    case appName
    case menuHide, menuHideOthers, menuShowAll, menuQuit
    case menuEdit, menuUndo, menuRedo, menuCut, menuCopy, menuPaste, menuSelectAll
    case menuWindow, menuMinimize, menuClose
    case menuView, menuScanAgain, menuShowSidebar, menuHideSidebar

    // Window shell
    case brandName, sidebarAll, sidebarSkills, sidebarPlugins, sidebarMcp, sidebarLabel, sidebarCountOne, sidebarCountMany, sidebarEmpty, sidebarEmptyHint
    case columnName, columnClient, columnCheck, columnState, columnActions, moreActions

    // Welcome
    case welcomeTitle
    case welcomeBody
    case scanButton, scanning

    // Results
    case resultsTitle, scanAgain, scannedAt
    case countSkillOne, countSkillMany, countPluginOne, countPluginMany, countMcpOne, countMcpMany
    case basicCheckScope, saveFailedNote
    case clientShared
    case kindSkill, kindPlugin, kindMcp, kindUnknown
    case checkChipCritical, checkChipWarning, checkNoIndicators, checkIncomplete, checkNotChecked, checkFinding, checkMore, checkIncompleteSuffix
    case emptyInventory
    case stateManaged, stateSynced, stateOff, stateOffInClient, stateOn, stateProtected, stateListedOnly, stateTeamsFeature

    // Question, picker, manage
    case questionTitle, questionBody, manageAll, choose, notNow, manageMenu
    case confirmTitle, confirmBody, cancel
    case pickerManageTitle, pickerManageButton, pickerEmpty, pickerEmptyTurnOff, pickerEmptyTurnOn, pickerEmptyRemove
    case conflictTitle, conflictKeep
    case noticeProtected, noticePaidOnly, noticeUnsupported, noticeNotFound, noticeUnknownOutcome, noticeExit1
    case noticeChanged, noticeFullRunner
    case summaryDoneOne, summaryDoneMany, summaryConflict, dismiss
    case actionNoFile, actionNoFileSave

    // Turn off, turn on, remove, teams prompts
    case turnOff, turnOn, remove, shareWithTeam, selectMenu
    case pickerTurnOffTitle, pickerTurnOnTitle, pickerRemoveTitle
    case removeConfirmOne, removeConfirmMany, removeConfirmButton
    case upgradeMcp, upgradeShare, requestDemo, enableSync, close

    // Restore original setup
    case restoreButton, restoreConfirmTitle, restoreConfirmBody, restoreConfirmButton
    case restoreRefused, restoreNothing, restoreExit1
    case restoreInterrupted, restoreBodyDoneRemoved, restoreBodyDoneKept, restoreNotThere
    case restoreTitleDone, restoreTitleSetAside, restoreTitleFailed, restoreBodyDone, restoreBodyFailed
    case restoreSetAsideIntro, showInFinder, restoreBackToResults, restoreDone

    // Report and lead form
    case getReport, leadTitleReport, leadTitleDemo, leadName, leadEmail, leadCompany, leadRole
    case leadDemoCheckbox, leadMachineName, leadSmallPrint, leadSend, leadErrorName, leadErrorEmail
    case leadThanks, reportSavedTitle, reportSavedBody, reportSaveFailed, reportOpen, reportShare
    case reportTitle, reportCreated, reportMachine, reportMeaning, reportSiteLink, reportFileName
    case reportColName, reportColKind, reportColPath, reportColCheck, reportColState

    // Enable sync and Status
    case enableLine1, enableLine2, enableLine3, enableLine4, enableSignIn, enableWaiting, enableBack
    case enableMoveToApplications, enableStatusFailed, enableInstallFailed
    case enableSignInFailed, enableSignInFailedKept, enableRemoveFailed
    case statusTitle, statusButton, statusSeeResults, statusNotSignedIn, statusSignedIn, statusSignedInAs, statusSignedInAsOrg
    case statusSyncRunning, statusSyncNotRunning, statusManaging, statusLastSync, statusRunnerOutdated, statusRunnerVersionUnknown
    case statusBackups, statusRegistry, statusInstalled, statusInstalledBrew, statusInstalledPkg
    case statusRestoreConfirmBody, statusUninstallTitle, statusExitCode
    case enableRecordFailed, enableLeftoverRemoved, enableLeftoverNotRemoved, enableLeftoverNothing, enableSignInFailedNothing, checkingThisMac
    case statusManagedByIT, registryNotice, statusRestoreFailed

    // Errors
    case tryAgain
    case errorHelperMissing, errorSchema, errorUnreadable, errorRoot, errorTimedOut, errorLaunch, errorUsage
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
        case .menuView: return "View"
        case .menuScanAgain: return "Scan Again"
        case .menuShowSidebar: return "Show Sidebar"
        case .menuHideSidebar: return "Hide Sidebar"
        case .brandName: return "Scenery"
        case .sidebarAll: return "All"
        case .sidebarSkills: return "Skills"
        case .sidebarPlugins: return "Plugins"
        case .sidebarMcp: return "MCP Servers"
        case .sidebarLabel: return "Categories"
        case .sidebarEmpty: return "Nothing under %@ on this Mac."
        case .sidebarEmptyHint: return "Scan again after you add something."
        case .columnName: return "Name"
        case .columnClient: return "Client"
        case .columnCheck: return "Check"
        case .columnState: return "State"
        case .columnActions: return "Actions"
        case .moreActions: return "More actions"
        case .sidebarCountOne: return "1 item"
        case .sidebarCountMany: return "%d items"

        case .welcomeTitle:
            return "See the AI tools on this Mac."
        case .welcomeBody:
            return "Scenery lists your skills, plugins and MCP servers. The scan runs on this Mac and nothing is sent."
        case .scanButton:
            return "Scan this Mac"
        case .scanning: return "Scanning this Mac…"

        case .resultsTitle: return "Found on this Mac"
        case .scanAgain: return "Scan again"
        case .scannedAt: return "scanned %@"
        case .countSkillOne: return "1 skill"
        case .countSkillMany: return "%d skills"
        case .countPluginOne: return "1 plugin"
        case .countPluginMany: return "%d plugins"
        case .countMcpOne: return "1 MCP server"
        case .countMcpMany: return "%d MCP servers"
        case .basicCheckScope:
            return "The basic check looks for dangerous commands and data exfiltration only. The full scan is part of Scenery for teams."
        case .saveFailedNote:
            return "This scan could not be saved, so it will not be here next time you open Scenery."
        case .clientShared: return "Shared · ~/.agents/skills"
        case .kindSkill: return "skill"
        case .kindPlugin: return "plugin"
        case .kindMcp: return "MCP server"
        case .kindUnknown: return "other"
        case .checkChipCritical: return "Critical"
        case .checkChipWarning: return "Warning"
        case .checkNoIndicators: return "Basic check: no known indicators"
        case .checkIncomplete: return "Not fully checked"
        case .checkNotChecked: return "Not checked"
        case .checkFinding: return "finding"
        case .checkMore: return " (+%d more)"
        case .checkIncompleteSuffix: return "not fully checked"
        case .emptyInventory:
            return "Nothing was found. Scenery looked for skills, plugins and MCP servers in the places AI tools keep them."
        case .stateManaged: return "managed · all clients"
        case .stateSynced: return "managed by Scenery sync"
        case .stateOff: return "off"
        case .stateOffInClient: return "off · turned off in Claude Code"
        case .stateOn: return "on"
        case .stateProtected: return "built in · left alone"
        case .stateListedOnly: return "listed only"
        case .stateTeamsFeature: return "Teams feature"

        case .questionTitle: return "What would you like to do?"
        case .questionBody:
            return "Scenery can manage your skills and plugins. Originals are backed up first, and one click restores them."
        case .manageAll: return "Manage all"
        case .choose: return "Choose..."
        case .notNow: return "Not now"
        case .manageMenu: return "Manage..."
        case .confirmTitle: return "Some of these were flagged by the basic check"
        case .confirmBody:
            return "Review the findings before they are managed. Managing keeps a backup of each original."
        case .cancel: return "Cancel"
        case .pickerManageTitle: return "Choose what to manage"
        case .pickerManageButton: return "Manage"
        case .pickerEmpty: return "Nothing here can be managed right now."
        case .pickerEmptyTurnOff: return "Nothing here can be turned off."
        case .pickerEmptyTurnOn: return "Nothing here can be turned on."
        case .pickerEmptyRemove: return "Nothing here can be removed."
        case .conflictTitle: return "These copies of %@ differ. Choose the one to keep. The other is backed up, not merged."
        case .conflictKeep: return "Keep this one"
        case .noticeProtected: return "Built in. Scenery leaves it alone."
        case .noticePaidOnly: return "MCP servers are a Scenery for teams feature. Nothing was changed."
        case .noticeUnsupported: return "Scenery can't change this item here yet. Nothing was changed."
        case .noticeNotFound: return "This item is no longer there. The list is updated."
        case .noticeUnknownOutcome: return "The helper returned a result this app does not know. Update Scenery."
        case .noticeExit1: return "Something went wrong. Nothing more was changed."
        case .noticeChanged:
            return "Something changed since the scan, so it was left alone. The list is updated; check it and try again."
        case .noticeFullRunner:
            return "Scenery is already managing this Mac through sync. Manage it from Status."
        case .summaryDoneOne: return "Done: 1 item."
        case .summaryDoneMany: return "Done: %d items."
        case .summaryConflict: return "Not managed yet: copies of %@ differ"
        case .dismiss: return "Dismiss"
        case .actionNoFile: return "The saved scan is missing, so nothing was changed. Scan again."
        case .actionNoFileSave: return "Scenery could not save the scan to its folder, so nothing was changed. Scan again."

        case .turnOff: return "Turn off"
        case .turnOn: return "Turn on"
        case .remove: return "Remove"
        case .shareWithTeam: return "Share with your team"
        case .selectMenu: return "Select..."
        case .pickerTurnOffTitle: return "Choose what to turn off"
        case .pickerTurnOnTitle: return "Choose what to turn on"
        case .pickerRemoveTitle: return "Choose what to remove"
        case .removeConfirmOne:
            return "Remove %@? It disappears from every AI client. A backup is kept, and Restore original setup brings it back."
        case .removeConfirmMany:
            return "Remove %d items? They disappear from every AI client. A backup is kept, and Restore original setup brings them back."
        case .removeConfirmButton: return "Remove"
        case .upgradeMcp: return "Managing MCP servers is part of Scenery for teams."
        case .upgradeShare: return "Sharing skills with your team is part of Scenery for teams."
        case .requestDemo: return "Request a demo"
        case .enableSync: return "Enable sync with Scenery"
        case .close: return "Close"

        case .getReport: return "Get the report"
        case .leadTitleReport: return "Get the report"
        case .leadTitleDemo: return "Request a demo"
        case .leadName: return "Name"
        case .leadEmail: return "Work email"
        case .leadCompany: return "Company (optional)"
        case .leadRole: return "Role (optional)"
        case .leadDemoCheckbox: return "I'd like a demo"
        case .leadMachineName: return "Include this Mac's name in the report"
        case .leadSmallPrint: return "We'll receive your details and the totals above, not the list."
        case .leadSend: return "Send"
        case .leadErrorName: return "Enter your name."
        case .leadErrorEmail: return "Enter a work email address."
        case .leadThanks: return "Thanks. We'll be in touch."
        case .reportSavedTitle: return "Report saved"
        case .reportSavedBody: return "The report is one HTML file. It lists what the basic check found on this Mac."
        case .reportSaveFailed: return "Scenery could not write the report file."
        case .reportOpen: return "Open"
        case .reportShare: return "Share"
        case .reportTitle: return "Scenery report"
        case .reportCreated: return "Created %@"
        case .reportMachine: return "Mac: %@"
        case .reportMeaning:
            return "This is what the Scenery basic check found on one Mac. It looks for dangerous commands and data exfiltration only; it does not catch prompt injection. Scenery for teams adds the full scan, IT review and the MCP gateway."
        case .reportSiteLink: return "Get Scenery for your team"
        case .reportFileName: return "Scenery report %@.html"
        case .reportColName: return "Name"
        case .reportColKind: return "Kind"
        case .reportColPath: return "Path"
        case .reportColCheck: return "Basic check"
        case .reportColState: return "State"

        case .restoreButton: return "Restore original setup"
        case .restoreConfirmTitle: return "Restore original setup?"
        case .restoreConfirmBody:
            return "Every skill and plugin Scenery manages goes back to where it was, with your latest edits. Scenery removes its own data folder on this Mac when nothing in it needs keeping. The report says what happened."
        case .restoreConfirmButton: return "Restore"
        case .restoreRefused: return "Scenery is managing this Mac through sync. Use Restore on the Status screen."
        case .restoreNothing: return "There was nothing to restore."
        case .restoreExit1: return "The runner reported a problem but did not say which item."
        case .restoreTitleDone: return "Restore finished"
        case .restoreTitleSetAside: return "Restore finished, with items set aside"
        case .restoreTitleFailed: return "Restore did not finish"
        case .restoreBodyDone:
            return "The items below were put back with your latest edits."
        case .restoreBodyDoneRemoved:
            return "The items below were put back with your latest edits, and Scenery's own data folder on this Mac was removed."
        case .restoreBodyDoneKept:
            return "The items below were put back with your latest edits. Scenery kept its own data at %@, because something there was not Scenery's to delete or could not be restored."
        case .restoreNotThere: return "No longer there."
        case .restoreInterrupted:
            return "Restore original setup did not finish, so it may be partly done. The list below is up to date. Run Restore again to finish."
        case .restoreBodyFailed:
            return "Some items could not be put back. Scenery kept its backups and its saved scan. You can try again."
        case .restoreSetAsideIntro:
            return "Some original locations now hold something else, so Scenery's copy was put in ~/Scenery-restored instead:"
        case .showInFinder: return "Show in Finder"
        case .restoreBackToResults: return "Back to results"
        case .restoreDone: return "Done"

        case .enableLine1: return "Scenery signs you in, then manages the AI tools listed above."
        case .enableLine2: return "Before managing anything it backs up the originals on this Mac."
        case .enableLine3: return "Restore original setup in this app puts everything back and stops Scenery."
        case .enableLine4: return "Enable is for people whose company already uses Scenery. Not yet? Request a demo."
        case .enableSignIn: return "Sign in"
        case .enableWaiting: return "Finish signing in in your browser."
        case .enableBack: return "Back"
        case .enableMoveToApplications: return "Move Scenery to Applications first, then open it again."
        case .enableStatusFailed:
            return "Scenery could not check how this Mac is set up, so nothing was changed. Try again."
        case .enableInstallFailed: return "Scenery could not set up its background agent."
        case .enableSignInFailed:
            return "Sign-in didn't finish. Scenery removed the background agent it had set up. Your skills, plugins and AI client settings were not changed."
        case .enableSignInFailedKept:
            return "Sign-in didn't finish. Scenery was already set up on this Mac before you started, so nothing was removed."
        case .enableRemoveFailed:
            return "Sign-in didn't finish, and Scenery could not remove the background agent it set up. Your skills and saved scan are as they were."
        case .statusTitle: return "Scenery on this Mac"
        case .statusButton: return "Status"
        case .statusSeeResults: return "See what's on this Mac"
        case .statusNotSignedIn: return "Not signed in"
        case .statusSignedIn: return "Signed in"
        case .statusSignedInAs: return "Signed in as %@"
        case .statusSignedInAsOrg: return "Signed in as %@ · %@"
        case .statusSyncRunning: return "Background agent running"
        case .statusSyncNotRunning: return "Background agent not running"
        case .statusManaging: return "Managed by Scenery: %@ · %@ · %@"
        case .statusLastSync: return "Last sync %@"
        case .statusRunnerOutdated:
            return "The Scenery runner on this Mac is older than this app. Update it before using this app to manage your AI tools."
        case .statusRunnerVersionUnknown:
            return "The Scenery runner on this Mac has not reported its version: it is older than this app, or it has not started yet. Update it or start it before using this app to manage your AI tools."
        case .statusBackups: return "Backups: %@"
        case .statusRegistry: return "Registry: %@"
        case .statusInstalled: return "Scenery is set up on this Mac."
        case .statusInstalledBrew: return "Scenery is set up on this Mac (installed with Homebrew)."
        case .statusInstalledPkg: return "Scenery is set up on this Mac (installed with the Scenery installer)."
        case .statusRestoreConfirmBody:
            return "Scenery stops and puts back the original setup of the AI tools it manages. Its data folder may stay on this Mac. What the runner reports is shown when it finishes."
        case .statusUninstallTitle: return "What the runner reported"
        case .statusExitCode: return "Exit code %d"
        case .enableRecordFailed:
            return "Scenery could not save its progress in its own folder, so nothing was changed. Try again."
        case .enableLeftoverRemoved:
            return "An earlier sign-in to Scenery did not finish. Scenery removed the background agent it had set up. Your skills, plugins and AI client settings were not changed."
        case .enableLeftoverNothing:
            return "An earlier sign-in to Scenery did not finish. Its background agent was no longer on this Mac, so nothing needed removing."
        case .enableSignInFailedNothing:
            return "Sign-in didn't finish. Scenery's background agent was no longer on this Mac, so nothing needed removing. Your skills, plugins and AI client settings were not changed."
        case .enableLeftoverNotRemoved:
            return "An earlier sign-in to Scenery did not finish, and Scenery could not remove the background agent it had set up. It will try again next time you open Scenery."
        case .checkingThisMac: return "Checking this Mac…"
        case .statusManagedByIT: return "IT manages Scenery on this Mac. To remove it, ask IT."
        case .registryNotice: return "Uses %@"
        case .statusRestoreFailed:
            return "Restore original setup did not finish (exit code %d). The list is updated. The runner said: %@"

        case .tryAgain: return "Try again"
        case .errorHelperMissing:
            return "The part of Scenery that scans is missing from this app. Download Scenery again."
        case .errorSchema:
            return "The scanner in this app answered in a format this version cannot read. Download Scenery again."
        case .errorUnreadable:
            return "The scan did not finish properly. Try again."
        case .errorRoot:
            return "Scenery scans the account you are signed in to. Open it without administrator rights."
        case .errorTimedOut:
            return "The scan took too long and was stopped. Try again."
        case .errorLaunch:
            return "Scenery could not start its scanner. Try again, or download Scenery again."
        case .errorUsage:
            return "The scanner did not accept the request. Download Scenery again."
        }
    }

    /// `text(key)` as a `String(format:)` template.
    public static func format(_ key: CopyKey, _ args: CVarArg...) -> String {
        String(format: text(key), arguments: args)
    }
}

extension RunnerError {
    /// Whether trying the same command again could work. A missing or
    /// incompatible helper, or a refused request, will fail the same way.
    public var isRetryable: Bool {
        switch self {
        case .helperMissing, .incompatibleSchema, .usage: return false
        case .unreadableOutput, .rootRefused, .timedOut, .launchFailed: return true
        }
    }
}

extension Copy {
    /// The empty-picker text for one picker mode.
    public static func pickerEmpty(for mode: PickerMode) -> String {
        switch mode {
        case .manage: return text(.pickerEmpty)
        case .turnOff: return text(.pickerEmptyTurnOff)
        case .turnOn: return text(.pickerEmptyTurnOn)
        case .remove: return text(.pickerEmptyRemove)
        }
    }

    /// Plain text for a runner failure.
    public static func message(for error: RunnerError) -> String {
        switch error {
        case .helperMissing: return text(.errorHelperMissing)
        case .incompatibleSchema: return text(.errorSchema)
        case .unreadableOutput: return text(.errorUnreadable)
        case .usage: return text(.errorUsage)
        case .rootRefused: return text(.errorRoot)
        case .timedOut: return text(.errorTimedOut)
        case .launchFailed: return text(.errorLaunch)
        }
    }
}
