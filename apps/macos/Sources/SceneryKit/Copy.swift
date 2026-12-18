import Foundation

/// One case per user-facing string. Views read text only through `Copy`.
public enum CopyKey: String, CaseIterable {
    // App and menus
    case appName
    case menuHide, menuHideOthers, menuShowAll, menuQuit
    case menuEdit, menuUndo, menuRedo, menuCut, menuCopy, menuPaste, menuSelectAll
    case menuWindow, menuMinimize, menuClose
    case menuView, menuRefresh, menuShowSidebar, menuHideSidebar

    // Window shell
    case brandName, sidebarAll, sidebarNeedsYou, sidebarSkills, sidebarPlugins, sidebarMcp, sidebarLabel, sidebarCountOne, sidebarCountMany, sidebarEmpty, sidebarEmptyHint
    case columnName, columnState, moreActions, moreActionsFor
    case columnKind, columnWhere, columnStatus, columnCheck, columnWhy, columnRemoved, columnDescription
    case rowMenuOpen, rowMenuOpenInPortal, rowMenuRemoveOne, rowMenuRemoveMany, menuTool, menuAbout
    case checkCritical, checkWarning, checkNoFindings
    // List marks and Action needed
    case markOnline, markLocal, markSyncing, markWarning, markCritical, markTeamsFeature
    case markOnlineHelp, markLocalHelp, markSyncingHelp, markWarningHelp, markCriticalHelp, markTeamsFeatureHelp
    case markHelpWithReason, markFoundHelp, detailStateOn, detailStateTurnedOffEarlier
    case actionNeededTitle, actionNeededCountOne, actionNeededCountMany, actionNeededEmpty
    case actionWhyFinding, actionWhyCopyDiffers, actionWhyRefusedByCheck
    case actionChooseCopy, actionCompare, actionReviewFinding, rowButtonNamed
    case attentionWithFindingsOne, attentionWithFindingsMany, setupFindingsOne, setupFindingsMany
    case detailNotRemovableClaudePlugin, detailNotRemovableClient, detailNotRemovableNotInstalled, detailBlockedNote
    case detailClaudePluginRestart
    // Archive
    case sidebarArchive, archiveEmpty, archiveTeamsLine
    case archiveAddBack, archiveAddBackLabel, archiveRemovedJustNow, archiveRemovedUnknown, archiveLoadFailed, archiveLoading
    case addedBackOne, openArchive, ok, addBackRefusedTitle, showBackupInFinder

    // Welcome
    case welcomeTitle
    case welcomeLineScan, welcomeLineBackup, welcomeLineAction
    case welcomeCompanyLink, welcomeTeamsLine, welcomeLearnMore
    case getStartedButton, scanning, progressManagingOne, progressManagingMany

    // Results
    case resultsTitle, refresh, scannedAt, scannedJustNow
    case countSkillOne, countSkillMany, countPluginOne, countPluginMany, countMcpOne, countMcpMany
    case basicCheckScope, saveFailedNote
    case clientShared
    case kindSkill, kindPlugin, kindMcp, kindUnknown
    case checkChipCritical, checkChipWarning, checkNoIndicators, checkIncomplete, checkNotChecked, checkFinding, checkMore, checkIncompleteSuffix
    case failedCheckLabel, failedCheckHelp
    case back, detailInstalledIn, detailNotManagedClient, detailCheck, detailState, detailHowToFix
    case detailNoFindings, detailSkippedFiles, detailNotChecked, detailNextSteps
    case findingWhat, findingReason, findingReasonNoLocation, findingRemediationFallback
    case selectAll, bulkTitle, bulkTitleNow
    case emptyInventory
    case stateManaged, stateSynced, stateOff, stateOffInClient, stateOn, stateProtected, stateListedOnly, stateTeamsFeature

    // Adoption report, enable-failing confirm, manage
    case setupManagedOne, setupManagedMany, setupNone, setupCheckedOnly
    case setupNeedsChoiceOne, setupNeedsChoiceMany, openSettings
    case attentionNeedsChoice, attentionMore
    // Teams mode: a state for every tool, what clears a hold, sign-in notices
    case syncChipPortal, syncChipLocal, syncChipDisabled
    // Duplicates (Teams mode): the recommended action, the menu beside it, the reason, Use this copy and Compare
    case removeDuplicate, compareCopy, useCopy, duplicateMoreLabel, listAnd, listComma
    case duplicateReasonPublished, duplicateReasonPair, duplicateFixPublished, duplicateFixCatalog, duplicateFixPair
    case useCopyTitle, useCopyBodyOwn, useCopyBodyCatalog, useCopyConfirm, useCopyBackupsIntro
    case compareTitle, compareThisCopy, comparePublishedCopy, compareOtherCopy, compareWith, compareFiles
    case compareChanged, compareOnlyHere, compareOnlyPublished, compareOnlyOther, compareUnchangedOne, compareUnchangedMany
    case compareNotText, compareWithheld, compareSizeHere, compareSizeOther, compareTooLarge, compareTruncated, compareTruncatedNote
    case compareLinkTo, compareNoLink, compareFolder, compareExecOnly, compareNoNewline, compareSelectFile
    case compareAddedLine, compareRemovedLine, compareContextLine, compareNoDifferences
    case copyDiffOneLine, copyDiffManyLines, done, compareBody
    case chooseCopyKeepSelected, copyChoiceSelected, copyChoicePosition, useCopyButton
    // The diff inside the choose-a-copy sheets
    case copyDiffHeading, copyDiffLoading, copyDiffUnavailable
    case copyDiffOnlyIn, copyDiffShowFile, copyDiffHideFile, copyDiffNotInCopy, copyDiffPickCopy, copyDiffColumnLabel, copyDiffOnlyLine
    case syncReasonTurnedOff, syncReasonBlocked, syncReasonFailed, syncReasonRejected, syncReasonInReview
    case holdWhyCopiesDiffer, holdWhySecret, holdWhyLink, holdWhySuspicious, holdWhyDuplicate, holdWhyUnreadable, holdWhyOther
    case syncRefusedByCheck
    case holdFixChoose, holdFixSecret, holdFixLink, holdFixSuspicious, holdFixRename, holdFixPermissions, holdFixAskIT
    case chooseCopyTitle, chooseCopyBody, chooseCopyKeep, chooseCopyKeepLabel, chooseCopyRevealLabel
    case chooseCopyModified, chooseCopyKept, chooseCopyKeptNoPath, chooseCopyBodyMany, chooseCopyKeptMany
    case chooseCopyKeptManyCount, chooseCopyKeptManyNoPath, chooseCopyRunnerStopped, chooseCopySynced, chooseCopyUseSynced
    case chooseCopy, openInPortal, openPortal, portalLinkShare, portalLinkRequestMcp
    case runnerSignInAgain, runnerSigningInAgain, runnerSignInAgainFailed, runnerSignInAgainNoServer, runnerSignOutNoServer, opensInBrowser
    // Pair this Mac again (IT revoked the device)
    case runnerPairAgain, runnerPairing, runnerPairAgainNoServer, pairSheetTitle, pairSheetBody, pairSheetPortalLink
    case pairSheetField, pairSheetPlaceholder, pairSheetButton, pairSheetFailed, menuBarPairAgain, menuBarPairAction
    case signInNoticeRevoked, statusDeviceRevoked
    // Menu bar item (Teams mode)
    case menuBarLabel, menuBarLabelAttention, menuBarNeedsYouCount, menuBarNothingNeedsYou, menuBarSynced, menuBarNotSyncedYet, menuBarSignInAgain
    case menuBarSignInAction, menuBarRunnerNotRunning, menuBarSyncing, menuBarSyncNow, menuBarOpenScenery
    case runnerSignOutFailedPlain, syncFailed, menuBarMoreInActionNeeded
    case portalMenuTitle, portalOpenMyTools, searchPlaceholder, searchNoMatches, menuFind
    case attentionNeedsChoiceTeams, syncStateUnavailable, signInNoticeUnreadable, signInNoticeLocked, signInNoticeEnded
    case statusSignInUnavailable, statusKeychainLocked
    // Settings page and the Teams lock
    case sidebarSettings, menuSettings, settingsSetupTitle, settingsBackupIntro, settingsRestoreNote
    case settingsTeamsTitle, settingsReportTitle, settingsReportBody, teamsLockHelp
    case settingsThisMacTitle, settingsDemoRow, settingsDemoBody
    case settingsAboutTitle, settingsAppVersion
    case settingsPaneGeneral, settingsPaneAccount, settingsYourTeamTitle, settingsConnectRow, settingsConnectBody, connectButton
    case accountSignInEnded, accountRowPortal, accountRowOrganization, accountSignOutTitle, accountSignOutBody
    case runnerChecksTitle, runnerRestartRow, runnerRestartBody, runnerRunAgain, runnerMoreWarningOne, runnerMoreWarningMany
    case runnerNoticeNotSignedIn, runnerNoticeStopped, openRunnerSettings, openAccountSettings, restoreRunning
    case runnerPassedOne, runnerPassedMany, runnerChecksJoin, runnerShowAll, runnerShowFewer
    // What Scenery did, on an item's page
    case detailSceneryLabel, detailNoteManaged, detailNoteNeedsChoice
    // Detail page header and sections
    case detailHeadBlocked, detailHeadDuplicate, detailHeadNotAdded, detailHeadCopiesDiffer, detailBlockedWhere
    case detailTeamsFeatureNote, detailSectionDetails, detailMcpServers, detailShowInFinderFor, detailActionsLabel
    case findingSeverityHigh, findingSeverityOther, catalogStateUpdate
    case cancel
    case conflictTitle, conflictKeep, conflictInUse, conflictKept, conflictKeptMany
    case noticeProtected, noticePaidOnly, noticeUnsupported, noticeNotFound, noticeUnknownOutcome, noticeExit1
    case noticeChanged, noticeFullRunner, noticeConflictAgain
    case summaryDoneOne, summaryDoneMany, summaryConflict, dismiss
    case actionNoFile, actionNoFileSave

