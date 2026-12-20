import Foundation
import Testing
@testable import SceneryKit

struct CopyTests {
    @Test func every_key_has_text() {
        for key in CopyKey.allCases {
            let text = Copy.text(key)
            #expect(!text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, "\(key)")
        }
    }

    @Test func menu_bar_strings_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.menuBarLabel, "Scenery"), (.menuBarLabelAttention, "Scenery, needs your attention"),
            (.menuBarNeedsYouCount, "Action needed: %d"), (.menuBarNothingNeedsYou, "No action needed"), (.sidebarNeedsYou, "Action needed"), (.menuBarSynced, "Synced %@"), (.menuBarNotSyncedYet, "Not synced yet"),
            (.menuBarSignInAgain, "Sign in again to keep syncing"),
            (.menuBarRunnerNotRunning, "The runner isn't running"), (.menuBarSyncing, "Syncing…"), (.menuBarSignInAction, "Sign in again…"),
            (.menuBarSyncNow, "Sync now"), (.menuBarOpenScenery, "Open Scenery"),
            (.openPortal, "Open the portal"), (.menuQuit, "Quit Scenery"),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
    }

    @Test func part_and_loss_texts_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.partDelivered, "%@ %@: %@"), (.partKindCommand, "Command"), (.partKindAgent, "Agent"),
            (.partNameTaken, "%@: a file with this name is already there; Scenery leaves it as it is"),
            (.partInvalidName, "%@: its name does not fit this client"),
            (.partNoMappedTools, "%@: none of its tools exist in this client, so it is not added"),
            (.partUnreadable, "%@: could not be read"),
            (.partGeminiSyntax, "%@: it contains text Gemini CLI would run or read as a file, so it is not added"),
            (.lossSlashName, "Run it as %@"), (.lossToolLimits, "Its tool limits are not kept"),
            (.lossModel, "Its model choice is not kept"), (.lossArguments, "Text typed after its name is not passed in"),
            (.lossArgumentsPositional, "Numbered arguments ($1, $2…) are not passed in"),
            (.lossShellLines, "Shell lines are left as text"), (.lossFileRefs, "@file references are left as text"),
            (.lossClaudeVariables, "Claude Code variables are left as text: %@"),
            (.lossPluginRootSpace, "A shell line uses the plugin folder, whose path has a space"),
            (.lossToolList, "Its tool list is not kept: %@"),
            (.lossToolsDropped, "Tools this client does not have were dropped: %@"),
            (.lossToolPatterns, "Tool limits are not kept"),
            (.lossOtherSettings, "Settings this client has no place for: %@"),
            (.lossGeminiSyntax, "Text that means something special in Gemini CLI is left as it is: %@"),
            (.lossUnknown, "Something is not carried over: %@"),
            (.toolListReadOnly, "it runs read-only"), (.toolListNoShell, "it runs without the shell"),
            (.toolListEveryTool, "it can use every tool"), (.toolListBanUnreadable, "a tool ban could not be read"),
            (.lossArgumentsLeftAsText, "Text typed after its name: this client does not document it, so it is left as text"),
            (.lossToolPatternsDetail, "Tool limits are not kept: %@"), (.lossToolBanNotEnforced, "A ban is not enforced: %@"),
            (.lossToolSharedWithBan, "Removed with a banned tool it shares: %@"),
            (.lossToolEntryUnreadable, "A tool entry could not be read"),
            (.lossSlashNameBare, "It is run under a different name"), (.partWithNote, "%@ (%@)"),
            (.partsShowAll, "Show all %d"), (.partsShowFewer, "Show fewer"), (.partsShowAllFor, "Show all %d parts for %@"),
            (.pluginResultPartial, "Installed; some parts were not added"),
            (.pluginResultPartialUpdated, "Updated; some parts were not added"),
            (.partsShowFewerFor, "Show fewer parts for %@"),
            (.lossSettingsLoose, "Its settings were written in a way that had to be read loosely; check them"),
            (.lossSettingsUnreadable, "Its settings could not be read and were left out"),
            (.lossSharedSkillVisible, "Other clients that read the shared skills folder also list it as a skill"),
            (.lossShellRuns, "Its shell lines run in this client after it asks, whatever tool limits it had"),
            (.toolListBuiltInOnly, "it can use only this client's built-in tools"),
            (.partConfigMcp, "MCP server %@: %@"), (.partConfigHook, "Hook %@: %@"),
            (.partConfigUnusable, "%@: Scenery cannot change %@ without rewriting it, so it is not added"),
            (.partClientSettings, "%@: your settings for this client keep it from running, so it is not added"),
            (.partVariables, "%@: it uses settings this client cannot fill in, so it is not added"),
            (.partNoHookFile, "Hooks: the plugin has no hook file for this client"),
            (.partNotForThisClient, "%@: the plugin leaves it out for this client"),
            (.partRelativePath, "%@: its command uses a path inside the plugin that this client cannot find"),
            (.partConfigNameTaken, "%@: you already have one with this name; Scenery leaves it as it is"),
            (.lossHookMatcher, "It never runs for these tools, which this client does not have: %@"),
            (.planCodexHookReview, "Codex asks you to review new hooks before they run"),
            (.partDeliveredTitle, "%@ %@"), (.partKindSkill, "Skill"), (.partKindHook, "Hook"),
            (.partKindMcpServer, "MCP server"), (.partKindLsp, "Language server"), (.partKindOther, "Part"),
            (.pluginPartKindOther, "Other parts"),
            (.planFinishAddsParts, "Finish install adds its commands and agents afterwards."),
            (.pluginTurnOnNote, "Turn it on to update."),
            (.catalogEnableToUpdateNote, "Turn it on from the installed list to update."),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
    }

    @Test func lead_and_menu_bar_more_strings_are_exact() {
        // The lead payload carries skills, plugins, MCP servers and the AI client count, nothing else of the scan.
        #expect(Copy.text(.leadSmallPrint) == "We'll receive your details and how many tools and AI clients were found, not the list.")
        #expect(Copy.format(.menuBarMoreInActionNeeded, 1) == "More in Action needed: 1")
        #expect(Copy.format(.menuBarMoreInActionNeeded, 3) == "More in Action needed: 3")
    }

    @Test func remove_and_undo_strings_are_exact() {
        // A Remove that runs at once (it can be undone) has no ellipsis; one that asks first keeps it.
        #expect(Copy.text(.remove) == "Remove")
        #expect(Copy.text(.removeEllipsis) == "Remove\u{2026}")
        #expect(Copy.text(.undo) == "Undo")
        #expect(Copy.text(.removedState) == "Removed")
        #expect(Copy.format(.undoRemoveNamed, "notes") == "Undo removing notes")
    }

    @Test func undo_rule_strings_are_exact() {
        #expect(Copy.text(.manageEllipsis) == "Add to Scenery\u{2026}")
        #expect(Copy.text(.turnOnEllipsis) == "Turn on\u{2026}")
        #expect(Copy.text(.removeDuplicateEllipsis) == "Remove duplicate\u{2026}")
        #expect(Copy.text(.catalogUpdateEllipsis) == "Update\u{2026}")
        #expect(Copy.text(.catalogUninstallEllipsis) == "Uninstall\u{2026}")
        #expect(Copy.format(.manageConfirmTitle, "notes") == "Add notes to Scenery?")
        #expect(Copy.format(.turnOnConfirmTitle, "notes") == "Turn on notes?")
        #expect(Copy.format(.removeDuplicateConfirmTitle, "notes") == "Remove the duplicate of notes?")
        #expect(Copy.format(.uninstallConfirmTitle, "notes") == "Uninstall notes?")
        #expect(Copy.format(.updateConfirmTitle, "notes") == "Update notes?")
        #expect(Copy.format(.updateConfirmTitleMany, 2) == "Update 2 skills?")
        #expect(Copy.format(.addBackConfirmTitle, "notes") == "Add notes back to this Mac?")
        #expect(Copy.text(.addedBackState) == "Added back")
        #expect(Copy.format(.undoInstallNamed, "notes") == "Undo installing notes")
        #expect(Copy.format(.undoAddBackNamed, "notes") == "Undo adding notes back")
        // The Add to Scenery sheets say the only way back (or that there is none in the app); the Remove duplicate
        // sheets no longer point at Restore original setup; they say there is no Undo and the copy stays in the backups.
        for key: CopyKey in [.manageConfirmBody, .manageConfirmBodyMany] {
            #expect(Copy.text(key).contains("Restore original setup"), "\(key)")
        }
        for key: CopyKey in [.removeDuplicateConfirmBody, .removeDuplicateConfirmBodyMany] {
            #expect(!Copy.text(key).contains("Restore original setup"), "\(key)")
            let stays = key == .removeDuplicateConfirmBody ? "The copy stays" : "The copies stay"
            #expect(Copy.text(key).contains("There is no Undo for this. \(stays) in Scenery's backups."), "\(key)")
        }
        #expect(Copy.text(.uninstallConfirmBody).contains("Only Install in the Marketplace"))
        #expect(Copy.text(.updateConfirmBody).contains("cannot go back"))
        #expect(Copy.text(.turnOnConfirmBody).contains("no Turn off"))
    }

    @Test func no_overclaiming_words() throws {
        let banned = try NSRegularExpression(
            pattern: #"(?i)\b(safe|safely|safety|clean|secure|secured|secures|guarantee[sd]?)\b"#)
        for key in CopyKey.allCases {
            let text = Copy.text(key)
            let range = NSRange(text.startIndex..., in: text)
            #expect(banned.firstMatch(in: text, range: range) == nil, "\(key): \(text)")
            #expect(!text.lowercased().contains("nothing will change"), "\(key): \(text)")
        }
    }

    @Test func views_use_the_copy_table() throws {
        let sources = Fixtures.packageRoot.appendingPathComponent("Sources/SceneryApp")
        let literal = try NSRegularExpression(pattern: #"(Text|Button|Label|Toggle|\.alert|\.help)\("[A-Za-z]"#)
        let files = FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)?
            .compactMap { $0 as? URL }
            .filter { $0.pathExtension == "swift" } ?? []
        #expect(!files.isEmpty)
        for file in files {
            let text = try String(contentsOf: file, encoding: .utf8)
            let range = NSRange(text.startIndex..., in: text)
            #expect(literal.firstMatch(in: text, range: range) == nil, "\(file.lastPathComponent) has a string literal")
        }
    }

    @Test func runner_controls_strings_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.settingsRunnerTitle, "Runner"),
            (.settingsScannerVersion, "Scanner version"),
            (.runnerRowState, "Status"),
            (.runnerStateRunning, "Running"),
            (.runnerStateStopped, "Stopped"),
            (.runnerRowAccount, "Account"),
            (.runnerRowServer, "Server"),
            (.runnerRowLastSync, "Last sync"),
            (.runnerLastSyncNever, "Not yet"),
            (.runnerRowVersion, "Version"),
            (.runnerVersionUnknown, "Not known"),
            (.runnerRowInstalledBy, "Installed by"),
            (.runnerInstalledApp, "This app"),
            (.runnerInstalledPkg, "Your IT department"),
            (.runnerInstalledBrew, "Homebrew"),
            (.runnerInstalledCommand, "The scenery command"),
            (.runnerRowToolErrors, "Tools with errors"),
            (.runnerDetailsUnknown, "Scenery could not read the runner's details. Try Refresh."),
            (.runnerBrewRestartHint, "Homebrew runs the runner on this Mac. To restart it, run:"),
            (.runnerBrewRestartCommand, "brew services restart scenery"),
            (.runnerRunCheck, "Run a check"),
            (.runnerRestart, "Restart runner…"),
            (.runnerSignOut, "Sign out…"),
            (.runnerRefresh, "Refresh"),
            (.runnerCopyForSupport, "Copy for support"),
            (.runnerCopied, "Copied"),
            (.runnerChecking, "Running the check…"),
            (.runnerRestarting, "Restarting the runner…"),
            (.runnerSigningOut, "Signing out…"),
            (.runnerCheckOk, "Pass"),
            (.runnerCheckWarn, "Warning"),
            (.runnerCheckFail, "Failed"),
            (.checkDaemonRunning, "Runner running"),
            (.checkServiceInstalled, "Starts when you log in"),
            (.checkSignedIn, "Signed in"),
            (.checkDeviceActive, "This Mac is allowed"),
            (.checkServerReachable, "Scenery server reachable"),
            (.checkScanService, "Security scan service reachable"),
            (.checkLiveUpdates, "Live updates from your organization"),
            (.checkLastSync, "Synced recently"),
            (.checkToolsInSync, "Organization tools installed"),
            (.checkSkillsHeld, "Skills held back"),
            (.checkAutoManage, "Skills looked after automatically"),
            (.checkUploadQueue, "Activity uploads"),
            (.checkSignInHelper, "Sign-in helper"),
            (.checkVersionMatch, "Runner matches this app"),
            (.checkClaudeCodePort, "Claude Code sign-in port free"),
            (.checkClaudeCodeConfig, "Claude Code settings private"),
            (.checkStateDb, "Local database"),
            (.checkRestoreBackups, "Backups of your originals"),
            (.restartConfirmTitle, "Restart the runner?"),
            (.restartConfirmBody, "Sync pauses for a few seconds while the runner starts again."),
            (.restartConfirmButton, "Restart"),
            (.runnerRestarted, "The runner was restarted."),
            (.runnerRestartNotAnswering, "The runner was restarted but is not answering yet. Try Refresh in a minute."),
            (.runnerRestartFailedPlain, "The runner could not be restarted."),
            (.runnerRestartNotInstalled, "The runner is not installed on this Mac."),
            (.signOutConfirmTitle, "Sign out of Scenery on this Mac?"),
            (.signOutConfirmBody, "Sync stops on this Mac, the background runner this app installed is removed, and the app goes back to the free version. Your skills, plugins and backups stay exactly where they are."),
            (.signOutConfirmButton, "Sign out"),
            (.runnerSignedOut, "Signed out. Your skills stay where they are."),
            (.runnerSignedOutOffline, "Signed out on this Mac. The session on the server ends when it expires."),
            (.runnerSignOutFailed, "Sign out did not finish: %@"),
            (.runnerSignedOutAgentKept, "Signed out. The runner this app installed could not be removed; Scenery tries again the next time it opens."),
            (.runnerSignedOutNotSignedIn, "This Mac was not signed in."),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
    }

    @Test func teams_state_strings_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.syncChipPortal, "Portal"), (.syncChipLocal, "Local"),
            (.syncReasonTurnedOff, "Turned off"), (.syncReasonBlocked, "Revoked"),
            (.syncReasonFailed, "Couldn't sync"), (.syncReasonRejected, "Rejected"),
            (.syncReasonInReview, "Awaiting approval"),
            (.holdWhyCopiesDiffer, "copies differ"), (.holdWhySecret, "contains a secret"),
            (.holdWhyLink, "links to a file elsewhere"), (.holdWhySuspicious, "flagged by the check"),
            (.holdWhyDuplicate, "same name as another skill"), (.holdWhyUnreadable, "can't be read"),
            (.holdWhyOther, "held by Scenery"),
            (.holdFixChoose, "Choose the copy to keep."),
            (.holdFixSecret, "Remove the secret from the skill, then refresh."),
            (.holdFixLink, "Replace the link with the file itself, then refresh."),
            (.holdFixSuspicious, "Open the check's findings below."),
            (.holdFixRename, "Rename one of the skills, then refresh."),
            (.holdFixPermissions, "Check the folder's permissions, then refresh."),
            (.holdFixAskIT, "Ask IT about this skill in the portal."),
            (.attentionNeedsChoiceTeams,
             "Needs your choice (its copies differ, so open it and choose the one to keep):"),
            (.syncStateUnavailable, "Scenery couldn't read the runner's state. Refresh to try again."),
            (.signInNoticeUnreadable, "Scenery can't read its sign-in on this Mac. Sign in again to keep syncing."),
            (.signInNoticeLocked, "The Mac's keychain is locked. Sync resumes when it is unlocked."),
            (.signInNoticeEnded, "Scenery was signed out on this Mac. Sign in again to keep syncing."),
            (.statusSignInUnavailable, "Sign-in can't be read"), (.statusKeychainLocked, "The Mac's keychain is locked"),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
    }

    // Keys that quote a runner string or a path and so may keep a banned word. Keep this at 3 or fewer.
    private static let bannedWordAllowlist: Set<CopyKey> = []

    @Test func bannedWords() throws {
        // The verbs are banned in any case; "Passed" and "Safe" only as capitalised status words ("1 check passed" is a sentence).
        let banned = try NSRegularExpression(
            pattern: #"\b(manage|manages|managed|managing|enable|enables|enabled|disable|disables|disabled)\b|Teams feature|\b(Passed|Safe)\b"#,
            options: [])
        let lower = try NSRegularExpression(
            pattern: #"\b(manage|manages|managed|managing|enable|enables|enabled|disable|disables|disabled)\b"#,
            options: [.caseInsensitive])
        #expect(Self.bannedWordAllowlist.count <= 3)
        for key in CopyKey.allCases where !Self.bannedWordAllowlist.contains(key) {
            let text = Copy.text(key)
            let range = NSRange(text.startIndex..., in: text)
            #expect(banned.firstMatch(in: text, range: range) == nil, "\(key): \(text)")
            #expect(lower.firstMatch(in: text, range: range) == nil, "\(key): \(text)")
        }
    }

    private static func isShortLabelKey(_ key: CopyKey) -> Bool {
        let name = "\(key)"
        let prefixes = ["menu", "column", "sidebar", "status", "check", "action", "button", "subtitle",
                        "mark", "detailHead", "syncReason", "rowMenu", "portalLink", "kind"]
        return prefixes.contains { name.hasPrefix($0) } || name.hasSuffix("Title")
    }

    /// Label-looking keys that are really full-sentence messages (a notice, a note, an empty state, a body
    /// of text). They keep their sentence punctuation and capitals; every other label-looking key is held to the rules.
    private static let fullSentenceKeys: Set<CopyKey> = [
        .actionNoFile, .actionNoFileSave, .statusInstalled, .statusInstalledBrew, .statusInstalledPkg,
        .statusManagedByIT, .statusRestoreConfirmBody, .statusRestoreFailed, .statusRunnerOutdated,
        .statusRunnerVersionUnknown,
    ]

    /// The standard macOS menu items keep the system's own capitalisation.
    /// Keys that name a sidebar section ("Action needed") keep its capital.
    private static let systemMenuKeys: Set<CopyKey> = [.menuHideOthers, .menuShowAll, .menuSelectAll,
                                                       .menuBarMoreInActionNeeded]

    @Test func noTrailingPeriodOnShortLabels() {
        for key in CopyKey.allCases where Self.isShortLabelKey(key) && !Self.fullSentenceKeys.contains(key) {
            let text = Copy.text(key)
            #expect(!text.hasSuffix("."), "\(key): \(text)")
        }
    }

    @Test func sentenceCaseTitles() {
        let allowed: Set<String> = ["Scenery", "Teams", "MCP", "Claude", "Code", "Codex", "Cursor", "GitHub", "Finder",
                                    "IT", "Mac", "AI", "VS", "Gemini", "CLI", "Windsurf", "Antigravity"]
        for key in CopyKey.allCases
        where Self.isShortLabelKey(key) && !Self.fullSentenceKeys.contains(key) && !Self.systemMenuKeys.contains(key) {
            let text = Copy.text(key)
            var startsSentence = true
            for word in text.split(separator: " ") {
                defer { startsSentence = word.hasSuffix(".") || word.hasSuffix("?") }
                if startsSentence { continue }
                var bare = word.trimmingCharacters(in: .punctuationCharacters.union(.symbols))
                if bare.hasSuffix("'s") || bare.hasSuffix("\u{2019}s") { bare = String(bare.dropLast(2)) }
                guard let first = bare.first, first.isUppercase else { continue }
                #expect(allowed.contains(bare), "\(key): \(text) (\(bare))")
            }
        }
    }
}