    // Manage, disable, enable, remove, details, teams prompts
    case manage, enable, remove, details, shareWithTeam
    case removeConfirmOne, removeConfirmMany, removeConfirmButton
    case removeConfirmOneTeams, removeConfirmManyTeams, removeConfirmPluginNamed, removeConfirmPluginCount, catalogSkillsShort
    case removedOne, removedMany, removedTeamsOne, removedTeamsMany
    case removedMarketOne, removedMarketMany, removedMixedMany
    case removeConfirmMarketOne, removeConfirmMarketMany, removeConfirmMixedMany
    case removeTitleOne, removeTitleMany, removeTitleOneTeams, removeTitleManyTeams, removeEllipsis
    case undo, removedState, removedStateHelp, removeNamed, undoRemoveNamed
    // The typed Status words of a row (Removed is `removedState`), where a tool is, and the window subtitle
    case factThisMac, factWhere, factPath, factScanned, factStatus, factOriginal, factBackedUp, factCheck
    case factRemove, factWhy, factCopies, factResult, factRevokedBy, factWasIn, factYourCompany, detailFindingsOne
    case detailFindingsMany, detailHowToFixColon, detailCheckNote, detailHeldTitle, detailHeldCopiesDiffer, detailWhatHappened, detailRevokedLine, detailCopiesTitle, detailMoreActions
    case statusInstalledWord, statusLocalWord, statusSyncingWord, statusWaitingForITWord, statusHeldWord
    case statusRejectedWord, statusRevokedWord, statusTurnedOffWord, statusListedOnlyWord, statusNotAddedWord
    case wherePlaces
    case subtitleToolOne, subtitleToolMany, subtitleScanned, subtitleSynced, subtitleWaitOne, subtitleWaitMany
    case subtitleWaitNone, subtitleCatalog, agoJustNow
    // Undo or ask first: the buttons that ask end with an ellipsis, their sheets, and the Undo states
    case manageEllipsis, turnOnEllipsis, removeDuplicateEllipsis, catalogUpdateEllipsis, catalogUninstallEllipsis
    case catalogInstallManyAsk, manageConfirmTitle, manageConfirmBody, manageConfirmTitleMany, manageConfirmBodyMany
    case turnOnConfirmTitle, turnOnConfirmBody, turnOnConfirmTitleMany, turnOnConfirmBodyMany
    case removeDuplicateConfirmTitle, removeDuplicateConfirmBody, removeDuplicateConfirmBodyMany
    case uninstallConfirmTitle, uninstallConfirmBody
    case updateConfirmTitle, updateConfirmBody, updateConfirmTitleMany, updateConfirmBodyMany, updateConfirmTitleMixed
    case addBackConfirmTitle, addBackConfirmBody
    case undoInstallNamed, undoInstallHelp, addedBackState, addedBackStateHelp, undoAddBackNamed
    // The Settings window, the window title, the toolbar, Status and Welcome
    case settingsWindowTitle, settingsBackupsLabel, settingsRestoreLabel
    case windowTitleWelcome, windowTitleStatus, windowTitleEnable, windowTitleRestore
    case toolbarRefreshLabel, toolbarRepositoryMenu, statusAccountLabel, statusManagedLabel, statusBackupsLabel
    case statusManagedCounts, catalogFindingCritical, catalogFindingWarning
    case requestDemo, enableSync, close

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
    case enableLine1, enableLine2, enableLine3, enableLine4, enableStep1, enableStep2, enableStep3, enableStep4, enableForTeams, enableSignIn, enableWaiting, enableBack
    case enableMoveToApplications, enableStatusFailed, enableInstallFailed
    case enableSignInFailed, enableSignInFailedKept, enableRemoveFailed
    case statusTitle, statusButton, statusSeeResults, statusNotSignedIn, statusSignedIn, statusSignedInAs, statusSignedInAsOrg
    case statusManaging, statusRunnerOutdated, statusRunnerVersionUnknown
    case statusBackups, statusInstalled, statusInstalledBrew, statusInstalledPkg
    case statusRestoreConfirmBody, statusExitCode
    case enableRecordFailed, enableLeftoverRemoved, enableLeftoverNotRemoved, enableLeftoverNothing, signedOutElsewhereRemoved, signedOutElsewhereNothing, enableSignInFailedNothing, checkingThisMac
    case statusManagedByIT, registryNotice, statusRestoreFailed
    case uninstallTitleDone, uninstallNotFinished, uninstallRestored, uninstallRestoredOne, uninstallClients, uninstallClientsOne
    case uninstallServiceRemoved, uninstallOwnKept, uninstallOwnKeptOne, uninstallRestartApps, uninstallItemFailed, uninstallItemFailedWhy
    case uninstallKeptBoth, uninstallKeptYours, uninstallBackupsKept, uninstallWarnings, uninstallWarningOne
    case uninstallShowDetails, uninstallHideDetails, uninstallSetAsideIntro, uninstallOpenReport

    // Marketplace
    case sidebarMarketplace, addRepository, addRepositoryTitle, addRepositoryHint, addRepositoryPlaceholder
    case addRepositoryButton, addRepositoryProgress, refreshRepository, removeRepository, viewOnGitHub
    case removeRepositoryTitle, removeRepositoryBody
    case catalogInstall, catalogInstalled, catalogUpdate, catalogNotSupported, catalogNameTaken, catalogInstallMany
    case catalogKindSkill, catalogKindPlugin, catalogFetchedAt
    case catalogInstallsToSkill, catalogPluginLater, catalogContains, catalogMcpListed, catalogUpdateHint
    case catalogTruncated, catalogUninstall, catalogEmpty, catalogNameTakenNote
    case catalogReasonInvalidName, catalogReasonSymlink, catalogReasonExternal, catalogReasonUnsupported
    case catalogReasonMissing, catalogReasonRootTooLarge, catalogReasonRootInPlugin, catalogReasonGeneric
    case catalogCountCommands, catalogCountAgents, catalogCountSkills, catalogCountHooks, catalogCountMcp
    case installFindingsTitleOne, installFindingsTitleMany, installFindingsBody, installAnyway
    case catalogContentsOnly, planColumnClient, planColumnChanges, catalogCheckNote, catalogInstallNamed, catalogUpdateNamed, catalogKindInPlugin, catalogOwnerLabel, catalogRepositoryLabel, catalogCommitLabel, planAbsentLine, catalogInstallsToLabel, catalogSourceLabel, catalogNotInstalled
    case catalogPluginSkills, catalogPluginsLeftOut
    case addRepositoryField, catalogEmptyHint, removeRepositoryMenu, catalogMcpShort
    case detailInstalledFrom
    case suggestedRepositories, suggestedAnthropicSkills, suggestedMattPocockSkills, suggestedVercelAgentSkills, suggestedAddLabel

    // Whole plugins
    case pluginCardTitle, pluginInstall, planEverything, planSkillsOnly, planNothingYet, planNotOnThisMac, planInstalled
    case partNotYet, partInstalledAlone, partNoClientSupport, partSkippedOther, partUnconfirmed
    case partDelivered, partKindCommand, partKindAgent, partNameTaken, partInvalidName, partNoMappedTools
    case partUnreadable, partGeminiSyntax
    case partConfigMcp, partConfigHook, partConfigUnusable, partClientSettings, partVariables, partNoHookFile
    case partNotForThisClient, partRelativePath, partConfigNameTaken, lossHookMatcher, planCodexHookReview
    case lossSlashName, lossToolLimits, lossModel, lossArguments, lossArgumentsPositional, lossArgumentsLeftAsText
    case lossShellLines, lossFileRefs, lossClaudeVariables, lossPluginRootSpace, lossToolList, lossToolsDropped
    case lossToolPatterns, lossToolPatternsDetail, lossOtherSettings, lossGeminiSyntax, lossUnknown
    case toolListReadOnly, toolListNoShell, toolListEveryTool, toolListBanUnreadable
    case partsShowAll, partsShowFewer, partsShowAllFor, partsShowFewerFor
    case lossSettingsLoose, lossSettingsUnreadable, lossSharedSkillVisible, lossShellRuns, toolListBuiltInOnly
    case partDeliveredTitle, partKindSkill, partKindHook, partKindMcpServer, partKindLsp, partKindOther, pluginPartKindOther
    case pluginResultPartialUpdated, planFinishAddsParts, pluginTurnOnNote, catalogEnableToUpdateNote
    case lossSlashNameBare, lossToolEntryUnreadable, lossToolSharedWithBan, lossToolBanNotEnforced, partWithNote
    case planRunsHooks, planRunsOneHook, planStartsMcp, planStartsOneMcp, planMcpCommand, planBlockedFallback
    case pluginResultFailed, pluginResultPartial, pluginResultInstalled, pluginFinishInstall, pluginUpdate, pluginClientOff
    case pluginPartsCommands, pluginPartsAgents, pluginPartsHooks, pluginPartsMcp
    case pluginPartKindSkills, pluginPartKindCommands, pluginPartKindAgents, pluginPartKindHooks, pluginPartKindMcp
    case pluginCardIntro, pluginPlanLoadingLabel, pluginResultsTitle, pluginNothingDeliverable
    case pluginUpdateTitle, pluginUpdateIntro, pluginFinishTitle, pluginFinishIntro, pluginInstalledTitle
    case pluginResultUpToDate, pluginResultOff, pluginResultOn, pluginResultRemoved, planHookRuns
    case planStartsLsp, planStartsOneLsp, planLspCommand, planAlsoRuns
    case alsoFrontmatterHook, alsoBin, alsoMonitor, alsoWorkflow, alsoOutputStyle, alsoHookModule, alsoMcpBundle
    case planNotPartOfUpdate, planGetsNewVersion, pluginResultFailedNoReason
    case catalogCountLsp, pluginPartsLsp, catalogPartOfNote, catalogOpenPlugin, pluginPlanStale
    case clientClaudeCode, clientCodex, clientCursor, clientGeminiCli, clientAntigravity, clientVsCode, clientWindsurf
    case clientPi, clientOther

    // Runner section
    case settingsRunnerTitle, settingsScannerVersion
    case runnerRowState, runnerStateRunning, runnerStateStopped, runnerRowAccount, runnerRowServer
    case runnerRowLastSync, runnerLastSyncNever, runnerRowVersion, runnerVersionUnknown, runnerRowInstalledBy
    case runnerInstalledApp, runnerInstalledPkg, runnerInstalledBrew, runnerInstalledCommand, runnerRowToolErrors
    case runnerDetailsUnknown, runnerBrewRestartHint, runnerBrewRestartCommand
    case runnerRunCheck, runnerRestart, runnerSignOut, runnerRefresh, runnerCopyForSupport, runnerCopied
    case runnerRefreshing, runnerChecking, runnerRestarting, runnerSigningOut, runnerCheckOk, runnerCheckWarn, runnerCheckFail
    case checkDaemonRunning, checkServiceInstalled, checkSignedIn, checkDeviceActive, checkServerReachable
    case checkScanService, checkLiveUpdates, checkLastSync, checkToolsInSync, checkSkillsHeld, checkAutoManage
    case checkUploadQueue, checkSignInHelper, checkVersionMatch, checkClaudeCodePort, checkClaudeCodeConfig
    case checkStateDb, checkRestoreBackups
    case restartConfirmTitle, restartConfirmBody, restartConfirmButton, runnerRestarted, runnerRestartNotAnswering
    case runnerRestartFailedPlain, runnerRestartNotInstalled
    case signOutConfirmTitle, signOutConfirmBody, signOutConfirmButton, runnerSignedOut
    case runnerSignedOutOffline, runnerSignOutFailed, runnerSignedOutAgentKept, runnerSignedOutNotSignedIn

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
        case .menuRefresh: return "Refresh"
        case .menuShowSidebar: return "Show Sidebar"
        case .menuHideSidebar: return "Hide Sidebar"
        case .brandName: return "Scenery"
        case .sidebarAll: return "All tools"
        case .sidebarNeedsYou: return "Action needed"
        case .sidebarSkills: return "Skills"
        case .sidebarPlugins: return "Plugins"
        case .sidebarMcp: return "MCP servers"
        case .sidebarLabel: return "Categories"
        case .sidebarEmpty: return "Nothing under %@ on this Mac."
        case .sidebarEmptyHint: return "Refresh after you add something."
        case .columnName: return "Name"
        case .columnState: return "State"
        case .columnKind: return "Kind"
        case .columnWhere: return "Where"
        case .columnStatus: return "Status"
        case .columnCheck: return "Check"
        case .columnWhy: return "Why"
        case .columnRemoved: return "Removed"
        case .columnDescription: return "Description"
        case .rowMenuOpen: return "Open"
        case .rowMenuOpenInPortal: return "Open in portal \u{2197}"
        case .rowMenuRemoveOne: return "Remove 1 tool"
        case .rowMenuRemoveMany: return "Remove %d tools"
        case .menuTool: return "Tool"
        case .menuAbout: return "About Scenery"
        case .moreActions: return "More actions"
        case .moreActionsFor: return "More actions for %@"
        case .checkCritical: return "Critical"
        case .checkWarning: return "Warning"
        case .checkNoFindings: return "No findings"
        case .markOnline: return "Online"
        case .markLocal: return "Local only"
        case .markSyncing: return "Syncing"
        case .markWarning: return "Warning"
        case .markCritical: return "Critical"
        case .markTeamsFeature: return "Teams feature"
        case .markOnlineHelp: return "Online: managed through the Scenery portal"
        case .markLocalHelp: return "Local only: on this Mac, not in the portal"
        case .markSyncingHelp: return "Syncing: uploading or waiting on the portal"
        case .markWarningHelp: return "Warning: it works, but needs a look"
        case .markCriticalHelp: return "Critical: a serious finding or a block"
        case .markTeamsFeatureHelp: return "Teams feature: MCP servers are not managed in the free app"
        case .markHelpWithReason: return "%@: %@"
        case .markFoundHelp: return "Found on this Mac, not added yet"
        case .detailStateOn: return "On"
        case .detailStateTurnedOffEarlier: return "Turned off earlier"
        case .actionNeededTitle: return "Action needed"
        case .actionNeededCountOne: return "1 tool"
        case .actionNeededCountMany: return "%d tools"
        case .actionNeededEmpty: return "Nothing needs you right now"
        case .actionWhyFinding: return "%@ finding: %@"
        case .actionWhyCopyDiffers: return "Another copy of this skill is different. Choose which one to keep."
        case .actionWhyRefusedByCheck: return "Refused by the check"
        case .actionChooseCopy: return "Choose a copy\u{2026}"
        case .actionCompare: return "Compare\u{2026}"
        case .actionReviewFinding: return "Review finding"
        case .rowButtonNamed: return "%@, %@"
        case .attentionWithFindingsOne: return "1 tool has findings. See Action needed"
        case .attentionWithFindingsMany: return "%d tools have findings. See Action needed"
        case .setupFindingsOne: return "1 has findings."
        case .setupFindingsMany: return "%d have findings."
        case .detailNotRemovableClaudePlugin: return "Claude Code installed this plugin itself, so Scenery cannot remove it. Remove it in Claude Code."
        case .detailClaudePluginRestart: return "Claude Code notices a removed or added-back plugin after it restarts."
        case .detailNotRemovableNotInstalled: return "Scenery did not install this, so it cannot remove it."
        case .detailNotRemovableClient: return "Scenery does not manage this client's folder yet, so it cannot remove this copy."
        case .detailBlockedNote: return "Your company blocked this tool. It is not in your AI clients."
        case .sidebarArchive: return "Archive"
        case .archiveEmpty: return "Nothing has been removed from this Mac"
        case .archiveTeamsLine: return "Skills that are in the Scenery portal are not listed here. Add them again from the portal."
        case .archiveAddBack: return "Add back"
        case .archiveAddBackLabel: return "Add %@ back"
        case .archiveRemovedJustNow: return "Just now"
        case .archiveRemovedUnknown: return "Earlier"
        case .archiveLoadFailed: return "Scenery could not read the Archive."
        case .archiveLoading: return "Reading the Archive…"
        case .addedBackOne: return "Added %@ back. It is in All tools again."
        case .openArchive: return "Open the Archive"
        case .ok: return "OK"
        case .addBackRefusedTitle: return "%@ is already on this Mac"
        case .showBackupInFinder: return "Show backup in Finder"
        case .sidebarCountOne: return "1 item"
        case .sidebarCountMany: return "%d items"

        case .welcomeTitle:
            return "Take charge of the AI tools on this Mac"
        case .welcomeLineScan:
            return "Scenery scans this Mac for skills, plugins and MCP servers. The scan runs here and nothing is sent."
        case .welcomeLineBackup:
            return "It looks after the skills it finds and backs up the originals, so you can always put them back."
        case .welcomeLineAction:
            return "Anything that fails the basic check waits for you in Action needed. MCP servers are listed only."
        case .welcomeCompanyLink: return "My company uses Scenery"
        case .welcomeTeamsLine: return "Scenery for Teams adds IT review and sync across your team."
        case .welcomeLearnMore: return "Learn more"
        case .getStartedButton:
            return "Get started"
        case .scanning: return "Scanning this Mac…"
        case .progressManagingOne: return "Taking over 1 skill…"
        case .progressManagingMany: return "Taking over %d skills…"

        case .resultsTitle: return "On this Mac"
        case .refresh: return "Refresh"
        case .scannedAt: return "Scanned %@"
        case .scannedJustNow: return "Scanned just now"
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
        case .clientShared: return "Shared"
        case .kindSkill: return "Skill"
        case .kindPlugin: return "Plugin"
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
        case .back: return "Back"
        case .detailInstalledIn: return "Installed in"
        case .detailNotManagedClient: return "Scenery does not manage this client's folder yet."
        case .detailCheck: return "Basic check"
        case .detailHowToFix: return "How to fix"
        case .detailState: return "State"
        case .detailNoFindings: return "The basic check found no known indicators."
        case .detailSkippedFiles: return "Not fully checked: %d of %d files were skipped."
        case .detailNotChecked: return "The basic check did not run on this item."
        case .failedCheckLabel: return "Failed the basic check"
        case .failedCheckHelp: return "Failed the basic check. Open it to see why and how to fix it."
        case .detailNextSteps:
            return "Review the file at that location. If you do not trust this tool, remove it. If you have fixed it, Refresh checks it again."
        case .findingWhat: return "%@."
        case .findingReason: return "Rule %@ matched at %@."
        case .findingReasonNoLocation: return "Rule %@ matched."
        case .findingRemediationFallback:
            return "Open the file at that location, remove or rewrite what the rule flags, then Refresh to check again."
        case .selectAll: return "Select all"
        case .bulkTitle: return "%@ (%d)\u{2026}"
        case .bulkTitleNow: return "%@ (%d)"
        case .emptyInventory:
            return "Nothing was found. Scenery looked for skills, plugins and MCP servers in the places AI tools keep them."
        case .stateManaged: return "In Scenery"
        case .stateSynced: return "managed by Scenery sync"
        case .stateOff: return "Off"
        case .stateOffInClient: return "Off in Claude Code"
        case .stateOn: return "On"
        case .stateProtected: return "built in · left alone"
        case .stateListedOnly: return "listed only"
        case .stateTeamsFeature: return "Teams feature"

        case .setupManagedOne: return "Scenery now manages 1 skill. The original is backed up."
        case .setupManagedMany: return "Scenery now manages %d skills. The originals are backed up."
        case .setupNone: return "Scenery is not managing any skills yet."
        case .setupCheckedOnly: return "Scenery checked this Mac."
        case .setupNeedsChoiceOne: return "1 needs your choice."
        case .setupNeedsChoiceMany: return "%d need your choice."
        case .openSettings: return "Settings\u{2026}"
        case .attentionNeedsChoice: return "Needs your choice (its copies differ, so open it and pick one to add to Scenery):"
        case .syncChipPortal: return "Portal"
        case .syncChipLocal: return "Local"
        case .syncChipDisabled: return "Off"
        case .removeDuplicate: return "Remove duplicate"
        case .compareCopy: return "Compare…"
        case .useCopy: return "Use this copy instead…"
        case .duplicateMoreLabel: return "More choices for this duplicate"
        case .listAnd: return " and "
        case .listComma: return ", "
        case .duplicateReasonPublished: return "Duplicate: another copy of this skill is already published."
        case .duplicateReasonPair: return "Duplicate: two copies of this skill differ."
        case .duplicateFixPublished:
            return "This copy is not in use: %@. Remove duplicate moves it to your backups, and Restore original setup brings it back. To keep its changes instead, compare it with the published copy."
        case .duplicateFixCatalog:
            return "This copy is not in use: %@. To keep its changes, compare it with the published copy, then use this copy instead."
        case .duplicateFixPair: return "Neither copy is in use until you choose: %@. Choose the copy to keep, or compare them first."
        case .useCopyTitle: return "Use this copy of %@ instead?"
        case .useCopyBodyOwn:
            return "The content of this copy (%@) replaces the published copy's content on this Mac. Both are backed up first, and Restore original setup brings them back. Scenery uploads it as a new private version."
        case .useCopyBodyCatalog:
            return "The content of this copy (%@) replaces the published copy's content on this Mac. Both are backed up first, and Restore original setup brings them back. Scenery saves it as a private branch. Submit it for IT review from the portal."
        case .useCopyConfirm: return "Use this copy"
        case .useCopyBackupsIntro: return "Backed up first:"
        case .compareTitle: return "Compare the copies of %@"
        case .compareThisCopy: return "This copy"
        case .comparePublishedCopy: return "Published copy"
        case .compareOtherCopy: return "Other copy"
        case .compareWith: return "Compare with"
        case .compareFiles: return "Files"
        case .compareChanged: return "Changed"
        case .compareOnlyHere: return "Only in this copy"
        case .compareOnlyPublished: return "Only in the published copy"
        case .compareOnlyOther: return "Only in the other copy"
        case .compareUnchangedOne: return "1 unchanged file"
        case .compareUnchangedMany: return "%d unchanged files"
        case .compareNotText: return "This file can't be shown as text."
        case .compareWithheld: return "Not shown: this file's name suggests it holds a secret."
        case .compareSizeHere: return "This copy: %@"
        case .compareSizeOther: return "%@: %@"
        case .compareTooLarge: return "File too large to compare here."
        case .compareTruncated: return "This file's text was left out because the comparison is large."
        case .compareTruncatedNote: return "Some files are too large to show here, so their text is left out."
        case .compareLinkTo: return "Link to %@"
        case .compareNoLink: return "No link here"
        case .compareFolder: return "An empty folder."
        case .compareExecOnly: return "The text is the same. Only the permission to run it as a program differs."
        case .compareNoNewline: return "No newline at end of file"
        case .compareSelectFile: return "Select a file to see what changed."
        case .compareAddedLine: return "Added, line %d: %@"
        case .compareRemovedLine: return "Removed, line %d: %@"
        case .compareContextLine: return "Line %d: %@"
        case .compareNoDifferences: return "Only unchanged files."
        case .copyDiffOneLine: return "1 line differs"
        case .copyDiffManyLines: return "%d lines differ"
        case .done: return "Done"
        case .chooseCopyKeepSelected: return "Keep selected copy"
        case .copyChoiceSelected: return "Selected"
        case .copyChoicePosition: return "%d of %d"
        case .useCopyButton: return "Use this copy\u{2026}"
        case .compareBody: return "This is read-only. Nothing changes until you choose an action."
        case .copyDiffHeading: return "What differs"
        case .copyDiffLoading: return "Comparing the copies"
        case .copyDiffUnavailable: return "The differences could not be shown. You can still choose a copy."
        case .copyDiffOnlyIn: return "Only in %@"
        case .copyDiffShowFile: return "Show what changed in %@"
        case .copyDiffHideFile: return "Hide what changed in %@"
        case .copyDiffNotInCopy: return "Not in this copy."
        case .copyDiffPickCopy: return "Copy shown in this column"
        case .copyDiffColumnLabel: return "%@ copy"
        case .copyDiffOnlyLine: return "Only in %@, line %d: %@"
        case .syncReasonTurnedOff: return "Turned off"
        case .syncReasonBlocked: return "Blocked by IT"
        case .syncReasonFailed: return "Couldn't sync"
        case .syncReasonRejected: return "Not approved by IT"
        case .syncReasonInReview: return "Waiting for IT review"
        case .holdWhyCopiesDiffer: return "copies differ"
        case .holdWhySecret: return "contains a secret"
        case .holdWhyLink: return "links to a file elsewhere"
        case .holdWhySuspicious: return "flagged by the check"
        case .holdWhyDuplicate: return "same name as another skill"
        case .holdWhyUnreadable: return "can't be read"
        case .holdWhyOther: return "held by Scenery"
        case .chooseCopy: return "Choose a copy\u{2026}"
        case .chooseCopyTitle: return "Choose the copy of %@ to keep"
        case .chooseCopyBody: return "The two copies differ. Scenery keeps the one you choose and backs up the other. Nothing is merged."
        case .chooseCopyKeep: return "Keep %@ copy"
        case .chooseCopyKeepLabel: return "Keep the %@ copy"
        case .chooseCopyRevealLabel: return "Show the %@ copy in Finder"
        case .chooseCopyModified: return "Last changed %@"
        case .chooseCopyKept: return "Kept the %@ copy of %@. The other copy is in your backups (%@). Restore original setup puts it back."
        case .chooseCopyBodyMany: return "The copies differ. Scenery keeps the one you choose and backs up the others. Nothing is merged."
        case .chooseCopyKeptMany: return "Kept the %@ copy of %@. The other copies are in your backups (%@). Restore original setup puts them back."
        case .chooseCopyKeptManyNoPath: return "Kept the %@ copy of %@. The other copies are in your backups. Restore original setup puts them back."
        case .chooseCopyKeptManyCount: return "Kept the %@ copy of %@. The other copies are in your backups (%d folders). Restore original setup puts them back."
        case .chooseCopyRunnerStopped: return "The runner isn't running, so this finishes when it starts."
        case .chooseCopySynced: return "Scenery syncs this copy."
        case .chooseCopyUseSynced: return "To use this copy instead, copy its files into the synced one."
        case .chooseCopyKeptNoPath: return "Kept the %@ copy of %@. The other copy is in your backups. Restore original setup puts it back."
        case .openInPortal: return "Open in portal"
        case .openPortal: return "Open the portal"
        case .portalLinkShare: return "Share a tool\u{2026}"
        case .portalLinkRequestMcp: return "Request an MCP server\u{2026}"
        case .runnerSignOutFailedPlain: return "Sign out did not finish"
        case .syncFailed: return "Couldn\u{2019}t sync. Try again."
        case .menuBarMoreInActionNeeded: return "%d more in Action needed"
        case .portalMenuTitle: return "Portal"
        case .portalOpenMyTools: return "Open My tools"
        case .searchPlaceholder: return "Search"
        case .searchNoMatches: return "Nothing matches \u{201C}%@\u{201D}"
        case .menuFind: return "Find"
        case .runnerSignInAgain: return "Sign in again"
        case .runnerSigningInAgain: return "Signing in\u{2026}"
        case .opensInBrowser: return "Opens in your browser"
        case .runnerSignInAgainNoServer:
            return "Scenery can't read which server this Mac signs in to, so it can't sign in again. Refresh to try again."
        case .runnerSignOutNoServer:
            return "Scenery can't sign out because it doesn't recognize the server this Mac is signed in to. Refresh to try again."
        case .runnerSignInAgainFailed: return "Scenery could not sign in again. Nothing was changed. Try again."
        case .runnerPairAgain: return "Pair this Mac again…"
        case .runnerPairing: return "Pairing this Mac\u{2026}"
        case .runnerPairAgainNoServer:
            return "Scenery can't read which server this Mac was paired with, so it can't pair it again. Refresh to try again."
        case .pairSheetTitle: return "Pair this Mac again"
        case .pairSheetBody: return "IT signed this Mac out of Scenery, so it needs a new pairing code from the portal."
        case .pairSheetPortalLink: return "Get a pairing code"
        case .pairSheetField: return "Pairing code"
        case .pairSheetPlaceholder: return "SCN-XXXX-XXXX"
        case .pairSheetButton: return "Pair"
        case .pairSheetFailed: return "Scenery could not pair this Mac. Nothing was changed. Try again."
        case .menuBarPairAgain: return "Pair this Mac again to keep syncing"
        case .menuBarPairAction: return "Pair this Mac again…"
        case .signInNoticeRevoked: return "IT signed this Mac out of Scenery. Pair it again to keep syncing."
        case .statusDeviceRevoked: return "Signed out by IT"
        case .syncRefusedByCheck: return "Scenery's security check refused it, so it was not synced."
        case .holdFixChoose: return "Choose the copy to keep."
        case .holdFixSecret: return "Remove the secret from the skill, then refresh."
        case .holdFixLink: return "Replace the link with the file itself, then refresh."
        case .holdFixSuspicious: return "Open the check's findings below."
        case .holdFixRename: return "Rename one of the skills, then refresh."
        case .holdFixPermissions: return "Check the folder's permissions, then refresh."
        case .holdFixAskIT: return "Ask IT about this skill in the portal."
        case .menuBarLabel: return "Scenery"
        case .menuBarLabelAttention: return "Scenery, needs your attention"
        case .menuBarNeedsYouCount: return "Action needed: %d"
        case .menuBarNothingNeedsYou: return "No action needed"
        case .menuBarSynced: return "Synced %@"
        case .menuBarNotSyncedYet: return "Not synced yet"
        case .menuBarSignInAgain: return "Sign in again to keep syncing"
        case .menuBarSignInAction: return "Sign in again…"
        case .menuBarRunnerNotRunning: return "The runner isn't running"
        case .menuBarSyncing: return "Syncing…"
        case .menuBarSyncNow: return "Sync now"
        case .menuBarOpenScenery: return "Open Scenery"
        case .attentionNeedsChoiceTeams:
            return "Needs your choice (its copies differ, so open it and choose the one to keep):"
        case .syncStateUnavailable: return "Scenery couldn't read the runner's state. Refresh to try again."
        case .signInNoticeUnreadable: return "Scenery can't read its sign-in on this Mac. Sign in again to keep syncing."
        case .signInNoticeLocked: return "The Mac's keychain is locked. Sync resumes when it is unlocked."
        case .signInNoticeEnded: return "Scenery was signed out on this Mac. Sign in again to keep syncing."
        case .statusSignInUnavailable: return "Sign-in can't be read"
        case .statusKeychainLocked: return "The Mac's keychain is locked"
        case .attentionMore: return "and %d more on the Skills page"
        case .sidebarSettings: return "Settings"
        case .menuSettings: return "Settings\u{2026}"
        case .settingsSetupTitle: return "Your setup"
        case .settingsBackupIntro: return "Originals are backed up in"
        case .settingsRestoreNote: return "Puts every skill and plugin back where it was"
        case .settingsTeamsTitle: return "Scenery for Teams"
        case .settingsThisMacTitle: return "This Mac"
        case .settingsDemoRow: return "Demo"
        case .settingsDemoBody: return "A walkthrough of Teams for your company"
        case .settingsReportTitle: return "Report"
        case .settingsReportBody: return "One page of what the basic check found on this Mac"
        case .settingsAboutTitle: return "About"
        case .settingsAppVersion: return "App version"
        case .settingsPaneGeneral: return "General"
        case .settingsPaneAccount: return "Account"
        case .settingsYourTeamTitle: return "Your team"
        case .settingsConnectRow: return "Connect to your team"
        case .settingsConnectBody: return "Sync across your team, IT review, a gateway for MCP servers and runner controls"
        case .connectButton: return "Connect\u{2026}"
        case .accountSignInEnded: return "Sign-in ended"
        case .accountRowOrganization: return "Organization"
        case .accountRowPortal: return "Portal"
        case .accountSignOutTitle: return "Sign out of Scenery on this Mac"
        case .accountSignOutBody: return "Your skills stay where they are"
        case .runnerChecksTitle: return "Checks"
        case .runnerRestartRow: return "Restart the runner"
        case .runnerRestartBody: return "Takes a few seconds"
        case .runnerRunAgain: return "Run again"
        case .runnerMoreWarningOne: return "1 more warning"
        case .runnerMoreWarningMany: return "%d more warnings"
        case .runnerPassedOne: return "1 check passed"
        case .runnerPassedMany: return "%d checks passed"
        case .runnerChecksJoin: return "%@ and %@"
        case .runnerNoticeNotSignedIn: return "Scenery is not signed in on this Mac. Sign in to keep syncing."
        case .runnerNoticeStopped: return "The Scenery runner is not running on this Mac, so syncing is paused."
        case .openRunnerSettings: return "Open Runner settings"
        case .openAccountSettings: return "Open Account settings"
        case .restoreRunning: return "Putting everything back\u{2026}"
        case .runnerShowAll: return "Show all"
        case .runnerShowFewer: return "Show fewer"
        case .teamsLockHelp: return "A Scenery Teams and Enterprise feature. Contact us for details."
        case .detailSceneryLabel: return "Scenery"
        case .detailHeadBlocked: return "Blocked by your company"
        case .detailHeadDuplicate: return "Duplicate"
        case .detailHeadNotAdded: return "Not added yet"
        case .detailHeadCopiesDiffer: return "Copies differ"
        case .detailBlockedWhere: return "It is not in your AI clients."
        case .detailTeamsFeatureNote: return "The free app lists MCP servers but does not manage them."
        case .detailSectionDetails: return "Details"
        case .detailMcpServers: return "MCP servers"
        case .detailShowInFinderFor: return "Show the %@ copy in Finder"
        case .detailActionsLabel: return "Actions"
        case .findingSeverityHigh: return "High"
        case .findingSeverityOther: return "Finding"
        case .catalogStateUpdate: return "Update available"
        case .detailNoteManaged: return "Scenery manages this skill. The original is backed up."
        case .detailNoteNeedsChoice: return "Scenery has not taken this over yet. Use Add to Scenery to decide which copy to keep."
        case .cancel: return "Cancel"
        case .conflictTitle: return "These copies of %@ differ. Choose the one to keep. The other is backed up, not merged."
        case .conflictKeep: return "Keep this one"
        case .conflictInUse: return "%@, in use now"
        case .conflictKept: return "Kept the %@ copy of %@. The other copy is in the backups."
        case .conflictKeptMany: return "Kept the %@ copy of %@. The other copies are in the backups."
        case .noticeProtected: return "Built in. Scenery leaves it alone."
        case .noticePaidOnly: return "MCP servers are a Scenery for teams feature. Nothing was changed."
        case .noticeUnsupported: return "Scenery can't change this item here yet. Nothing was changed."
        case .noticeNotFound: return "This item is no longer there. The list is updated."
        case .noticeUnknownOutcome: return "The helper returned a result this app does not know. Update Scenery."
        case .noticeExit1: return "Something went wrong. Nothing more was changed."
        case .noticeChanged:
            return "Something changed since the scan, so it was left alone. The list is updated; check it and try again."
        case .noticeFullRunner:
            return "Scenery already looks after this Mac through sync. See Status."
        case .noticeConflictAgain:
            return "%@ still could not be managed. Scenery did not change anything. Refresh and try again."
        case .summaryDoneOne: return "Done: 1 item."
        case .summaryDoneMany: return "Done: %d items."
        case .summaryConflict: return "Not managed yet: copies of %@ differ"
        case .dismiss: return "Dismiss"
        case .actionNoFile: return "The saved scan is missing, so nothing was changed. Refresh and try again."
        case .actionNoFileSave: return "Scenery could not save the scan to its folder, so nothing was changed. Refresh and try again."

        case .manage: return "Add to Scenery"
        case .enable: return "Turn on"
        case .remove: return "Remove"
        case .details: return "Details"
        case .shareWithTeam: return "Share with your team"
        case .removeConfirmOne:
            return "It disappears from every AI client. It goes to the Archive, where you can add it back."
        case .removeConfirmMany:
            return "They disappear from every AI client. They go to the Archive, where you can add them back."
        case .removeConfirmMarketOne:
            return "It disappears from every AI client. You can install it again from the Marketplace."
        case .removeConfirmMarketMany:
            return "They disappear from every AI client. You can install them again from the Marketplace."
        case .removeConfirmMixedMany:
            return "They disappear from every AI client. Skills you added go to the Archive. Tools from the Marketplace can be installed again from there."
        case .removeTitleOne: return "Remove %@?"
        case .removeTitleMany: return "Remove %d tools?"
        case .removeTitleOneTeams: return "Remove %@ from this Mac?"
        case .removeTitleManyTeams: return "Remove %d tools from this Mac?"
        case .removeEllipsis: return "Remove\u{2026}"
        case .undo: return "Undo"
        case .removedState: return "Removed"
        case .statusInstalledWord: return "Installed"
        case .statusLocalWord: return "Local"
        case .statusSyncingWord: return "Syncing"
        case .statusWaitingForITWord: return "Waiting for IT"
        case .statusHeldWord: return "Held"
        case .statusRejectedWord: return "Rejected"
        case .factThisMac: return "This Mac"
        case .factWhere: return "Where"
        case .factPath: return "Path"
        case .factScanned: return "Scanned"
        case .factStatus: return "Status"
        case .factOriginal: return "Original"
        case .factBackedUp: return "Backed up"
        case .factCheck: return "Check"
        case .factRemove: return "Remove"
        case .factWhy: return "Why"
        case .factCopies: return "Copies"
        case .factResult: return "Result"
        case .factRevokedBy: return "Revoked by"
        case .factWasIn: return "Was in"
        case .factYourCompany: return "Your company"
        case .detailFindingsOne: return "1 finding"
        case .detailFindingsMany: return "%d findings"
        case .detailHowToFixColon: return "How to fix:"
        case .detailCheckNote: return "The basic check looks for dangerous commands and data sent off this Mac. It can miss things. After you fix the file, Refresh checks it again."
        case .detailHeldTitle: return "Why it's held"
        case .detailHeldCopiesDiffer: return "Two copies of this skill differ, so Scenery uses neither until you choose one. The other copy moves to your backups."
        case .detailWhatHappened: return "What happened"
        case .detailRevokedLine: return "Your company revoked this %@. It was removed from your AI clients."
        case .detailCopiesTitle: return "Copies"
        case .detailMoreActions: return "More actions"
        case .statusRevokedWord: return "Revoked"
        case .statusTurnedOffWord: return "Turned off"
        case .statusListedOnlyWord: return "Listed only"
        case .statusNotAddedWord: return "Not added"
        case .wherePlaces: return "%d places"
        case .subtitleToolOne: return "1 tool"
        case .subtitleToolMany: return "%d tools"
        case .subtitleScanned: return "%@, scanned %@"
        case .subtitleSynced: return "%@, synced %@"
        case .subtitleWaitOne: return "1 tool waits on you"
        case .subtitleWaitMany: return "%d tools wait on you"
        case .subtitleWaitNone: return "Nothing waits on you"
        case .agoJustNow: return "just now"
        case .subtitleCatalog: return "%@, commit %@, downloaded %@"
        case .removedStateHelp: return "Removed from every AI client on this Mac. Undo adds it back from the Archive."
        case .removeNamed: return "Remove %@"
        case .undoRemoveNamed: return "Undo removing %@"
        case .manageEllipsis: return "Add to Scenery\u{2026}"
        case .turnOnEllipsis: return "Turn on\u{2026}"
        case .removeDuplicateEllipsis: return "Remove duplicate\u{2026}"
        case .catalogUpdateEllipsis: return "Update\u{2026}"
        case .catalogUninstallEllipsis: return "Uninstall\u{2026}"
        case .catalogInstallManyAsk: return "Install (%d)\u{2026}"
        case .manageConfirmTitle: return "Add %@ to Scenery?"
        case .manageConfirmBody:
            return "Scenery moves %@ to its shared skills folder and links it into Claude Code. The original is backed up first. The app cannot undo this for one tool: only Restore original setup in Settings puts it back, and that puts back every tool on this Mac."
        case .manageConfirmTitleMany: return "Add %d tools to Scenery?"
        case .manageConfirmBodyMany:
            return "Scenery moves them to its shared skills folder and links them into Claude Code. The originals are backed up first. The app cannot undo this for single tools: only Restore original setup in Settings puts them back, and that puts back every tool on this Mac."
        case .turnOnConfirmTitle: return "Turn on %@?"
        case .turnOnConfirmBody:
            return "%@ goes back into your AI clients on this Mac. The app has no Turn off, so it stays on until you remove it."
        case .turnOnConfirmTitleMany: return "Turn on %d tools?"
        case .turnOnConfirmBodyMany:
            return "They go back into your AI clients on this Mac. The app has no Turn off, so they stay on until you remove them."
        case .removeDuplicateConfirmTitle: return "Remove the duplicate of %@?"
        case .removeDuplicateConfirmBody:
            return "Scenery keeps your published copy and takes the copy at %@ out of your AI clients. That copy goes to Scenery's backups. Only Restore original setup in Settings brings it back, and that undoes Scenery on this whole Mac."
        case .removeDuplicateConfirmBodyMany:
            return "Scenery keeps your published copy and takes the other %d copies out of your AI clients. They go to Scenery's backups. Only Restore original setup in Settings brings them back, and that undoes Scenery on this whole Mac."
        case .uninstallConfirmTitle: return "Uninstall %@?"
        case .uninstallConfirmBody:
            return "Scenery removes %@ from every AI client on this Mac. Only Install in the Marketplace brings it back, as the version the repository has then. If you changed it, your changes are kept in the Archive."
        case .updateConfirmTitle: return "Update %@?"
        case .updateConfirmBody:
            return "Scenery replaces the installed copy of %@ with the version from %@. The app cannot go back to the copy you have now. If you changed it, your changes are kept in a backup folder."
        case .updateConfirmTitleMany: return "Update %d skills?"
        case .updateConfirmBodyMany:
            return "Scenery replaces the installed copies with the versions from the repository. The app cannot go back to the copies you have now. Changes you made are kept in a backup folder."
        case .updateConfirmTitleMixed: return "Install %d and update %d skills?"
        case .addBackConfirmTitle: return "Add %@ back to this Mac?"
        case .addBackConfirmBody:
            return "Scenery puts %@ back in your AI clients, and the runner adds it to your skills in the Scenery portal. The app cannot put it back in the Archive: if you remove it later, it stays in the portal."
        case .undoInstallNamed: return "Undo installing %@"
        case .undoInstallHelp: return "Installed just now. Undo uninstalls it."
        case .addedBackState: return "Added back"
        case .addedBackStateHelp: return "Added back to this Mac. Undo removes it again, to the Archive."
        case .undoAddBackNamed: return "Undo adding %@ back"
        case .settingsWindowTitle: return "Scenery Settings"
        case .settingsBackupsLabel: return "Backups"
        case .settingsRestoreLabel: return "Original setup"
        case .windowTitleWelcome: return "Welcome"
        case .windowTitleStatus: return "Status"
        case .windowTitleEnable: return "Connect to your team"
        case .windowTitleRestore: return "Restore original setup"
        case .toolbarRefreshLabel: return "Refresh"
        case .toolbarRepositoryMenu: return "Repository actions"
        case .statusAccountLabel: return "Account"
        case .statusManagedLabel: return "Managed"
        case .statusBackupsLabel: return "Backups"
        case .statusManagedCounts: return "%@ · %@ · %@"
        case .catalogFindingCritical: return "Failed the basic check (critical)"
        case .catalogFindingWarning: return "Failed the basic check"
        case .removeConfirmButton: return "Remove"
        case .removeConfirmOneTeams:
            return "It disappears from every AI client here. You can add it again from the Scenery portal."
        case .removeConfirmPluginNamed: return "The skills and MCP servers that came with it (%@) are removed too."
        case .removeConfirmPluginCount: return "The %d skills and MCP servers that came with it are removed too."
        case .removeConfirmManyTeams:
            return "They disappear from every AI client here. You can add them again from the Scenery portal."
        case .removedOne: return "Removed %@. It is in the Archive."
        case .removedMany: return "Removed %d tools. They are in the Archive."
        case .removedMarketOne: return "Removed %@. You can install it again from the Marketplace."
        case .removedMarketMany: return "Removed %d tools. You can install them again from the Marketplace."
        case .removedMixedMany: return "Removed %d tools. Skills you added are in the Archive. Tools from the Marketplace can be installed again from there."
        case .removedTeamsOne: return "Removed %@. You can add it again from the Scenery portal."
        case .removedTeamsMany: return "Removed %d tools. You can add them again from the Scenery portal."
        case .requestDemo: return "Request a demo\u{2026}"
        case .enableSync: return "Connect to your team"
        case .close: return "Close"

        case .getReport: return "Get the report\u{2026}"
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

        case .restoreButton: return "Restore original setup\u{2026}"
        case .restoreConfirmTitle: return "Restore original setup?"
        case .restoreConfirmBody:
            return "Every skill and plugin Scenery looks after goes back to where it was, with your latest edits. Scenery removes its own data folder on this Mac when nothing in it needs keeping. The report says what happened."
        case .restoreConfirmButton: return "Restore"
        case .restoreRefused: return "Scenery looks after this Mac through sync. Use Restore original setup in Settings."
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
        case .restoreBackToResults: return "Close"
        case .restoreDone: return "Done"

        case .enableStep1: return "Sign in"
        case .enableLine1: return "Your browser opens so you can sign in to Scenery."
        case .enableStep2: return "Back up"
        case .enableLine2: return "The originals on this Mac are backed up before anything is managed."
        case .enableStep3: return "Sync"
        case .enableLine3: return "Scenery then manages the AI tools counted above."
        case .enableStep4: return "Undo any time"
        case .enableLine4: return "Restore original setup puts everything back and stops Scenery."
        case .enableForTeams: return "For people whose company already uses Scenery."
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
        case .statusManaging: return "Managed by Scenery: %@ · %@ · %@"
        case .statusRunnerOutdated:
            return "The Scenery runner on this Mac is older than this app. Update it before using this app to change your AI tools."
        case .statusRunnerVersionUnknown:
            return "The Scenery runner on this Mac has not reported its version: it is older than this app, or it has not started yet. Update it or start it before using this app to change your AI tools."
        case .statusBackups: return "Backups: %@"
        case .statusInstalled: return "Scenery is set up on this Mac."
        case .statusInstalledBrew: return "Scenery is set up on this Mac (installed with Homebrew)."
        case .statusInstalledPkg: return "Scenery is set up on this Mac (installed with the Scenery installer)."
        case .statusRestoreConfirmBody:
            return "Scenery stops and puts back the original setup of the AI tools it looks after. Its data folder may stay on this Mac. What the runner reports is shown when it finishes."
        case .statusExitCode: return "Exit code %d"
        case .enableRecordFailed:
            return "Scenery could not save its progress in its own folder, so nothing was changed. Try again."
        case .enableLeftoverRemoved:
            return "An earlier sign-in to Scenery did not finish. Scenery removed the background agent it had set up. Your skills, plugins and AI client settings were not changed."
        case .enableLeftoverNothing:
            return "An earlier sign-in to Scenery did not finish. Its background agent was no longer on this Mac, so nothing needed removing."
        case .signedOutElsewhereRemoved:
            return "Scenery was signed out on this Mac, so the background runner this app installed was removed."
        case .signedOutElsewhereNothing:
            return "Scenery was signed out on this Mac."
        case .enableSignInFailedNothing:
            return "Sign-in didn't finish. Scenery's background agent was no longer on this Mac, so nothing needed removing. Your skills, plugins and AI client settings were not changed."
        case .enableLeftoverNotRemoved:
            return "An earlier sign-in to Scenery did not finish, and Scenery could not remove the background agent it had set up. It will try again next time you open Scenery."
        case .checkingThisMac: return "Checking this Mac…"
        case .statusManagedByIT: return "IT controls Scenery on this Mac. To remove it, ask IT."
        case .registryNotice: return "Uses %@"
        case .statusRestoreFailed:
            return "Restore original setup did not finish. The list is updated."
        case .uninstallTitleDone: return "Scenery was removed from this Mac"
        case .uninstallNotFinished: return "Some of your setup may not be back yet. You can try again from Scenery on this Mac."
        case .uninstallRestored: return "%d items were put back the way they were before Scenery."
        case .uninstallRestoredOne: return "1 item was put back the way it was before Scenery."
        case .uninstallClients: return "Scenery was taken out of %d AI apps."
        case .uninstallClientsOne: return "Scenery was taken out of 1 AI app."
        case .uninstallServiceRemoved: return "Scenery's background service was stopped and removed."
        case .uninstallOwnKept: return "%d of your own tools stayed where they are."
        case .uninstallOwnKeptOne: return "1 of your own tools stayed where it is."
        case .uninstallRestartApps: return "Restart your AI apps to see the change."
        case .uninstallItemFailed: return "%@ could not be put back."
        case .uninstallItemFailedWhy: return "%@ could not be put back: %@"
        case .uninstallKeptBoth: return "Both versions of %@ were kept: the original at %@ and your edited copy at %@."
        case .uninstallKeptYours: return "Your current version of %@ was kept at %@. The original is saved at %@."
        case .uninstallBackupsKept: return "Your backups were kept at %@."
        case .uninstallWarnings: return "%d things need a check by hand. Open the report to see them."
        case .uninstallWarningOne: return "1 thing needs a check by hand. Open the report to see it."
        case .uninstallShowDetails: return "Show details"
        case .uninstallHideDetails: return "Hide details"
        case .uninstallSetAsideIntro: return "Scenery kept its own copy of these, because the original place now holds something else:"
        case .uninstallOpenReport: return "Show report in Finder"

        case .sidebarMarketplace: return "Marketplace"
        case .addRepository: return "Add repository…"
        case .addRepositoryTitle: return "Add a repository"
        case .addRepositoryHint: return "Only public GitHub repositories work in the free version."
        case .addRepositoryPlaceholder: return "owner/repo or https://github.com/owner/repo"
        case .addRepositoryButton: return "Add"
        case .addRepositoryProgress: return "Downloading %@…"
        case .refreshRepository: return "Refresh Repository"
        case .viewOnGitHub: return "View on GitHub"
        case .removeRepository: return "Remove Repository"
        case .removeRepositoryTitle: return "Remove %@?"
        case .removeRepositoryBody:
            return "Scenery forgets this repository and its downloaded copy. Skills you installed from it stay installed."
        case .catalogInstall: return "Install"
        case .catalogInstalled: return "Installed"
        case .catalogUpdate: return "Update"
        case .catalogNotSupported: return "Not supported"
        case .catalogNameTaken: return "Name in use"
        case .catalogInstallMany: return "Install (%d)"
        case .catalogKindSkill: return "Skill"
        case .catalogKindPlugin: return "Plugin"
        case .catalogFetchedAt: return "Downloaded %@"
        case .catalogInstallsToSkill: return "Every client that reads the shared skills folder, and Claude Code."
        case .catalogPluginLater: return "Installing a whole plugin comes later. Install its skills one by one."
        case .catalogContains: return "Contains"
        case .catalogMcpListed: return "MCP servers in this plugin"
        case .catalogUpdateHint: return "New versions show after Refresh Repository."
        case .catalogTruncated: return "This repository lists more than Scenery shows (%d skills found)."
        case .catalogUninstall: return "Uninstall"
        case .catalogEmpty: return "This repository has no skills or plugins Scenery can list."
        case .catalogNameTakenNote: return "A skill with this name is already on this Mac. Scenery leaves it as it is."
        case .catalogReasonInvalidName: return "Its folder name cannot be used as a skill name."
        case .catalogReasonSymlink: return "It contains a link to another file, which Scenery does not install."
        case .catalogReasonExternal: return "It lives in another repository."
        case .catalogReasonUnsupported: return "Its source type is not supported."
        case .catalogReasonMissing: return "Its folder is missing from the repository."
        case .catalogReasonRootTooLarge: return "It is the whole repository, which is too large to install as one skill."
        case .catalogReasonRootInPlugin: return "It is the root of a plugin repository. Install the plugin's skills instead."
        case .catalogReasonGeneric: return "Scenery cannot install this yet."
        case .catalogCountCommands: return "Commands"
        case .catalogCountAgents: return "Agents"
        case .catalogCountSkills: return "Skills"
        case .catalogCountHooks: return "Hooks"
        case .catalogCountMcp: return "MCP servers"
        case .installFindingsTitleOne: return "Install %@ anyway?"
        case .installFindingsTitleMany: return "Install %d tools anyway?"
        case .installFindingsBody:
            return "The basic check found this. It can miss things, and a finding is not proof of harm."
        case .installAnyway: return "Install anyway"
        case .catalogContentsOnly: return "Contents only"
        case .planColumnClient: return "Client and what it gets"
        case .planColumnChanges: return "What changes"
        case .catalogCheckNote: return "The basic check looks for dangerous commands and data sent off this Mac. It can miss things."
        case .catalogInstallNamed: return "Install %@"
        case .catalogUpdateNamed: return "Update %@"
        case .catalogKindInPlugin: return "Skill in %@"
        case .catalogOwnerLabel: return "Owner"
        case .catalogRepositoryLabel: return "Repository"
        case .catalogCommitLabel: return "Commit"
        case .planAbsentLine: return "Not on this Mac: %@"
        case .catalogInstallsToLabel: return "Installs to"
        case .catalogSourceLabel: return "Source"
        case .catalogPluginSkills: return "Skills in this plugin"
        case .catalogPluginsLeftOut: return "Plugins left out: %d. A plugin installs from its own page."
        case .addRepositoryField: return "Repository"
        case .removeRepositoryMenu: return "Remove Repository…"
        case .catalogMcpShort: return "MCP"
        case .catalogSkillsShort: return "Skills"
        case .catalogNotInstalled: return "Not installed"
        case .catalogEmptyHint: return "Refresh Repository downloads the latest copy."
        case .detailInstalledFrom: return "Installed from %@ (%@)"
        case .suggestedRepositories: return "Suggested"
        case .suggestedAnthropicSkills: return "Anthropic's example skills"
        case .suggestedMattPocockSkills: return "Matt Pocock's skills for everyday engineering"
        case .suggestedVercelAgentSkills: return "Vercel's agent skills"
        case .suggestedAddLabel: return "Add %@"

        case .pluginCardTitle: return "What each client gets"
        case .pluginInstall: return "Install"
        case .planEverything: return "Everything"
        case .planSkillsOnly: return "Skills only for now"
        case .planNothingYet: return "Nothing yet"
        case .planNotOnThisMac: return "Not on this Mac"
        case .planInstalled: return "Installed"
        case .partNotYet: return "%@: not yet in this client"
        case .partInstalledAlone: return "%@: you already have this skill; Scenery leaves it as it is"
        case .partNoClientSupport: return "%@: this client has no such feature"
        case .partSkippedOther: return "%@: not installed in this client"
        case .partDelivered: return "%@ %@: %@"
        case .partKindCommand: return "Command"
        case .partKindAgent: return "Agent"
        case .partNameTaken: return "%@: a file with this name is already there; Scenery leaves it as it is"
        case .partInvalidName: return "%@: its name does not fit this client"
        case .partNoMappedTools: return "%@: none of its tools exist in this client, so it is not added"
        case .partUnreadable: return "%@: could not be read"
        case .partGeminiSyntax: return "%@: it contains text Gemini CLI would run or read as a file, so it is not added"
        case .partConfigMcp: return "MCP server %@: %@"
        case .partConfigHook: return "Hook %@: %@"
        case .partConfigUnusable: return "%@: Scenery cannot change %@ without rewriting it, so it is not added"
        case .partClientSettings: return "%@: your settings for this client keep it from running, so it is not added"
        case .partVariables: return "%@: it uses settings this client cannot fill in, so it is not added"
        case .partNoHookFile: return "Hooks: the plugin has no hook file for this client"
        case .partNotForThisClient: return "%@: the plugin leaves it out for this client"
        case .partRelativePath: return "%@: its command uses a path inside the plugin that this client cannot find"
        case .partConfigNameTaken: return "%@: you already have one with this name; Scenery leaves it as it is"
        case .lossHookMatcher: return "It never runs for these tools, which this client does not have: %@"
        case .planCodexHookReview: return "Codex asks you to review new hooks before they run"
        case .lossSlashName: return "Run it as %@"
        case .lossToolLimits: return "Its tool limits are not kept"
        case .lossModel: return "Its model choice is not kept"
        case .lossArguments: return "Text typed after its name is not passed in"
        case .lossArgumentsPositional: return "Numbered arguments ($1, $2…) are not passed in"
        case .lossArgumentsLeftAsText: return "Text typed after its name: this client does not document it, so it is left as text"
        case .lossShellLines: return "Shell lines are left as text"
        case .lossFileRefs: return "@file references are left as text"
        case .lossClaudeVariables: return "Claude Code variables are left as text: %@"
        case .lossPluginRootSpace: return "A shell line uses the plugin folder, whose path has a space"
        case .lossToolList: return "Its tool list is not kept: %@"
        case .lossToolsDropped: return "Tools this client does not have were dropped: %@"
        case .lossToolPatterns: return "Tool limits are not kept"
        case .lossToolPatternsDetail: return "Tool limits are not kept: %@"
        case .lossToolBanNotEnforced: return "A ban is not enforced: %@"
        case .lossToolSharedWithBan: return "Removed with a banned tool it shares: %@"
        case .lossToolEntryUnreadable: return "A tool entry could not be read"
        case .lossSlashNameBare: return "It is run under a different name"
        case .partWithNote: return "%@ (%@)"
        case .partsShowAllFor: return "Show all %d parts for %@"
        case .lossOtherSettings: return "Settings this client has no place for: %@"
        case .lossGeminiSyntax: return "Text that means something special in Gemini CLI is left as it is: %@"
        case .lossUnknown: return "Something is not carried over: %@"
        case .toolListReadOnly: return "it runs read-only"
        case .toolListNoShell: return "it runs without the shell"
        case .toolListEveryTool: return "it can use every tool"
        case .toolListBanUnreadable: return "a tool ban could not be read"
        case .partsShowAll: return "Show all %d"
        case .partsShowFewer: return "Show fewer"
        case .partsShowFewerFor: return "Show fewer parts for %@"
        case .lossSettingsLoose: return "Its settings were written in a way that had to be read loosely; check them"
        case .lossSettingsUnreadable: return "Its settings could not be read and were left out"
        case .lossSharedSkillVisible: return "Other clients that read the shared skills folder will also list it as a skill"
        case .lossShellRuns: return "Its shell lines run in this client after it asks, whatever tool limits it had"
        case .toolListBuiltInOnly: return "it can use only this client's built-in tools"
        case .partDeliveredTitle: return "%@ %@"
        case .partKindSkill: return "Skill"
        case .partKindHook: return "Hook"
        case .partKindMcpServer: return "MCP server"
        case .partKindLsp: return "Language server"
        case .partKindOther: return "Part"
        case .pluginPartKindOther: return "Other parts"
        case .pluginResultPartialUpdated: return "Updated; some parts were not added"
        case .planFinishAddsParts: return "Finish install adds its commands and agents afterwards."
        case .pluginTurnOnNote: return "Turn it on to update."
        case .catalogEnableToUpdateNote: return "Turn it on from the installed list to update."
        case .partUnconfirmed: return "Skills: this client reading the shared skills folder is not yet confirmed"
        case .planRunsHooks: return "Runs hooks on %d events"
        case .planRunsOneHook: return "Runs hooks on 1 event"
        case .planStartsMcp: return "Starts %d MCP servers"
        case .planStartsOneMcp: return "Starts 1 MCP server"
        case .planMcpCommand: return "%@: %@"
        case .planBlockedFallback: return "Not installed in this client"
        case .pluginResultFailed: return "Failed: %@"
        case .pluginResultPartial: return "Installed; some parts were not added"
        case .pluginResultInstalled: return "Installed"
        case .pluginFinishInstall: return "Finish install"
        case .pluginUpdate: return "Update"
        case .pluginClientOff: return "Off"
        case .pluginPartsCommands: return "Commands"
        case .pluginPartsAgents: return "Agents"
        case .pluginPartsHooks: return "Hooks"
        case .pluginPartsMcp: return "MCP servers"
        case .pluginPartKindSkills: return "Skills"
        case .pluginPartKindCommands: return "Commands"
        case .pluginPartKindAgents: return "Agents"
        case .pluginPartKindHooks: return "Hooks"
        case .pluginPartKindMcp: return "MCP servers"
        case .pluginResultUpToDate: return "Already installed"
        case .pluginResultOff: return "Turned off"
        case .pluginResultOn: return "Turned on"
        case .pluginResultRemoved: return "Removed"
        case .planHookRuns: return "%@ runs: %@"
        case .planStartsLsp: return "Starts %d language servers"
        case .planStartsOneLsp: return "Starts 1 language server"
        case .planLspCommand: return "%@: %@"
        case .planAlsoRuns: return "Also runs"
        case .alsoFrontmatterHook: return "Hook written in %@"
        case .alsoBin: return "Program added to the command line: %@"
        case .alsoMonitor: return "Background monitor %@"
        case .alsoWorkflow: return "Workflow script %@"
        case .alsoOutputStyle: return "Output style %@"
        case .alsoHookModule: return "Hook module %@"
        case .alsoMcpBundle: return "Packaged MCP server %@"
        case .planNotPartOfUpdate: return "Not part of this update. Finish install adds it afterwards."
        case .planGetsNewVersion: return "Gets the new version"
        case .pluginResultFailedNoReason: return "Failed"
        case .catalogCountLsp: return "Language servers"
        case .pluginPartsLsp: return "Language servers"
        case .catalogPartOfNote: return "This skill is installed with the plugin %@. Update or remove it there."
        case .catalogOpenPlugin: return "Open %@"
        case .pluginPlanStale: return "The repository changed while this was being read. Refresh it, then try again."
        case .pluginCardIntro: return "Installs to every AI client on this Mac"
        case .pluginUpdateTitle: return "Update in every client"
        case .pluginUpdateIntro: return "Update changes what each client has. This is what each one gets after the update, and what it will run."
        case .pluginFinishTitle: return "Finish install"
        case .pluginFinishIntro: return "Adds this plugin to the AI clients on this Mac that do not have it yet. The others stay as they are."
        case .pluginInstalledTitle: return "Your AI clients"
        case .pluginPlanLoadingLabel: return "Reading what each client would get"
        case .pluginResultsTitle: return "What happened in each client"
        case .pluginNothingDeliverable: return "Nothing in this plugin can be installed in an AI client on this Mac yet."
        case .clientClaudeCode: return "Claude Code"
        case .clientCodex: return "Codex"
        case .clientCursor: return "Cursor"
        case .clientGeminiCli: return "Gemini CLI"
        case .clientAntigravity: return "Antigravity"
        case .clientVsCode: return "VS Code"
        case .clientWindsurf: return "Windsurf"
        case .clientPi: return "pi"
        case .clientOther: return "Another client"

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
        case .settingsRunnerTitle: return "Runner"
        case .settingsScannerVersion: return "Scanner version"
        case .runnerRowState: return "Status"
        case .runnerStateRunning: return "Running"
        case .runnerStateStopped: return "Stopped"
        case .runnerRowAccount: return "Account"
        case .runnerRowServer: return "Server"
        case .runnerRowLastSync: return "Last sync"
        case .runnerLastSyncNever: return "Not yet"
        case .runnerRowVersion: return "Version"
        case .runnerVersionUnknown: return "Not known"
        case .runnerRowInstalledBy: return "Installed by"
        case .runnerInstalledApp: return "This app"
        case .runnerInstalledPkg: return "Your IT department"
        case .runnerInstalledBrew: return "Homebrew"
        case .runnerInstalledCommand: return "The scenery command"
        case .runnerRowToolErrors: return "Tools with errors"
        case .runnerDetailsUnknown: return "Scenery could not read the runner's details. Try Refresh."
        case .runnerBrewRestartHint: return "Homebrew runs the runner on this Mac. To restart it, run:"
        case .runnerBrewRestartCommand: return "brew services restart scenery"
        case .runnerRunCheck: return "Run a check"
        case .runnerRestart: return "Restart runner\u{2026}"
        case .runnerSignOut: return "Sign out\u{2026}"
        case .runnerRefresh: return "Refresh"
        case .runnerCopyForSupport: return "Copy for support"
        case .runnerCopied: return "Copied"
        case .runnerRefreshing: return "Reading the runner's status…"
        case .runnerChecking: return "Running the check…"
        case .runnerRestarting: return "Restarting the runner…"
        case .runnerSigningOut: return "Signing out…"
        case .runnerCheckOk: return "Pass"
        case .runnerCheckWarn: return "Warning"
        case .runnerCheckFail: return "Failed"
        case .checkDaemonRunning: return "Runner running"
        case .checkServiceInstalled: return "Starts when you log in"
        case .checkSignedIn: return "Signed in"
        case .checkDeviceActive: return "This Mac is allowed"
        case .checkServerReachable: return "Scenery server reachable"
        case .checkScanService: return "Security scan service reachable"
        case .checkLiveUpdates: return "Live updates from your organization"
        case .checkLastSync: return "Synced recently"
        case .checkToolsInSync: return "Organization tools installed"
        case .checkSkillsHeld: return "Skills held back"
        case .checkAutoManage: return "Skills looked after automatically"
        case .checkUploadQueue: return "Activity uploads"
        case .checkSignInHelper: return "Sign-in helper"
        case .checkVersionMatch: return "Runner matches this app"
        case .checkClaudeCodePort: return "Claude Code sign-in port free"
        case .checkClaudeCodeConfig: return "Claude Code settings private"
        case .checkStateDb: return "Local database"
        case .checkRestoreBackups: return "Backups of your originals"
        case .restartConfirmTitle: return "Restart the runner?"
        case .restartConfirmBody: return "Sync pauses for a few seconds while the runner starts again."
        case .restartConfirmButton: return "Restart"
        case .runnerRestarted: return "The runner was restarted."
        case .runnerRestartNotAnswering: return "The runner was restarted but is not answering yet. Try Refresh in a minute."
        case .runnerRestartFailedPlain: return "The runner could not be restarted."
        case .runnerRestartNotInstalled: return "The runner is not installed on this Mac."
        case .signOutConfirmTitle: return "Sign out of Scenery on this Mac?"
        case .signOutConfirmBody: return "Sync stops on this Mac, the background runner this app installed is removed, and the app goes back to the free version. Your skills, plugins and backups stay exactly where they are."
        case .signOutConfirmButton: return "Sign out"
        case .runnerSignedOut: return "Signed out. Your skills stay where they are."
        case .runnerSignedOutOffline: return "Signed out on this Mac. The session on the server ends when it expires."
        case .runnerSignOutFailed: return "Sign out did not finish: %@"
        case .runnerSignedOutAgentKept: return "Signed out. The runner this app installed could not be removed; Scenery tries again the next time it opens."
        case .runnerSignedOutNotSignedIn: return "This Mac was not signed in."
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
