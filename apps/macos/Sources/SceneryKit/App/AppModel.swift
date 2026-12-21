import Foundation

public struct LeadFlow: Equatable {
    public var form: LeadForm
    public let savesReport: Bool
}

public struct LeadOutcome: Equatable {
    public var reportURL: URL?
    /// The user picked a file but writing it failed.
    public var reportFailed: Bool

    public init(reportURL: URL? = nil, reportFailed: Bool) {
        self.reportURL = reportURL
        self.reportFailed = reportFailed
    }
}

public enum ToolbarTrailing: Equatable { case enableSync }

public enum Route: Equatable { case welcome, results, restoreReport, uninstallOutcome, enableSync }

/// What `scenery uninstall --yes` printed (it has no `--json`).
public struct UninstallOutcome: Equatable {
    public let exitCode: Int32
    public let text: String
}

/// What the window shows and the one runner command that may run at a time.
@MainActor
public final class AppModel: ObservableObject {
    @Published public internal(set) var route: Route = .welcome
    @Published public private(set) var saved: SavedScan? { didSet { followScan(from: oldValue) } }
    @Published public internal(set) var isBusy = false {
        didSet { if isBusy && !oldValue { busyStarts += 1 } }
    }
    /// Counts every start of user work (`isBusy` going true); an automatic rescan drops its result when one
    /// started while it ran.
    private var busyStarts = 0
    /// The last scan is on screen but could not be written to disk.
    @Published public private(set) var saveFailed = false
    @Published public var error: RunnerError?
    /// The report of the last adoption run that changed something (in memory only).
    @Published public private(set) var adoptionReport: AdoptionReport? { didSet { if adoptionReport != nil { stampNotice(.adoptionReport) } } }
    /// The plain line shown while the adoption run works ("Scanning this Mac...").
    @Published public private(set) var progress: String?
    /// Copies the last automatic run could not manage (differing copies and the like): id -> content hash.
    /// Not tried again by the automatic step until their content changes; the user's own Manage still works.
    private var skippedByAuto: [String: String] = [:]
    /// Copies the runner turned down when asked to manage them (a client it does not manage, a
    /// link to elsewhere, protected, paid only): id -> content hash. Not sent again until the
    /// content changes; such a copy offers no Manage and does not pin its row on Manage.
    private var cannotManage: [String: String] = [:]
    /// The last failure came from the adoption run (Retry runs it again); any other failure retries as a scan.
    var errorFromAdoption = false
    /// The sidebar row on the results screen. Not saved; every launch starts on All.
    @Published public var sidebarSelection: SidebarCategory = .all {
        didSet {
            searchText = ""
            pruneSelection()
            // Picking a category always shows the table of it.
            detailItemID = nil
            // ... and leaves the Marketplace.
            marketSourceID = nil
            catalogDetailItemID = nil
            cardCameFromDetailID = nil
            marketSelection = []
            // Removed rows (and every other Undo) belong to the page they appeared on.
            forgetUndo()
        }
    }
    /// What `scenery sync attention` last listed (Teams mode); the menu bar model reads it and hands it here.
    /// `ActionNeeded` turns it (with the blocked tools) into the Action needed list, its count and the menu's number.
    @Published public private(set) var syncAttention: [SyncAttentionItem] = []
    /// Action needed, in both modes: one row per tool that waits for the user.
    public var actionNeededRows: [ActionNeededRow] {
        // Teams mode counts what `sync attention` lists even before the first scan is saved.
        let inventory = saved?.snapshot.inventory ?? Inventory(schema: 1, runnerVersion: "", scannedAt: "", items: [])
        return ActionNeeded.rows(inventory, teamsMode: isTeamsMode, managementAllowed: managementAllowed,
                                 actionsAllowed: rowActionsAllowed, unmanageable: unmanageableIDs,
                                 market: pluginMarketIndex, attention: isTeamsMode ? syncAttention : [],
                                 conflicted: Set(skippedByAuto.keys))
    }
    /// How many tools need the user: the bell's badge, the menu's N and the Action needed page's count.
    public var needsYouCount: Int { actionNeededRows.count }
    /// The toolbar bell and its popover, from the same rows (one count everywhere).
    public var actionNeededBell: ActionNeededBell { ActionNeededBell(actionNeededRows, teamsMode: isTeamsMode) }
    /// When the runner last synced (Teams mode), as `scenery sync attention` reports it; the menu bar model reads it and
    /// hands it here, so the menu's "Synced 2 minutes ago" and the window subtitle share one value. Nil until known.
    @Published public private(set) var lastSync: Date?
    public func setLastSync(_ date: Date?) {
        if date != lastSync { lastSync = date }
    }
    public func setSyncAttention(_ items: [SyncAttentionItem]) {
        if items != syncAttention { syncAttention = items }
    }
    /// The sidebar's kind counts: what each kind row lists, with the tools removed on this page (their rows stay,
    /// "Removed", until Undo or until the user leaves the page).
    public var categoryCounts: [SidebarCategory: Int] {
        guard let inventory = saved?.snapshot.inventory else { return [:] }
        var counts = ResultsSections.categoryCounts(inventory)
        let live = listedToolKeys
        for removed in removedRows where !live.contains(removed.toolKey) {
            counts[.all, default: 0] += 1
            if let category = SidebarCategory.allCases.first(where: { $0 != .all && $0.includes(removed.kind) }) {
                counts[category, default: 0] += 1
            }
        }
        return counts
    }
    /// The counts line: what All tools lists, with the tools removed on this page.
    public var displayCounts: Counts? {
        guard let inventory = saved?.snapshot.inventory else { return nil }
        let base = ResultsSections.displayCounts(inventory)
        let live = listedToolKeys
        let removed = removedRows.filter { !live.contains($0.toolKey) }
        func n(_ kind: ItemKind) -> Int { removed.filter { $0.kind == kind }.count }
        return Counts(skills: base.skills + n(.skill), plugins: base.plugins + n(.plugin),
                      mcpServers: base.mcpServers + n(.mcp), clients: base.clients)
    }
    /// Review finding opened a tool's page: it scrolls to the basic check once. Not saved.
    @Published public var detailScrollsToCheck = false
    /// One button of an Action needed row.
    public func performActionNeeded(_ row: ActionNeededRow) async {
        guard let button = row.button else { return }
        switch button {
        case .details: if let id = row.ids.first { showDetail(id) }
        case .reviewFinding:
            if let id = row.ids.first {
                showDetail(id)
                if detailItemID == id { detailScrollsToCheck = true }
            }
        // Add to Scenery cannot be undone for one tool, so it asks; Choose a copy opens its own sheet.
        case .addToScenery: await requestManage(row.ids)
        // In free mode Add to Scenery opens the sheet when the copies differ; a Teams hold has its own action.
        case .chooseCopy: await perform(isTeamsMode ? .chooseCopy : .manage, on: row.ids)
        case .compare: await perform(.compareCopy, on: row.ids)
        case .openInPortal: await perform(.openInPortal, on: row.ids)
        }
    }
    /// The Settings window is open, and whether it is the key window (a sheet asked for from it shows there).
    /// Set by the shell; never saved.
    @Published public private(set) var settingsWindowOpen = false
    @Published public private(set) var settingsWindowKey = false
    /// Opens the Settings window, or brings it to the front (the shell sets it; tests record it).
    public var onOpenSettings: (@MainActor () -> Void)?
    /// The pane the next Settings opening selects (the sign-in notice's button asks for Account); the window
    /// takes it and clears it. Not saved.
    public var requestedSettingsPane: SettingsPane?
    /// Brings the main window to the front (after a restore asked for from Settings, whose result shows there).
    public var onShowMainWindow: (@MainActor () -> Void)?
    /// The selected rows of the tool table (row ids). Not saved. Cleared after a Remove that ran, pruned to
    /// rows still listed whenever the scan or the sidebar filter changes.
    /// When each result notice last appeared (a counter, bigger is newer): the newest one gets the notices' slot.
    var noticeStamps: [ActionResult: Int] = [:]
    private var noticeClock = 0
    func stampNotice(_ notice: ActionResult) {
        noticeClock += 1
        noticeStamps[notice] = noticeClock
    }
    @Published public var selection: Set<String> = []
    /// The selected rows of the Archive's table (row ids). Not saved; cleared when the page changes.
    @Published public var archiveSelection: Set<String> = []
    /// The toolbar search's text (`AppModel+Search`). Not saved; dropped when the page changes. Narrowing it drops
    /// the selected rows that stop showing.
    @Published var searchText = "" {
        didSet {
            guard searchText != oldValue else { return }
            pruneSelection()
            pruneMarketSelection()
        }
    }
    /// The item whose detail page is open (a page, not a sheet). Not saved.
    @Published public internal(set) var detailItemID: String?
    private var pendingBulkRemove = false
    /// What the last Sync now did when it did not work; nil after a success or Dismiss. Teams mode, in memory.
    @Published public internal(set) var syncNotice: SyncNotice?
    /// Sync now again (the menu bar model owns the call and sets this).
    var syncNowHandler: (@MainActor () -> Void)?
    /// The notice shows only while there is no sign-in notice (that one wins; Sync now is off then).
    public var syncNoticeVisible: Bool { isTeamsMode && syncNotice != nil && signInNotice == nil }
    public func setSyncNotice(_ notice: SyncNotice?) { if notice != syncNotice { syncNotice = notice } }
    public func dismissSyncNotice() { syncNotice = nil }
    /// The notice's Try again.
    public func retrySyncNow() { syncNowHandler?() }
    /// The scan `closeUninstallOutcome` started (tests wait on it).
    var firstScanTask: Task<Void, Never>?
    @Published public internal(set) var lastSummary: ActionSummary? { didSet { if lastSummary != nil { stampNotice(.actionSummary) } } }
    /// Teams mode: what "Use this copy instead" did (the runner's words, the backups, the portal for a catalog skill).
    @Published public internal(set) var useCopyNotice: UseCopyNotice? { didSet { if useCopyNotice != nil { stampNotice(.useCopy) } } }
    /// What the last clean Remove did (the row is gone by then).
    @Published public internal(set) var removeNotice: RemoveNotice? { didSet { if removeNotice != nil { stampNotice(.removed) } } }
    /// Tools removed on this page with a Remove that can be undone (`RemovedRow`): they stay in the list as removed
    /// rows with Undo until the user leaves the page, a whole-Mac restore runs, or the app quits. In memory only.
    @Published public internal(set) var removedRows: [RemovedRow] = []
    /// Catalog items installed on this page with an Install that can be undone (catalog id -> what Undo
    /// uninstalls). Same lifetime as `removedRows`. In memory only.
    @Published public internal(set) var installUndo: [String: InstallUndo] = [:]
    /// Free mode: tools added back from the Archive on this visit; they stay in the Archive list, "Added back",
    /// with Undo. Same lifetime as `removedRows`. In memory only.
    @Published public internal(set) var addedBackRows: [AddedBackRow] = [] { didSet { pruneArchiveSelection() } }
    // MARK: Archive state (logic in AppModel+Archive.swift)

    /// The last `scenery local archive` list; nil until the Archive page is first opened (never read at launch).
    @Published public internal(set) var archive: LocalArchiveReport? { didSet { pruneArchiveSelection() } }
    /// The list is being read.
    @Published public internal(set) var archiveLoading = false
    /// Why the last read of the list failed; nil when it worked.
    @Published public internal(set) var archiveError: RunnerError?
    /// What the last clean Add back did ("Added notes back. ...").
    @Published public internal(set) var addBackNotice: String? { didSet { if addBackNotice != nil { stampNotice(.addedBack) } } }
    /// The read started by opening the Archive page (tests and the snapshot tool wait for it).
    public internal(set) var archiveTask: Task<Void, Never>?
    /// Only the newest read of the list is shown.
    var archiveGeneration = 0
    // MARK: Marketplace state (logic in AppModel+Market.swift)

    /// The last market report: loaded from the app's cache at launch, replaced after every market command.
    @Published public internal(set) var marketReport: MarketReport?
    /// Non-nil: the catalog of that repository is the screen.
    @Published public internal(set) var marketSourceID: String? {
        didSet { if marketSourceID != oldValue { searchText = "" } }
    }
    /// The catalog item whose detail page is open (a page, not a sheet).
    @Published public internal(set) var catalogDetailItemID: String?
    /// The selected catalog rows (item ids): the catalog table's selection, which Tool > Install works on.
    @Published public var marketSelection: Set<String> = []
    /// Plugins in a bulk install that waits on its confirmation (named once it ran).
    var pluginsLeftOut = 0
    /// Non-nil while Add repository downloads ("Downloading owner/repo…").
    @Published public internal(set) var addRepositoryProgress: String?
    /// Why the last add failed, shown inside the Add sheet.
    @Published public internal(set) var addRepositoryError: String?
    /// Stops the running `market add` (Cancel in the Add repository sheet).
    var addRepositoryStop: (() -> Void)?
    var addRepositoryCancelled = false
    /// The open plugin page's plan (what installing would do in each AI client); nil for anything else.
    @Published public internal(set) var pluginPlan: PluginPlan?
    /// Why the plan could not be read, shown on the plugin page; nil when it loaded or none was asked for.
    @Published public internal(set) var pluginPlanError: String?
    /// The plan is being read (a spinner): true from opening a plugin page until it loads or fails.
    @Published public internal(set) var pluginPlanLoading = false
    /// What the user came to the plugin page for (Update, Finish install); nil when they just opened it.
    @Published public internal(set) var pluginCardIntent: PluginCardAction?
    /// Catalog plugin id -> what the last install or update did in each client. In memory only.
    @Published public internal(set) var pluginResults: [String: [ClientResult]] = [:]
    /// Whether the results above came from an Update (a partial one then reads "Updated; ...").
    @Published public internal(set) var pluginResultsAfterUpdate: [String: Bool] = [:]
    var planTask: Task<Void, Never>?
    /// The installed page whose Update or Finish install opened the plugin card open now; Back returns to it.
    var cardCameFromDetailID: String?
    /// What waits for "Install anyway": the ids to install and the ids to update.
    var pendingInstallAnyway: (install: [String], update: [String])?
    let market: MarketClient?
    let marketStore: MarketStore?

    /// The one sheet on screen, and what waits to be shown next.
    public let presentations: PresentationCoordinator
    /// A message for a failed action that is not a runner error.
    @Published public internal(set) var actionMessage: String? { didSet { if actionMessage != nil { stampNotice(.actionSummary) } } }
    /// The report of the last restore, shown on the restore screen.
    @Published public private(set) var restoreReport: RestoreReportModel?
    /// The last restore threw (it may be partly done): the banner says so and retries Restore.
    @Published public internal(set) var restoreInterrupted = false
    /// Presence from the last `scenery local` report (or status, later).
    var lastPresence: Presence? { didSet { pruneSelection() } }
    private var conflictQueue: [ConflictGroup] = []
    /// The group the user just chose a copy for. The runner reporting it as a
    /// conflict again is shown as a notice, never as the same sheet again.
    private var resolvingConflict: ConflictGroup?

    let runner: RunnerClient
    private let scans: ScanStore
    let appState: AppStateStore
    private let leads: LeadSending?
    private let pendingLeads: PendingLeadStore?
    private let reportDestination: ReportDestination?
    private let machineName: () -> String?
    private var retriedPendingLeads = false
    let handover: HandoverClient?
    private let bundleURL: URL
    let home: URL
    let registry: URL
    let appVersion: String
    let enableRecords: EnableRecordStore
    private let fallbackStatus: RunnerStatusSource?
    private let statusTimeout: UInt64
    /// The app's own agent from an unfinished sign-in could not be removed
    /// at launch: free mode carries on and the next launch tries again.
    var leftoverAgent = false { didSet { pruneSelection() } }

    /// One line shown at launch (an unfinished earlier sign-in).
    @Published public internal(set) var launchNotice: String?

    /// The runner's status, read at launch (nil: free mode, or it could not be read).
    @Published public internal(set) var status: RunnerStatus? { didSet { pruneSelection(); noteLastSync() } }

    /// Every read of the runner's status carries its real last sync (the launch, a window to the front, after
    /// connecting, after Sync now). Without this the time came only from the menu bar's `sync attention` read,
    /// which runs on the runner's change notification, and a sync that changes nothing the app shows posts none.
    private func noteLastSync() {
        guard let status, status.detailsKnown, let raw = status.lastSync, let date = RunnerJSON.parseDate(raw) else { return }
        setLastSync(date)
    }
    /// Sync was turned on in this session (management is then the runner's).
    @Published public internal(set) var handedOver = false { didSet { pruneSelection() } }
    /// Nothing is shown until the launch status check is done.
    @Published public private(set) var isStarting = true
    /// The Enable screen, while it is open.
    @Published public private(set) var enable: EnableModel?
    /// The output of the last `scenery uninstall --yes`.
    @Published public private(set) var uninstallOutcome: UninstallOutcome?

    // MARK: Runner controls (logic in AppModel+Runner.swift)

    public enum RunnerWork: Equatable { case refreshing, checking, restarting, signingOut, signingIn, pairing }
    /// The last "Run a check" report (in memory only).
    @Published public internal(set) var runnerCheck: DoctorReport?
    /// The last `sync status` (feeds the support text and one row).
    @Published public internal(set) var runnerSync: SyncStatusReport?
    /// The runner command running now; every runner button waits for it.
    @Published public internal(set) var runnerWork: RunnerWork?
    /// Whether to start a runner that is down, and whether the "not running" banner may show.
    @Published public internal(set) var recovery = RunnerRecovery()
    /// Set by the app: runs a runner check now (after an explicit Refresh).
    public var onRunnerRefresh: (@MainActor () -> Void)?
    /// What the last runner action did, in plain words.
    @Published public internal(set) var runnerMessage: String?
    /// "Copy for support" was clicked and no runner action has run since.
    @Published public internal(set) var supportCopied = false

    @Published public private(set) var isSubmittingLead = false

    /// The bundled runner's version for the Settings About section (nil until read, or when it cannot be).
    @Published public private(set) var runnerVersion: String?
    private var runnerVersionRequested = false

    /// Reads the runner's version once, off the main thread; later calls do nothing.
    public func loadRunnerVersion() async {
        guard !runnerVersionRequested else { return }
        runnerVersionRequested = true
        let runner = self.runner
        let version = await Task.detached { await runner.runnerVersion() }.value
        runnerVersion = version
    }

    /// Opens a web page. The app wires its link opener (`ExternalLinks`); the default opens nothing, so
    /// tests record the URL instead of starting a browser.
    let urlOpener: (URL) -> Void

    /// Start at login: on after a sign-in made in this app, off after sign out and Restore. Never touched in free mode.
    let loginItem: LoginItemControlling

    /// The folder's modification date for the "Choose a copy" sheet (display only), and revealing a copy's folder.
    /// The app wires Finder; the default reveals nothing, so tests record the URL.
    private let copyModified: (URL) -> Date?
    private let revealCopy: (URL) -> Void
    private let pathExists: (String) -> Bool

    /// Every Show in Finder: reveals the item, or the nearest folder above it when it is gone, or says so.
    /// (Finder's reveal does nothing for a path that does not exist.)
    func reveal(_ path: String) {
        switch ChooseCopyPresentation.revealPlace(path, home: home, exists: pathExists) {
        case .item(let url), .nearestFolder(let url): revealCopy(url)
        case .gone: actionMessage = Copy.text(.restoreNotThere)
        }
    }

    /// "Sign in again" is waiting for the browser sign-in (the button then reads Cancel).
    @Published var signInAgainHandle: SignInHandle?
    var signInAgainCancelled = false
    public var signInAgainRunning: Bool { signInAgainHandle != nil }

    /// "Pair this Mac again" is running `auth pair` (the sheet shows progress; Cancel stops it).
    @Published var pairHandle: PairHandle?
    var pairCancelled = false
    public var pairRunning: Bool { pairHandle != nil }
    /// Why the last pairing failed, in the runner's own words, shown inside the sheet.
    @Published public internal(set) var pairError: String?

    /// The clock the window subtitle's "scanned 2 weeks ago" reads (tests fix it).
    let now: () -> Date

    public init(runner: RunnerClient, scans: ScanStore, appState: AppStateStore,
                registry: URL = AppConfig.defaultRegistry,
                leads: LeadSending? = nil, pendingLeads: PendingLeadStore? = nil,
                reportDestination: ReportDestination? = nil, appVersion: String = "dev",
                machineName: @escaping () -> String? = { nil }, handover: HandoverClient? = nil,
                bundleURL: URL = Bundle.main.bundleURL,
                home: URL = FileManager.default.homeDirectoryForCurrentUser,
                enableRecords: EnableRecordStore? = nil, fallbackStatus: RunnerStatusSource? = nil,
                statusTimeout: UInt64 = 5_000_000_000,
                presentations: PresentationCoordinator? = nil,
                market: MarketClient? = nil, marketStore: MarketStore? = nil,
                urlOpener: @escaping (URL) -> Void = { _ in },
                copyModified: @escaping (URL) -> Date? = { ChooseCopyPresentation.diskModified($0) },
                revealCopy: @escaping (URL) -> Void = { _ in },
                pathExists: @escaping (String) -> Bool = { FileManager.default.fileExists(atPath: $0) },
                loginItem: LoginItemControlling = NoLoginItem(),
                now: @escaping () -> Date = Date.init) {
        self.now = now
        self.loginItem = loginItem
        self.urlOpener = urlOpener
        self.copyModified = copyModified
        self.revealCopy = revealCopy
        self.pathExists = pathExists
        self.market = market
        self.marketStore = marketStore
        self.runner = runner
        self.scans = scans
        self.appState = appState
        self.leads = leads
        self.pendingLeads = pendingLeads
        self.reportDestination = reportDestination
        self.appVersion = appVersion
        self.machineName = machineName
        self.handover = handover
        self.bundleURL = bundleURL
        self.home = home
        self.registry = registry
        self.enableRecords = enableRecords ?? EnableRecordStore(folder: nil)
        self.fallbackStatus = fallbackStatus
        self.statusTimeout = statusTimeout
        self.presentations = presentations ?? PresentationCoordinator()
        self.presentations.onChange = { [weak self] in self?.objectWillChange.send() }
        self.presentations.onEnded = { [weak self] p in self?.presentationEnded(p) }
        self.presentations.windowFor = { [weak self] p in self?.presentationWindow(for: p) ?? .main }
    }

    /// A confirm sheet is gone by any path: what it was waiting for is forgotten.
    private func presentationEnded(_ p: Presentation) {
        switch p.kind {
        case .removeConfirm:
            pendingBulkRemove = false
        case .installFindings:
            pendingInstallAnyway = nil
        case .addRepository:
            addRepositoryError = nil
        case .pairAgain:
            pairError = nil
        default:
            break
        }
    }

    // MARK: What is on screen (read from the coordinator)

    private var shown: Presentation? { presentations.current?.presentation }

    /// The lead form; setting it edits the form on screen, nil closes it.
    public var leadFlow: LeadFlow? {
        get { if case .leadForm(let f) = shown { return f } else { return nil } }
        set {
            guard let newValue else { return closeLeadForm() }
            presentations.updateCurrent { p in if case .leadForm = p { p = .leadForm(newValue) } }
        }
    }

    /// What the user sees after submitting the form.
    public var leadOutcome: LeadOutcome? {
        if case .leadOutcome(let o) = shown { return o } else { return nil }
    }

    public var pendingConflict: ConflictGroup? {
        if case .conflict(let g) = shown { return g } else { return nil }
    }

    /// Ids waiting for the user's yes to a Remove.
    public var pendingRemove: [String]? {
        if case .removeConfirm(let ids) = shown { return ids } else { return nil }
    }

    /// Waiting for the user's yes to "Restore original setup".
    public var pendingRestore: Bool { shown == .restoreConfirm }

    /// Waiting for the user's yes to Restore with a full runner.
    public var pendingFullRunnerRestore: Bool { shown == .statusRestoreConfirm }

    /// Names the registry when it is not production (Enable screen, lead form).
    public var registryNotice: String? {
        registry == AppConfig.defaultRegistry ? nil : Copy.format(.registryNotice, registry.absoluteString)
    }

    /// Asks the runner's status (an error counts as free mode), loads the
    /// saved scan without running the scan, and picks the first screen.
    public func start() async {
        saved = scans.load()
        // The catalog shown at launch is the cache; no market command runs here.
        marketReport = marketStore?.load()
        status = await readStatus()
        await finishLeftoverEnable()
        route = leftoverAgent ? (saved == nil ? .welcome : .results)
            : LaunchRouter.route(status: status, saved: saved, teamsMode: status?.hasRunner == true)
        isStarting = false
        Task { await retryPendingLeads() }
        // A Mac with a runner and no saved scan: its first scan starts now and runs on its own, so the menu bar item
        // and the rest of the launch do not wait for it (it is the launch's one read: `TeamsRescan` skips its own).
        if route == .results, saved == nil {
            launchScanStarted = true
            launchScanTask = Task { await scan() }
        }
    }

    /// The launch started the first scan itself (there was no saved scan). Tests and the launch wait on the task.
    public internal(set) var launchScanStarted = false
    public internal(set) var launchScanTask: Task<Void, Never>?

    /// A Mac with a runner and no saved scan: the list's first scan starts by itself (its normal busy state), so the
    /// first-scan page never shows with nothing running. Used at launch, after Done on the restore page and after
    /// sign-out.
    func scanIfListHasNoScan() async {
        if route == .results, saved == nil { await scan() }
    }

    /// An Enable that never finished (quit, crash): when the runner says it
    /// is not signed in, the agent the app installed is removed and free mode
    /// carries on; when it is signed in, the record is kept (Sign out reads it) and nothing is written. When
    /// the status is not known (the runner's `status` failed or was too slow
    /// and the plist fallback answered), nothing is removed and the record
    /// stays for the next launch.
    private func finishLeftoverEnable() async {
        // Without a helper nothing can be removed: keep the record for later.
        guard let record = enableRecords.load(), let handover else { return }
        guard record.appInstalledAgent else {
            try? enableRecords.clear()
            return
        }
        guard let known = status, known.detailsKnown else { return }
        // Signed in: the record stays (Sign out reads it) and nothing is written.
        // The runner could not read its sign-in (keychain locked or unreadable, token missing), or the server
        // ended the session (nobody signed out on purpose): the user is still on Teams and needs a fresh
        // sign-in, not the agent removed.
        // IT revoked this Mac (`revoked`): the same, the way back is a new pairing.
        if known.signedIn || known.signInUnreadable || known.signInEnded || known.signInRevoked { return }
        // A finished Enable that was signed out elsewhere (the command line) is not an unfinished sign-in.
        let done = record.completed
        switch (try? await handover.removeAgentAfterFailedSignIn())?.outcome {
        case .removed:
            try? enableRecords.clear()
            launchNotice = Copy.text(done ? .signedOutElsewhereRemoved : .enableLeftoverRemoved)
            status = await readStatus()
        case .nothingToRemove:
            try? enableRecords.clear()
            launchNotice = Copy.text(done ? .signedOutElsewhereNothing : .enableLeftoverNothing)
            status = await readStatus()
        case .refused:
            // Not the app's agent (pkg or brew): nothing to claim.
            try? enableRecords.clear()
        case .failed, nil:
            leftoverAgent = true
            launchNotice = Copy.text(.enableLeftoverNotRemoved)
        }
    }

    public func dismissLaunchNotice() { launchNotice = nil }

    private enum StatusOutcome { case status(RunnerStatus), failed, timedOut }

    /// `status()` with a short timeout. Past it, or when it fails, the
    /// plist-based answer (`detailsKnown == false`); nil when there is none.
    private func readStatus() async -> RunnerStatus? {
        guard let handover else { return nil }
        let timeout = statusTimeout
        let outcome = await withTaskGroup(of: StatusOutcome.self) { group -> StatusOutcome in
            group.addTask {
                do { return .status(try await handover.status()) } catch { return .failed }
            }
            group.addTask {
                try? await Task.sleep(nanoseconds: timeout)
                return .timedOut
            }
            let first = await group.next() ?? .failed
            group.cancelAll()
            return first
        }
        switch outcome {
        case .status(let s): return s
        case .failed, .timedOut: return try? await fallbackStatus?.status()
        }
    }

    func refreshStatus() async {
        status = await readStatus()
    }

    /// The menu bar item read a sign-in state (on the runner's change notification or the menu opening) that
    /// differs from the last status: read the status again, so the notice and Settings follow a session the
    /// server ended (or IT revoked this Mac) while the app is open. No timer of its own.
    func runnerSignInChanged(_ signIn: SignInState) async {
        guard handover != nil, let known = status, known.detailsKnown, known.signIn != signIn else { return }
        await refreshStatus()
    }

    // MARK: Existing installs

    /// Free-mode Manage, skill Disable and Remove, and the automatic adoption.
    /// Off under a full runner (from status or the last report).
    public var managementAllowed: Bool {
        (leftoverAgent || LaunchRouter.managementAllowed(status)) && !handedOver && lastPresence != .fullRunner
            && !runnerOutdated
    }

    /// The runner on this Mac is older than the one in this app: Status says
    /// so and no row offers any action until it is updated. Never for the
    /// app's own leftover agent (installed from this app's runner).
    public var runnerOutdated: Bool {
        !leftoverAgent && LaunchRouter.runnerOutdated(status, bundledVersion: appVersion)
    }

    /// Row actions (Enable/Disable included); off while the runner is outdated.
    public var rowActionsAllowed: Bool { !runnerOutdated }

    /// This Mac is on Scenery Teams: a full runner manages it (installed, sync on, or the last
    /// report saw one). Not `!managementAllowed`, which is also false for an outdated runner.
    /// Settings shows the Runner section (not the Teams card) by the same rule.
    public var isTeamsMode: Bool { runnerControlsVisible || (!leftoverAgent && lastPresence == .fullRunner) }

    /// The runner's status was read (not the plist fallback), so "not on Teams" can be believed.
    public var runnerStatusKnown: Bool { status?.detailsKnown == true }

    /// Start at login is registered (the lifecycle policy unregisters it on a Mac that is not on Teams).
    public var loginItemRegistered: Bool { loginItem.isRegistered }

    /// Turns start at login off (the lifecycle policy, or a login launch that finds the Mac signed out).
    public func turnLoginItemOff() { loginItem.set(false) }

    /// Turns start at login on (the lifecycle policy, on a Teams Mac that is not registered yet).
    public func turnLoginItemOn() { loginItem.set(true) }

    /// The runner version this app bundles (the app and its helper share it), for the Settings runner pane.
    public var bundledRunnerVersion: String { appVersion }

    /// The results table is on screen (not Welcome, not another screen). The
    /// sidebar and the toolbar's Status / Enable sync buttons show only then.
    public var resultsShowing: Bool { !isStarting && route == .results && saved != nil }

    /// A sheet or alert is on screen, closing or about to show.
    public var presentationActive: Bool { !presentations.isIdle }

    /// Refresh (button and menu item): on the results screen, nothing running, no sheet showing.
    public var canScanAgain: Bool { resultsShowing && !isBusy && !presentationActive }

    /// The toolbar's trailing button: Connect to your team, when it is offered.
    public var toolbarTrailing: ToolbarTrailing? {
        guard resultsShowing else { return nil }
        return enableVisible ? .enableSync : nil
    }

    /// The View menu items for those buttons: the same rule, and nothing running, no sheet showing.
    public func canUse(_ trailing: ToolbarTrailing) -> Bool {
        toolbarTrailing == trailing && !isBusy && !presentationActive
    }

    /// "Enable sync with Scenery" (otherwise the Status button).
    public var enableVisible: Bool { handover != nil && managementAllowed }

    public var restoreOnFullRunnerVisible: Bool { LaunchRouter.restoreOnFullRunnerVisible(status) }

    /// The basic check's scope line closes the results page in free mode; Teams has the full scan, so it is dropped.
    public var basicCheckFooterVisible: Bool { !isTeamsMode }

    /// The runner could not read the state of the tools (Teams mode): a notice, and rows show no state.
    public var syncUnavailableNoticeVisible: Bool {
        isTeamsMode && saved?.snapshot.inventory.syncUnavailable == true
    }

    /// The notice for a sign-in the runner cannot read or reach (Teams mode); nil when there is nothing to say.
    public var signInNotice: SignInNotice? {
        guard isTeamsMode else { return nil }
        // With the daemon down the runner often cannot read its sign-in (unreadable, missing): that is a symptom
        // of the stopped runner (once the app is dealing with it), which has its own notice.
        if recovery.phase != .running, let s = status, s.detailsKnown, !s.daemonRunning, s.signIn == .unreadable || s.signIn == .missing { return nil }
        return SignInNotice.make(status?.signIn)
    }

    /// The notice's button is shown unless the Settings window is already open.
    public var signInNoticeButtonVisible: Bool {
        signInNotice?.opensSettings == true && !settingsWindowOpen
    }

    /// The one notice of the runner family on the list (after the sign-in notices): the runner is older than this
    /// app, it is not signed in (pkg or Homebrew), or it is not running, in that priority. Teams mode only.
    public var runnerListNotice: RunnerListNotice? {
        guard isTeamsMode, signInNotice == nil, let s = status, s.detailsKnown else { return nil }
        if runnerOutdated, let text = StatusPresentation.make(s, bundledRunnerVersion: bundledRunnerVersion).notice {
            return RunnerListNotice(text: text, pane: .runner)
        }
        if s.signIn == SignInState.none, s.installKind == .pkg || s.installKind == .brew {
            return RunnerListNotice(text: Copy.text(.runnerNoticeNotSignedIn), pane: .account)
        }
        if !s.daemonRunning, recovery.bannerVisible(running: s.daemonRunning, eligible: runnerStartEligible) { return RunnerListNotice(text: Copy.text(.runnerNoticeStopped), pane: .runner) }
        return nil
    }

    /// That notice's button: the Settings window on the pane that fixes it.
    public func openRunnerNotice() {
        guard let notice = runnerListNotice else { return }
        requestedSettingsPane = notice.pane
        openSettings()
    }

    /// The sign-in notice's button: the Settings window (its Account pane).
    public func openSignInNotice() {
        guard signInNotice?.opensSettings == true else { return }
        requestedSettingsPane = .account
        openSettings()
    }

    /// Scans, saves, and shows the results. A failure leaves the previous
    /// scan as it was and sets `error`.
    public func scan() async {
        guard !isBusy else { return }
        isBusy = true
        error = nil
        errorFromAdoption = false
        restoreInterrupted = false
        defer { isBusy = false }
        do {
            adopt(try await runner.inventory())
            selection = []
            route = .results
        } catch let e as RunnerError {
            error = e
        } catch {
            self.error = .launchFailed(error.localizedDescription)
        }
    }

    /// The automatic rescan (`TeamsRescan`: at launch, and in Teams mode on a runner change): reads the inventory and shows it without moving the user.
    /// The page, the sidebar filter, the open tool and the ticks stay (a tool that is gone falls back to the
    /// list, see `followScan`). It never sets `isBusy`, so no control is disabled and no spinner shows; a user
    /// action started meanwhile runs at once and wins (this result is then dropped: that action reads the runner
    /// itself). A failure keeps the previous scan and shows no error: nobody asked for this read.
    public func quietRescan() async {
        guard !isBusy else { return }
        let started = busyStarts
        guard let snapshot = try? await runner.inventory(), !isBusy, busyStarts == started else { return }
        adopt(snapshot)
    }

    func adopt(_ snapshot: InventorySnapshot) {
        do {
            saved = try scans.save(snapshot)
            saveFailed = false
        } catch {
            saved = SavedScan(snapshot: snapshot, fileURL: scans.fileURL)
            saveFailed = true
        }
    }

    // MARK: Selection and row actions

    /// Ids of the rows the tool table lists under the sidebar filter. The Archive has no selection here.
    public var listedRowIDs: [String] { visibleRows.map(\.id) }

    /// The rows the tool table lists under the sidebar filter: on Action needed the tools that wait on the user
    /// (their menus and keys are the same ones), none on the Archive.
    public var listedRows: [RowPresentation] { visibleRows }

    var visibleRows: [RowPresentation] { ResultsSections.filter(rowsBeforeSearch, query: searchText) }

    /// The rows the page lists before the toolbar search is applied.
    var rowsBeforeSearch: [RowPresentation] {
        guard let inventory = saved?.snapshot.inventory, sidebarSelection != .archive else { return [] }
        let rows = ResultsSections.rows(inventory, category: sidebarSelection == .needsYou ? .all : sidebarSelection,
                                        managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed,
                                        unmanageable: unmanageableIDs, market: pluginMarketIndex,
                                        teamsMode: isTeamsMode)
        guard sidebarSelection == .needsYou else { return rows }
        let waiting = Set(actionNeededRows.map(\.id))
        return rows.filter { waiting.contains($0.id) }
    }

    /// The selected rows, in list order.
    public var selectedRows: [RowPresentation] { visibleRows.filter { selection.contains($0.id) } }

    /// The Tool menu works on the selection of the table that is on screen.
    public var toolTableShowing: Bool {
        resultsShowing && detail == nil && !catalogShowing && !listedRows.isEmpty
    }

    public var toolMenuEnabled: Bool { toolOpenEnabled || archiveToolMenuEnabled }

    /// Tool > Open: a tool list or the catalog with rows selected (the Archive has no page to open).
    public var toolOpenEnabled: Bool { (toolTableShowing && !selectedRows.isEmpty) || catalogToolMenuEnabled }

    /// Show in Finder and the selection's own fixes: a tool list with rows selected (not the catalog).
    public var toolRowsMenuEnabled: Bool { toolTableShowing && !selectedRows.isEmpty }

    /// Tool > Remove: the row menu's Remove for the selection is there and enabled.
    public var toolRemoveEnabled: Bool {
        toolRowsMenuEnabled && menuEntries(for: selectedRows.map(\.id)).contains { $0.action == .row(.remove) && $0.enabled }
    }

    /// Selects every listed row (Edit > Select All).
    public func selectAllRows() {
        if catalogTableShowing { selectAllCatalogRows() }
        else if archiveTableShowing { selectAllArchiveRows() }
        else { selection = Set(listedRowIDs) }
    }

    /// A table is on screen that Select All fills: a tool list, the Marketplace's catalog or the Archive.
    public var pageTableShowing: Bool { toolTableShowing || catalogTableShowing || archiveTableShowing }

    /// The menu for these table rows (one row, or the selection): a removed row offers Undo.
    public func menuEntries(for rowIDs: [String]) -> [RowMenuEntry] {
        if let removed = removedRows.first(where: { rowIDs.contains($0.id) }), rowIDs.count == 1 {
            return RowMenu.removedEntries(canUndo: removed.canUndo)
        }
        let wanted = Set(rowIDs)
        let rows = visibleRows.filter { wanted.contains($0.id) }
        let removeIDs = removableCopyIDs(rows)
        return RowMenu.entries(for: rows, teamsMode: isTeamsMode,
                               removeAsks: removeIDs.isEmpty ? isTeamsMode : !removeIsUndoable(removeIDs))
    }

    /// Every copy of these rows that offers Remove.
    private func removableCopyIDs(_ rows: [RowPresentation]) -> [String] {
        let itemRows = itemRowsByID
        return rows.filter { $0.actions.contains(.remove) }.flatMap(\.ids)
            .filter { itemRows[$0]?.actions.contains(.remove) == true }
    }

    /// One entry of a row menu, run on these table rows (ids in list order). Remove skips what cannot be removed.
    public func performRowAction(_ action: RowMenuAction, ids: [String]) async {
        let wanted = Set(ids)
        let rows = visibleRows.filter { wanted.contains($0.id) }
        let copyIDs = rows.flatMap(\.ids)
        switch action {
        case .separator: break
        case .open: if let id = ids.first { showDetail(id) }
        case .showInFinder:
            for path in rows.map(\.path) where !path.isEmpty { showPathInFinder(path) }
        case .row(.remove): await removeRows(rows)
        case .row(.details): if let id = ids.first { showDetail(id) }
        case .row(let rowAction): await request(rowAction, on: copyIDs)
        case .undo: for id in ids { await undoRemove(id) }
        case .addBack: await addBack(ids)
        case .install: await install(ids)
        }
    }

    /// Delete and Command-Delete: removes the removable selected rows. False when none can be removed (the table beeps).
    @discardableResult
    public func removeSelected() async -> Bool {
        // Only the rows of the table that is showing: a selection kept from another page is never removed from here.
        guard !isBusy, toolTableShowing, let delete = RowMenu.deleteKeyAction(for: selectedRows, teamsMode: isTeamsMode) else { return false }
        let wanted = Set(delete.ids)
        await removeRows(selectedRows.filter { !wanted.isDisjoint(with: $0.ids) })
        return true
    }

    /// A Remove that can be undone runs at once; any other asks first. The selection goes once it ran.
    private func removeRows(_ rows: [RowPresentation]) async {
        guard !isBusy else { return }
        let ids = removableCopyIDs(rows)
        guard !ids.isEmpty else { return }
        if removeIsUndoable(ids) {
            finishRemove(await perform(.remove, on: ids))
        } else {
            pendingBulkRemove = true
            presentations.present(.removeConfirm(ids))
        }
    }

    private func pruneSelection() {
        guard !selection.isEmpty else { return }
        let keep = Set(listedRowIDs)
        let pruned = selection.intersection(keep)
        if pruned != selection { selection = pruned }
    }

    /// A new scan is on screen: the open detail page and the ticks follow their tool by kind and name
    /// (ids change when a skill is managed), and whatever is gone is dropped.
    private func followScan(from old: SavedScan?) {
        let now = ResultsSections.visible(saved?.snapshot.inventory
            ?? Inventory(schema: 1, runnerVersion: "", scannedAt: "", items: [])).items
        if let oldItems = old?.snapshot.inventory.items {
            let oldByID = Dictionary(oldItems.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
            let nowIDs = Set(now.map(\.id))
            func moved(_ id: String) -> String? {
                if nowIDs.contains(id) { return id }
                guard let was = oldByID[id] else { return nil }
                let key = ResultsSections.toolKey(was)
                return now.filter { ResultsSections.toolKey($0) == key }.map(\.id).min()
            }
            if let id = detailItemID, let to = moved(id), to != id { detailItemID = to }
            if !selection.isEmpty {
                let remapped = Set(selection.compactMap(moved))
                if remapped != selection { selection = remapped }
            }
        }
        pruneSelection()
        if let id = detailItemID, !now.contains(where: { $0.id == id }) { detailItemID = nil }
        // A removed tool that is listed again (added back, found again) is a live row, not a removed one.
        if !removedRows.isEmpty {
            let listed = listedToolKeys
            let kept = removedRows.filter { !listed.contains($0.toolKey) }
            if kept.count != removedRows.count { removedRows = kept }
        }
    }

    /// The tool keys the kind lists show now (what a removed row must not double).
    var listedToolKeys: Set<String> {
        guard let inventory = saved?.snapshot.inventory else { return [] }
        return Set(ResultsSections.listed(inventory).items.map(ResultsSections.toolKey))
    }

    /// The ticks go only when the action actually ran; otherwise they stay (pruned to what is listed).
    private func finishRemove(_ ran: Bool) {
        if ran { selection = [] } else { pruneSelection() }
    }

    // MARK: Detail page

    /// Opens the detail page of a listed item (anything else is ignored).
    public func showDetail(_ id: String) {
        guard let inventory = saved?.snapshot.inventory,
              ResultsSections.visible(inventory).items.contains(where: { $0.id == id }) else { return }
        dismissSummary()  // a notice belongs to the page it appeared on
        detailItemID = id
    }

    /// A click on any sidebar row (also on the row already highlighted): shows that page and leaves any
    /// detail page, catalog page or Settings. Leaving the Status screen is safe, so a click there returns to
    /// the results first; the other screens (Enable sync, the restore report) hide the sidebar and own their
    /// Back or Close, so a click that reaches the model there is ignored. Nothing is saved.
    public func selectSidebar(_ target: SidebarTarget) {
        guard resultsShowing else { return }
        // A notice belongs to the page it appeared on: going to another page (or picking this one again) clears it.
        dismissSummary()
        switch target {
        case .category(let category):
            // The setter resets the detail, repository and Settings state, also for the same category.
            sidebarSelection = category
            archiveSelection = []
            clearPluginPlan()
            // The Archive is read when its page is opened, never on a timer or at launch.
            if category == .archive { archiveTask = Task { await loadArchive() } }
        case .repository(let id):
            showRepository(id)
        }
    }

    /// Settings… (Cmd-,), the app menu's item: the Settings window, whatever the main window shows, once the
    /// launch has finished. Opening it runs nothing by itself; the window reads the runner when it opens.
    public var canOpenSettings: Bool { !isStarting }

    /// Opens the Settings window (or brings it to the front: there is only one).
    public func openSettings() {
        guard canOpenSettings else { return }
        onOpenSettings?()
    }

    /// The shell reports the Settings window's state.
    public func settingsWindowChanged(open: Bool, key: Bool) {
        if settingsWindowOpen != open { settingsWindowOpen = open }
        let isKey = open && key
        if settingsWindowKey != isKey { settingsWindowKey = isKey }
    }

    /// The Settings window opened (or came to the front): the runner's version and state are read now, never
    /// at launch or on a timer.
    public func settingsDidOpen() async {
        await loadRunnerVersion()
        await refreshRunner()
    }

    /// The sheets the Settings window can ask for (its Runner, restore, Teams and report actions) show there
    /// while it is the key window; everything else, and anything asked for from the main window, shows there.
    public func presentationWindow(for p: Presentation) -> PresentationWindow {
        let fromSettings: [Presentation.Kind] = [.restartRunnerConfirm, .signOutConfirm, .pairAgain, .restoreConfirm,
                                                  .statusRestoreConfirm, .leadForm, .leadOutcome]
        return settingsWindowKey && fromSettings.contains(p.kind) ? .settings : .main
    }

    /// The row the sidebar highlights.
    public var sidebarTarget: SidebarTarget {
        if marketplaceVisible, let id = marketSourceID { return .repository(id) }
        return .category(sidebarSelection)
    }

    public func closeDetail() {
        detailScrollsToCheck = false
        dismissSummary()
        if returnToInstalledPage() { return }
        detailItemID = nil
        catalogDetailItemID = nil
        clearPluginPlan()
    }

    /// A detail page is the screen (the results route with an item open).
    public var detailPageShowing: Bool { resultsShowing && detail != nil }

    /// Back (toolbar button and View menu item): only on a detail page, and
    /// the menu item also waits for any sheet to close.
    public var canGoBack: Bool { detailPageShowing || catalogDetailShowing }
    public var canGoBackFromMenu: Bool { canGoBack && !presentationActive }

    /// The open detail page's content, or nil when none is open or the item is gone.
    public var detail: DetailPresentation? {
        guard let id = detailItemID, let inventory = saved?.snapshot.inventory else { return nil }
        return DetailPresenter.make(copies: ResultsSections.copies(of: id, in: inventory),
                                    managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed,
                                    unmanageable: unmanageableIDs, market: pluginMarketIndex,
                                    teamsMode: isTeamsMode, syncUnavailable: inventory.syncUnavailable,
                                    scannedAt: inventory.scannedDate)
    }

    // MARK: Report and lead

    /// "Get the report" opens the form with the box unchecked and saves the
    /// report on submit; "Request a demo" opens it checked and saves none.
    public func openLeadForm(demo: Bool) {
        guard !isBusy else { return }
        presentations.present(.leadForm(LeadFlow(form: LeadForm(demoRequested: demo), savesReport: !demo)))
    }

    public func closeLeadForm() { presentations.dismiss(.leadForm) }

    public func submitLeadFlow() async {
        guard let flow = leadFlow else { return }
        await submitLead(flow.form, thenSaveReport: flow.savesReport)
    }

    public func closeLeadOutcome() { presentations.dismiss(.leadOutcome) }

    /// Starts the lead POST without waiting for it, then (for the report)
    /// asks where to save and writes the file. A lead that cannot be sent
    /// is queued for the next launch, a rejected one is dropped. The user
    /// is thanked in every case.
    public func submitLead(_ form: LeadForm, thenSaveReport: Bool) async {
        guard form.errors.isEmpty, !isSubmittingLead else { return }
        isSubmittingLead = true
        defer { isSubmittingLead = false }
        let inventory = saved?.snapshot.inventory
        let payload = form.payload(summary: inventory.map { ScanSummary(ResultsSections.displayCounts($0)) }, appVersion: appVersion)
        // On disk before the send starts, so an app quit mid-send still retries.
        try? pendingLeads?.add(payload)
        let sender = leads
        let sending = Task.detached { await sender?.send(payload) ?? .rejected }
        var outcome = LeadOutcome(reportURL: nil, reportFailed: false)
        if thenSaveReport, let inventory, let destination = reportDestination {
            let now = Date()
            if let url = await destination.chooseURL(defaultName: ReportBuilder.defaultFileName(now)) {
                let html = ReportBuilder.html(
                    inventory: inventory, generatedAt: now, machineName: form.includeMachineName ? machineName() : nil)
                do {
                    try Data(html.utf8).write(to: url, options: .atomic)
                    outcome.reportURL = url
                } catch {
                    outcome.reportFailed = true
                }
            }
        }
        presentations.dismiss(.leadForm)
        presentations.present(.leadOutcome(outcome))
        switch await sending.value {
        case .sent, .rejected: try? pendingLeads?.remove(payload)
        case .retryLater: break
        }
    }

    /// One attempt for every lead left from earlier launches, once per launch.
    public func retryPendingLeads() async {
        guard !retriedPendingLeads else { return }
        retriedPendingLeads = true
        guard let leads, let store = pendingLeads else { return }
        for lead in store.all() {
            // The try is recorded first: when it cannot be written, or the
            // lead is too old or used up, it is not sent. A failed removal
            // therefore cannot cause an endless resend.
            guard (try? store.beginAttempt(lead)) == true else { continue }
            switch await leads.send(lead) {
            case .sent, .rejected: try? store.remove(lead)
            case .retryLater: store.dropIfExhausted(lead)
            }
        }
    }

    // MARK: Adoption (Get started and Refresh)

    /// Every manageable item on this Mac, whatever the sidebar shows or the user ticked.
    private var manageableItemIDs: Set<String> {
        Set(itemRowsByID.values.filter { $0.actions.contains(.manage) }.map(\.id))
    }

    /// Every row of the saved scan (protected ones included; they offer nothing), one per tool.
    private var allRows: [RowPresentation] {
        guard let inventory = saved?.snapshot.inventory else { return [] }
        return ResultsSections.rows(inventory, managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed,
                                    unmanageable: unmanageableIDs, market: pluginMarketIndex,
                                    teamsMode: isTeamsMode)
    }

    /// Copies of the saved scan the runner turned down for Manage, while their content is unchanged.
    var unmanageableIDs: Set<String> {
        guard !cannotManage.isEmpty, let inventory = saved?.snapshot.inventory else { return [] }
        return Set(inventory.items.filter { cannotManage[$0.id] == ($0.contentHash ?? "") }.map(\.id))
    }

    /// One presentation per inventory item (copy), by item id: what an action may be sent for.
    var itemRowsByID: [String: RowPresentation] {
        guard let inventory = saved?.snapshot.inventory else { return [:] }
        let unmanageable = unmanageableIDs
        return Dictionary(inventory.items.map {
            ($0.id, RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed,
                                      unmanageable: unmanageable.contains($0.id), market: pluginMarketIndex,
                                      teamsMode: isTeamsMode, syncUnavailable: inventory.syncUnavailable))
        }, uniquingKeysWith: { a, _ in a })
    }

    /// What the report card shows now: the run's lists cut down to what is still
    /// true in the current scan (a tool the user has since turned on or managed drops out).
    public var adoptionReportToShow: AdoptionReport? {
        guard var report = adoptionReport, let inventory = saved?.snapshot.inventory else { return nil }
        let byID = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        report.withFindings = report.withFindings.filter { tool in
            tool.ids.contains { byID[$0].map { !$0.check.findings.isEmpty } ?? false }
        }
        report.needsChoice = report.needsChoice.filter { tool in tool.ids.contains { byID[$0]?.state == .unmanaged } }
        return report.isEmpty ? nil : report
    }

    public func dismissAdoptionReport() { adoptionReport = nil }

    /// Where the originals are backed up: the folder the last run named, else the known backups folder
    /// (`~/Library/Application Support/Scenery/restore-backups`). Nil when neither is there; nothing is created.
    public var backupFolderPath: String? {
        for path in [adoptionReport?.backupFolder, BackupLocation.defaultFolder].compactMap({ $0 }) where realFolder(path) != nil {
            return path
        }
        return nil
    }

    /// The backup folder as a real folder on this Mac, when it is there.
    public var backupFolderURL: URL? { backupFolderPath.flatMap(realFolder) }

    private func realFolder(_ path: String) -> URL? {
        let url = path.hasPrefix("~/")
            ? home.appendingPathComponent(String(path.dropFirst(2)))
            : URL(fileURLWithPath: path)
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir) && isDir.boolValue ? url : nil
    }

    /// The notice after a run: the same short message as Settings, from the run's own report.
    public var adoptionNotice: String? { adoptionReportToShow.map(SetupSummary.message) }

    /// The tools the notice names, each a link to its page.
    public var adoptionAttention: SetupAttention? { adoptionReportToShow.map(SetupSummary.attention) }

    /// The same for the Settings page, from the saved scan.
    public var setupAttention: SetupAttention? { saved.map { SetupSummary.attention($0.snapshot.inventory) } }

    /// Whether the last scan lists this item (the menu bar item rescans when it does not).
    public func scanListsItem(_ id: String) -> Bool {
        saved?.snapshot.inventory.items.contains { $0.id == id } == true
    }

    /// The menu bar item's click: puts the window on the results list when a saved scan exists (from Welcome, the
    /// Enable screen or a restore report, which have no list to select in). False when it cannot: no saved scan, or
    /// an Enable sign-in is running (that screen is never left from here).
    @discardableResult
    func showResultsForMenuBar() -> Bool {
        if enable?.isRunning == true { return false }
        switch route {
        case .welcome, .enableSync, .restoreReport:
            guard saved != nil else { return false }
            if route == .enableSync { enable = nil }
            route = .results
        case .uninstallOutcome, .results:
            break
        }
        return true
    }

    /// Settings (the Runner section), from the menu bar item's sign-in line.
    public func showSettings() { openSettings() }

    /// From the notice or Settings: the tool's own page, on the results screen.
    public func reviewTool(_ id: String) {
        guard !isBusy else { return }
        selectSidebar(.category(.all))
        showDetail(id)
    }

    /// The Settings page's message, from the saved scan (it survives dismissing the notice and a relaunch).
    public var setupMessage: String? { saved.map { SetupSummary.message($0.snapshot.inventory) } }

    /// "Get started" and Refresh. In free mode: scan; manage every skill that is not managed
    /// (nothing is kept apart, differing copies stay for the user's choice in Action needed); rescan. A tool that
    /// fails the check stays on, with its mark, and is listed in Action needed: nothing is turned off.
    /// When there is nothing to do, it is just a scan. With a full runner it is just a scan.
    public func adoptAll() async {
        guard !isBusy else { return }
        // The runner on this Mac may have changed since launch (a full runner signed in): ask again.
        if handover != nil, let fresh = await readStatus() { status = fresh }
        guard managementAllowed else { return await scan() }
        guard !isBusy else { return }
        isBusy = true
        error = nil
        errorFromAdoption = false
        restoreInterrupted = false
        actionMessage = nil
        lastSummary = nil
        progress = Copy.text(.scanning)
        defer { isBusy = false; progress = nil }

        let first: InventorySnapshot
        do {
            first = try await runner.inventory()
        } catch {
            self.error = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
            errorFromAdoption = true
            return
        }
        adopt(first)
        selection = []
        let inventory = first.inventory
        let itemsByID = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })

        var summaries: [ActionSummary] = []
        var failure: RunnerError?
        var ran = false
        var managedNow: [String] = []  // ids as they were before managing
        var needsChoice: [String] = []
        var backupMessages: [String] = []

        // Step 1: manage every skill that is not managed.
        let manageIDs = manageableItemIDs
            .filter { id in
                itemsByID[id].map {
                    let hash = $0.contentHash ?? ""
                    return skippedByAuto[id] != hash && cannotManage[id] != hash
                } ?? false
            }
            .sorted()
        if !manageIDs.isEmpty {
            let n = ResultsSections.toolCount(manageIDs, in: inventory)
            progress = n == 1 ? Copy.text(.progressManagingOne) : Copy.format(.progressManagingMany, n)
            if let file = fileForManage() {
                ran = true
                do {
                    let result = try await runner.manage(from: file, selection: .ids(manageIDs), keep: [])
                    lastPresence = result.report.presence
                    let summary = ActionSummarizer.summarize(result)
                    summaries.append(summary)
                    managedNow = result.report.results.filter { $0.result == .managed }.map(\.id)
                    backupMessages = result.report.results.filter { $0.result == .managed }.map(\.message)
                    needsChoice = summary.conflicts.flatMap(\.candidates)
                    for item in result.report.results {
                        let hash = itemsByID[item.id]?.contentHash ?? ""
                        switch item.result {
                        case .conflict: skippedByAuto[item.id] = hash
                        case .unsupported, .refused, .notFound, .protected, .paidOnly: cannotManage[item.id] = hash
                        default: break
                        }
                    }
                } catch {
                    failure = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
                }
            }
        }

        // The scan after Step 1: managing changes ids and states.
        var current = inventory
        if ran {
            progress = Copy.text(.scanning)
            do {
                let snapshot = try await runner.inventory()
                adopt(snapshot)
                current = snapshot.inventory
            } catch {
                failure = failure ?? (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
            }
        }

        self.error = failure
        errorFromAdoption = failure != nil
        route = .results

        // What the notice shows: what went wrong or was left alone (the report card counts the rest).
        let rest = ActionSummary(
            succeeded: [], conflicts: [], changed: summaries.flatMap(\.changed),
            fullRunnerRefused: summaries.contains { $0.fullRunnerRefused },
            notices: summaries.flatMap(\.notices), failures: summaries.flatMap(\.failures))
        lastSummary = rest.isEmpty ? nil : rest

        // The tools this run added that have findings: they stay on, and Action needed lists them.
        let adoptedKeys = Set(managedNow.compactMap { itemsByID[$0] }.map(ResultsSections.toolKey))
        let findingIDs = current.items.filter {
            !$0.protected && !$0.check.findings.isEmpty && adoptedKeys.contains(ResultsSections.toolKey($0))
        }.map(\.id)
        let report = AdoptionReport(
            adopted: tools(managedNow, in: inventory), withFindings: tools(findingIDs, in: current),
            needsChoice: tools(needsChoice, in: inventory),
            backupFolder: BackupLocation.commonFolder(of: backupMessages))
        if !report.adopted.isEmpty || !report.needsChoice.isEmpty {
            adoptionReport = report
        }
        await refreshMarketCatalog()
    }

    /// One entry per tool for these copies, named from the scan, in name order.
    private func tools(_ ids: [String], in inventory: Inventory) -> [ReportTool] {
        let byID = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let items = Set(ids).compactMap { byID[$0] }
        return ResultsSections.groups(items).map { group in
            ReportTool(ids: group.map(\.id), name: group[0].name)
        }
    }

    /// Turn on, offered only for a tool turned off earlier: it runs at once (nothing asks first any more).
    private func turnOn(_ ids: [String]) async -> Bool {
        await run(needsFile: false) { runner, _ in try await runner.enable(ids) }
    }

    // MARK: Manage

    /// `scenery local manage --from <saved scan> --id ...`.
    @discardableResult
    public func manage(ids: [String]) async -> Bool {
        guard !ids.isEmpty, managementAllowed else { return false }
        return await run(needsFile: true) { runner, file in
            try await runner.manage(from: file!, selection: .ids(ids), keep: [])
        }
    }

    /// Manages every candidate and keeps the chosen copy.
    public func resolveConflict(_ g: ConflictGroup, keep: String) async {
        guard !isBusy, managementAllowed else { return }
        presentations.dismiss(.conflict)
        conflictQueue.removeAll { $0 == g }
        resolvingConflict = g
        defer { resolvingConflict = nil }
        let kept = saved?.snapshot.inventory.items.first { $0.id == keep }
        var result: LocalCommandResult?
        await run(needsFile: true) { runner, file in
            let r = try await runner.manage(from: file!, selection: .ids(g.candidates), keep: [keep])
            result = r
            return r
        }
        // A clean choice says what happened in plain words instead of a count.
        guard let r = result, r.exitCode == 0, let kept, let s = lastSummary,
              s.conflicts.isEmpty, s.changed.isEmpty, s.notices.isEmpty, s.failures.isEmpty, !s.fullRunnerRefused,
              r.report.results.contains(where: { $0.id == keep && $0.result == .managed })
        else { return }
        lastSummary = nil
        let others = g.candidates.count - 1
        actionMessage = Copy.format(others > 1 ? .conflictKeptMany : .conflictKept,
                                    ResultsSections.clientTitle(kept.client), kept.name)
    }

    /// The user pressed Cancel on the conflict sheet: forget the queue.
    public func cancelConflicts() {
        presentations.dismiss(.conflict)
        presentations.removeQueued(.conflict)
        conflictQueue.removeAll()
    }

    public var pendingConflictCount: Int { conflictQueue.count }

    // MARK: Disable, enable, remove, and the teams prompts

    /// One action on the rows the app shows as eligible for it. Ids the
    /// action does not apply to are dropped, so nothing the app does not
    /// offer ever reaches the runner (an `mcp:` id never does).
    /// Returns whether a runner command actually ran.
    @discardableResult
    public func perform(_ action: RowAction, on ids: [String]) async -> Bool {
        // Opening a page runs nothing, so it works while busy.
        if action == .details {
            if let id = ids.first { showDetail(id) }
            return false
        }
        // So does opening the portal: it only asks the browser.
        if action == .openInPortal {
            openInPortal(ids)
            return false
        }
        guard !isBusy, saved?.snapshot.inventory != nil else { return false }
        let byId = itemRowsByID
        switch action {
        case .details, .openInPortal:
            return false
        case .chooseCopy:
            requestChooseCopy(RowPresenter.chooseCopyIDs(ids, rows: byId))
            return false
        case .removeDuplicate:
            return await removeDuplicate(ids)
        case .compareCopy:
            await compareCopy(ids)
            return false
        case .useCopy:
            requestUseCopy(ids)
            return false
        case .teamsFeature:
            // Teams offers live in Settings and Welcome: nothing opens from a row.
            return false
        case .manage:
            let eligible = ids.filter { byId[$0]?.actions.contains(.manage) == true }
            if eligible.isEmpty { return false }
            return await manage(ids: eligible)
        case .turnOn, .remove:
            let eligible = ids.filter { byId[$0]?.actions.contains(action) == true }
            guard !eligible.isEmpty else { return false }
            if action == .turnOn { return await turnOn(eligible) }
            return await remove(eligible)
        case .update, .finishInstall:
            let eligible = ids.filter { byId[$0]?.actions.contains(action) == true }
            let catalogIDs = Array(Set(marketPluginItemIDs(for: eligible).values)).sorted()
            guard !catalogIDs.isEmpty else { return false }
            // An update can add a hook or an MCP server, and finishing an install starts them in more clients:
            // either way the card (with the fresh plan) asks first and runs nothing until its button is used.
            openPluginCard(catalogIDs[0], intent: action == .update ? .update : .finishInstall)
            return false
        }
    }

    // MARK: Portal links (Teams mode)

    /// The portal's origin: the runner's registry when it is a `scenery.dev` https origin, else production.
    var portalRegistry: URL { PortalLinks.registry(from: status?.registry) }

    /// A portal page that is not about one item (Status, Settings and the links under the list).
    public func openPortal(_ page: PortalPage) {
        urlOpener(PortalLinks.url(for: page, registry: portalRegistry))
    }

    /// The first of these copies that offers "Open in portal".
    private func openInPortal(_ ids: [String]) {
        guard let inventory = saved?.snapshot.inventory else { return }
        let byId = itemRowsByID
        let items = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        guard let item = ids.sorted().compactMap({ id in byId[id]?.actions.contains(.openInPortal) == true ? items[id] : nil }).first
        else { return }
        urlOpener(PortalLinks.url(for: item, registry: portalRegistry))
    }

    /// The single entry point of "Choose a copy": opens the sheet for the copies still in the scan. With fewer
    /// than two left (the inventory changed), nothing opens and the scan is refreshed instead.
    public func requestChooseCopy(_ ids: [String]) {
        guard !ids.isEmpty, !isBusy, let items = saved?.snapshot.inventory.items else { return }
        let home = self.home
        let modified = copyModified
        guard let sheet = ChooseCopyPresentation.make(
            ids: ids, items: items, modified: { modified(ChooseCopyPresentation.expand($0.path, home: home)) })
        else {
            Task { await scan() }
            return
        }
        presentations.present(.chooseCopy(sheet))
    }

    public func cancelChooseCopy() { presentations.dismiss(.chooseCopy) }

    /// The diff a choose-a-copy sheet shows: the first copy of `ids` against the others, read-only. Teams mode asks
    /// `sync compare` about a held copy (it compares with the synced copy, or with the other held copies); free mode
    /// asks `local compare`. Any failure, refusal or empty comparison is `.unavailable`: the sheet works without
    /// it, and Keep never waits for this.
    public func compareCopies(ids: [String]) async -> CopyDiffState {
        guard let items = saved?.snapshot.inventory.items else { return .unavailable }
        let byID = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let copies = Set(ids).sorted().compactMap { byID[$0] }
        // Teams: the runner compares a held copy, never the synced one. Free mode: a copy Scenery has not taken
        // over (the managed copy is the one the others are compared with).
        let ask = isTeamsMode ? copies.first { !($0.sync?.state == .synced && $0.sync?.own == true) }
                              : copies.first { $0.state != .managed }
        guard copies.count >= 2, let ask else { return .unavailable }
        do {
            let result = isTeamsMode ? try await runner.compareCopy(id: ask.id)
                                     : try await runner.compareLocalCopy(id: ask.id)
            guard result.exitCode == 0 else { return .unavailable }
            // The line diffs are computed off the main actor (a 10,000-line file pair takes most of a second).
            let labels = byID.mapValues { ResultsSections.clientTitle($0.client) }
            let report = result.report
            let diff = await Task.detached(priority: .userInitiated) {
                CopyDiffPresentation.make(report, label: { labels[$0] })
            }.value
            guard let diff else { return .unavailable }
            return .ready(diff)
        } catch {
            return .unavailable
        }
    }

    private func itemPath(_ id: String) -> String? { saved?.snapshot.inventory.items.first { $0.id == id }?.path }

    /// Reveals that copy's folder in Finder. Nothing is run and the sheet stays.
    public func showCopyInFinder(_ id: String) {
        let path: String?
        switch shown {
        case .chooseCopy(let sheet)?: path = sheet.copies.first { $0.id == id }?.path
        case .conflict(let group)?: path = group.candidates.contains(id) ? itemPath(id) : nil
        case .compareCopy(let sheet)?: path = (sheet.hereID == id || sheet.others.contains { $0.id == id }) ? itemPath(id) : nil
        default: path = nil
        }
        guard let path else { return }
        reveal(path)
    }

    /// `scenery sync choose --keep <id>`: keeps that copy; the runner moves the other to the restore backups.
    public func keepCopy(_ id: String) async {
        guard !isBusy, case .chooseCopy(let sheet)? = shown, let kept = sheet.copies.first(where: { $0.id == id }),
              sheet.canKeep(kept) else { return }
        presentations.dismiss(.chooseCopy)
        await runKeep(sheet, kept: kept)
    }

    /// `sync choose --keep <kept>`, then the kept notice (Choose a copy and Remove duplicate).
    @discardableResult
    private func runKeep(_ sheet: ChooseCopyPresentation, kept: ChooseCopyPresentation.Candidate) async -> Bool {
        let id = kept.id
        var result: LocalCommandResult?
        let ran = await run(needsFile: false) { runner, _ in
            let r = try await runner.chooseCopy(keep: id)
            result = r
            return r
        }
        // Only a clean report of kept and set-aside copies becomes the kept notice; anything else
        // (a failure for one copy among them) stays in the summary, unhidden.
        guard let r = result, r.exitCode == 0,
              r.report.results.contains(where: { $0.id == id && $0.result == .kept }),
              r.report.results.allSatisfy({ $0.result == .kept || $0.result == .setAside }) else { return ran }
        lastSummary = nil
        let paths = r.report.setAside ?? []
        var text: String
        if !sheet.hasSeveralOthers {
            text = paths.first.map { Copy.format(.chooseCopyKept, kept.client, sheet.name, $0) }
                ?? Copy.format(.chooseCopyKeptNoPath, kept.client, sheet.name)
        } else if paths.isEmpty {
            text = Copy.format(.chooseCopyKeptManyNoPath, kept.client, sheet.name)
        } else if paths.count > 3 {
            text = Copy.format(.chooseCopyKeptManyCount, kept.client, sheet.name, paths.count)
        } else {
            text = Copy.format(.chooseCopyKeptMany, kept.client, sheet.name, paths.joined(separator: ", "))
        }
        // The one extra fact, from the app's own data: nothing finishes the change until the runner is back.
        await refreshStatus()
        if status?.daemonRunning == false { text += " " + Copy.text(.chooseCopyRunnerStopped) }
        actionMessage = text
        return ran
    }

    // MARK: Duplicates (Teams mode)

    /// The duplicate among these copies, from the rows on screen.
    func duplicate(_ ids: [String]) -> DuplicateCopies? { RowPresenter.duplicate(ids, rows: itemRowsByID) }

    /// "Remove duplicate": keeps the user's published copy in one click; the held copies go to the restore backups.
    @discardableResult
    public func removeDuplicate(_ ids: [String]) async -> Bool {
        guard !isBusy, let dup = duplicate(ids), dup.canRemove, let published = dup.publishedID,
              let items = saved?.snapshot.inventory.items,
              let sheet = ChooseCopyPresentation.make(ids: [published] + dup.heldIDs, items: items, modified: { _ in nil }),
              let kept = sheet.copies.first(where: { $0.id == published }) else { return false }
        return await runKeep(sheet, kept: kept)
    }

    /// "Compare…": `sync compare <held id>` (read-only), then the sheet; a refusal shows the runner's words.
    public func compareCopy(_ ids: [String]) async {
        guard !isBusy, let dup = duplicate(ids), let id = dup.compareID else { return }
        isBusy = true
        error = nil
        actionMessage = nil
        lastSummary = nil
        useCopyNotice = nil
        removeNotice = nil
        defer { isBusy = false }
        do {
            let r = try await runner.compareCopy(id: id)
            let report = r.report
            let made = await Task.detached(priority: .userInitiated) { ComparePresentation.make(report) }.value
            guard var sheet = made else {
                actionMessage = r.report.message.isEmpty ? Copy.text(.errorUnreadable) : r.report.message
                return
            }
            sheet.canRemoveDuplicate = dup.canRemove
            sheet.canUse = dup.canUse
            sheet.rowIDs = ids
            presentations.present(.compareCopy(sheet))
        } catch {
            self.error = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
        }
    }

    public func closeCompare() { presentations.dismiss(.compareCopy) }

    /// The compare sheet's "Remove duplicate".
    public func compareRemoveDuplicate() async {
        guard case .compareCopy(let sheet)? = shown, sheet.canRemoveDuplicate else { return }
        presentations.dismiss(.compareCopy)
        // It cannot be undone in the app: the confirmation opens once the sheet has closed.
        requestRemoveDuplicate(sheet.rowIDs)
    }

    /// The compare sheet's "Use this copy instead…": the confirmation opens once the sheet has closed.
    public func compareUseCopy() {
        guard case .compareCopy(let sheet)? = shown, sheet.canUse else { return }
        presentations.dismiss(.compareCopy)
        requestUseCopy(sheet.rowIDs)
    }

    /// "Use this copy instead…" always asks first; this only opens the confirmation.
    public func requestUseCopy(_ ids: [String]) {
        guard !isBusy, let dup = duplicate(ids), dup.canUse, let held = dup.compareID, let published = dup.publishedID,
              let item = saved?.snapshot.inventory.items.first(where: { $0.id == held }) else { return }
        presentations.present(.useCopyConfirm(UseCopyRequest(
            heldID: held, name: item.name, path: item.path, own: dup.own ?? false, publishedID: published)))
    }

    private func useCopyConfirmation(_ r: UseCopyRequest) -> Confirmation {
        Confirmation(title: Copy.format(.useCopyTitle, r.name),
                     message: Copy.format(r.own ? .useCopyBodyOwn : .useCopyBodyCatalog, r.path),
                     confirmLabel: Copy.text(.useCopyConfirm), cancelLabel: Copy.text(.cancel),
                     isIrreversible: true)
    }

    /// `sync choose --use <held id>`: the runner backs both copies up, then this copy's content becomes the skill's.
    /// Only a clean `used` + `replaced` report becomes the notice; a refusal or failure stays in the summary as
    /// the runner worded it.
    public func confirmUseCopy(_ r: UseCopyRequest) async {
        presentations.dismiss(.useCopyConfirm)
        var result: LocalCommandResult?
        await run(needsFile: false) { runner, _ in
            let x = try await runner.useCopy(id: r.heldID)
            result = x
            return x
        }
        guard let x = result, x.exitCode == 0, x.report.results.contains(where: { $0.result == .used }),
              x.report.results.allSatisfy({ $0.result == .used || $0.result == .replaced }) else { return }
        lastSummary = nil
        let own = x.report.own ?? r.own
        useCopyNotice = UseCopyNotice(lines: x.report.results.map(\.message).filter { !$0.isEmpty },
                                      backups: x.report.setAside ?? [], portalItemID: own ? nil : r.publishedID)
    }

    /// Shows a backup folder the runner named in Finder. Nothing is run.
    public func showBackupInFinder(_ path: String) {
        reveal(path)
    }

    /// A detail page's "Show in Finder" beside one copy's (`~`-masked) path. Nothing is run.
    public func showPathInFinder(_ path: String) {
        reveal(path)
    }

    /// The Use this copy notice's "Open in portal" (a catalog skill's branch is submitted for review there).
    public func openUseCopyPortal() {
        guard let id = useCopyNotice?.portalItemID else { return }
        openInPortal([id])
    }

    /// Inventory id -> catalog item id, for the whole market plugins among these inventory items.
    func marketPluginItemIDs(for ids: [String]) -> [String: String] {
        guard marketplaceVisible, let items = saved?.snapshot.inventory.items else { return [:] }
        var out: [String: String] = [:]
        for item in items where ids.contains(item.id) && RowPresenter.isSharedPlugin(item) {
            if let catalogID = item.source?.itemId { out[item.id] = catalogID }
        }
        return out
    }

    /// The text of the confirmation shown before a Remove. In Teams mode the skill can be added again from the
    /// portal; in free mode a backup is kept.
    /// The Remove sheet's title names what goes: "Remove github?", "Remove 3 tools?"; Teams mode adds "from this
    /// Mac", since the tool stays in the portal.
    public func confirmRemoveTitle(_ ids: [String]) -> String {
        let (tools, name) = removedTools(ids)
        let teams = wayBack(ids) == .portal
        if tools == 1, let name { return Copy.format(teams ? .removeTitleOneTeams : .removeTitleOne, name) }
        return Copy.format(teams ? .removeTitleManyTeams : .removeTitleMany, tools)
    }

    public func confirmRemove(_ ids: [String]) -> String {
        let (tools, name) = removedTools(ids)
        let (one, many): (CopyKey, CopyKey)
        let way = wayBack(ids)
        switch way {
        case .portal: (one, many) = (.removeConfirmOneTeams, .removeConfirmManyTeams)
        case .archive: (one, many) = (.removeConfirmOne, .removeConfirmMany)
        case .marketplace: (one, many) = (.removeConfirmMarketOne, .removeConfirmMarketMany)
        case .mixed: (one, many) = (.removeConfirmMixedMany, .removeConfirmMixedMany)
        }
        // The title names the tool or the count; the message says what happens.
        if tools == 1, name != nil, one != .removeConfirmMixedMany {
            let text = Copy.text(one)
            if way == .portal, let extra = bundledPartsSentence(ids) { return text + " " + extra }
            return text
        }
        return Copy.text(many)
    }

    /// A plugin's confirmation also says what came with it: its skills and MCP servers go too. Named when there
    /// are three or fewer, counted otherwise; nil for anything that is not a plugin with parts.
    private func bundledPartsSentence(_ ids: [String]) -> String? {
        guard let item = saved?.snapshot.inventory.items.first(where: { ids.contains($0.id) && $0.kind == .plugin }),
              let parts = item.parts else { return nil }
        let names = parts.skills + parts.mcpServers
        if names.isEmpty { return nil }
        if names.count <= 3 { return Copy.format(.removeConfirmPluginNamed, names.joined(separator: Copy.text(.listComma))) }
        return Copy.format(.removeConfirmPluginCount, names.count)
    }

    /// How many tools these copies are (copies of one tool are one tool to the user), and the name when it is one.
    func removedTools(_ ids: [String]) -> (count: Int, name: String?) {
        let tools = saved.map { ResultsSections.toolCount(ids, in: $0.snapshot.inventory) } ?? ids.count
        guard tools == 1, let first = ids.first else { return (tools, nil) }
        return (1, saved?.snapshot.inventory.items.first { $0.id == first }?.name ?? ActionSummarizer.displayName(first))
    }

    /// Where a removed tool can be found again: the portal (Teams), the Archive, or the Marketplace (a skill or
    /// plugin installed from a repository; it is in the Archive only when it was edited, so that is not promised).
    enum WayBack { case portal, archive, marketplace, mixed }

    /// The way back for these copies, from the saved scan.
    func wayBack(_ ids: [String]) -> WayBack {
        if isTeamsMode { return .portal }
        let items = saved?.snapshot.inventory.items.filter { ids.contains($0.id) } ?? []
        let market = items.filter { $0.source != nil || RowPresenter.isSharedPlugin($0) }
        if market.isEmpty { return .archive }
        return market.count == items.count ? .marketplace : .mixed
    }

    /// The notice a clean Remove of these copies shows, worked out before the run (the rows are gone after it).
    func removedNotice(_ ids: [String]) -> RemoveNotice {
        let (tools, name) = removedTools(ids)
        let way = wayBack(ids)
        let one = tools == 1 && name != nil
        switch way {
        case .portal:
            return RemoveNotice(text: one ? Copy.format(.removedTeamsOne, name ?? "") : Copy.format(.removedTeamsMany, tools),
                                link: .portal, page: RemoveNotice.portalPage(for: removedItems(ids)))
        case .archive:
            return RemoveNotice(text: one ? Copy.format(.removedOne, name ?? "") : Copy.format(.removedMany, tools),
                                link: .archive)
        case .marketplace:
            return RemoveNotice(text: one ? Copy.format(.removedMarketOne, name ?? "") : Copy.format(.removedMarketMany, tools),
                                link: nil)
        case .mixed:
            return RemoveNotice(text: Copy.format(.removedMixedMany, tools), link: .archive)
        }
    }

    /// The Remove notice's portal button: the user's own skills when only those were removed, else the catalog.
    public func openRemovedInPortal() { openPortal(removeNotice?.page ?? .mySkills) }

    private func removedItems(_ ids: [String]) -> [InventoryItem] {
        saved?.snapshot.inventory.items.filter { ids.contains($0.id) } ?? []
    }

    /// A Remove whose way back is the Archive can be undone from the row (Undo runs Add back), so it runs at
    /// once; every other Remove (Teams, the Marketplace, a mix) cannot and asks first.
    public func requestRemove(_ ids: [String]) async {
        guard !isBusy, !ids.isEmpty else { return }
        if removeIsUndoable(ids) {
            await perform(.remove, on: ids)
        } else {
            presentations.present(.removeConfirm(ids))
        }
    }

    /// The Remove of these copies can be undone in the app: the tools go to the Archive (free mode, no tool from
    /// the Marketplace).
    public func removeIsUndoable(_ ids: [String]) -> Bool { !ids.isEmpty && wayBack(ids) == .archive }

    /// The Remove button's title: "Remove" when it runs at once, "Remove…" when a confirmation follows.
    public func removeTitle(_ ids: [String]) -> String {
        Copy.text(removeIsUndoable(ids) ? .remove : .removeEllipsis)
    }

    /// Yes to the Remove confirmation. The view passes the ids it showed.
    public func confirmPendingRemove(_ shownIds: [String]? = nil) async {
        guard let ids = shownIds ?? pendingRemove else { return }
        let wasBulk = pendingBulkRemove
        pendingBulkRemove = false
        presentations.dismiss(.removeConfirm)
        let ran = await perform(.remove, on: ids)
        if wasBulk { finishRemove(ran) }
    }

    public func cancelRemove() {
        pendingBulkRemove = false
        presentations.dismiss(.removeConfirm)
    }

    // MARK: Confirmations (Remove, Restore, Status-screen restore)

    /// What a confirmation sheet shows, or nil for any other presentation.
    public func confirmation(for p: Presentation) -> Confirmation? {
        switch p {
        case .removeConfirm(let ids):
            return Confirmation(title: confirmRemoveTitle(ids), message: confirmRemove(ids),
                                confirmLabel: Copy.text(.removeConfirmButton), cancelLabel: Copy.text(.cancel))
        case .restoreConfirm:
            return Confirmation(title: Copy.text(.restoreConfirmTitle), message: Copy.text(.restoreConfirmBody),
                                confirmLabel: Copy.text(.restoreConfirmButton), cancelLabel: Copy.text(.cancel))
        case .statusRestoreConfirm:
            return Confirmation(title: Copy.text(.restoreConfirmTitle), message: Copy.text(.statusRestoreConfirmBody),
                                confirmLabel: Copy.text(.restoreConfirmButton), cancelLabel: Copy.text(.cancel))
        case .restartRunnerConfirm:
            return Confirmation(title: Copy.text(.restartConfirmTitle), message: Copy.text(.restartConfirmBody),
                                confirmLabel: Copy.text(.restartConfirmButton), cancelLabel: Copy.text(.cancel),
                                isIrreversible: false)
        case .signOutConfirm:
            return signOutConfirmation
        case .removeRepositoryConfirm(let id):
            return Confirmation(title: Copy.format(.removeRepositoryTitle, id), message: Copy.text(.removeRepositoryBody),
                                confirmLabel: Copy.text(.removeConfirmButton), cancelLabel: Copy.text(.cancel))
        case .useCopyConfirm(let r):
            return useCopyConfirmation(r)
        case .manageConfirm(let ids):
            return manageConfirmation(ids)
        case .turnOnConfirm(let ids):
            return turnOnConfirmation(ids)
        case .removeDuplicateConfirm(let ids):
            return removeDuplicateConfirmation(ids)
        case .marketUninstallConfirm(let ids):
            return marketUninstallConfirmation(ids)
        case .marketUpdateConfirm(let r):
            return marketUpdateConfirmation(r)
        case .addBackConfirm(let ids):
            return addBackConfirmation(ids)
        case .installFindings(let items):
            return Confirmation.installAnyway(names: items.map(\.name))
        default:
            return nil
        }
    }

    /// The user's answer to a confirmation sheet. Only an explicit
    /// `.confirm` (the destructive button) runs anything.
    public func answer(_ choice: ConfirmationChoice, to p: Presentation) async {
        switch (p, choice) {
        case (.removeConfirm(let ids), .confirm): await confirmPendingRemove(ids)
        case (.removeConfirm, .cancel): cancelRemove()
        case (.restoreConfirm, .confirm): await confirmPendingRestore()
        case (.restoreConfirm, .cancel): cancelRestore()
        case (.statusRestoreConfirm, .confirm): await runFullRunnerRestore()
        case (.statusRestoreConfirm, .cancel): cancelFullRunnerRestore()
        case (.restartRunnerConfirm, .confirm): await restartRunner()
        case (.restartRunnerConfirm, .cancel): cancelRestart()
        case (.signOutConfirm, .confirm): await signOut()
        case (.signOutConfirm, .cancel): cancelSignOut()
        case (.removeRepositoryConfirm(let id), .confirm): await confirmRemoveRepository(id)
        case (.removeRepositoryConfirm, .cancel): presentations.dismiss(.removeRepositoryConfirm)
        case (.useCopyConfirm(let r), .confirm): await confirmUseCopy(r)
        case (.useCopyConfirm, .cancel): presentations.dismiss(.useCopyConfirm)
        case (.manageConfirm(let ids), .confirm):
            presentations.dismiss(.manageConfirm)
            await perform(.manage, on: ids)
        case (.turnOnConfirm(let ids), .confirm):
            presentations.dismiss(.turnOnConfirm)
            await perform(.turnOn, on: ids)
        case (.removeDuplicateConfirm(let ids), .confirm):
            presentations.dismiss(.removeDuplicateConfirm)
            await removeDuplicate(ids)
        case (.marketUninstallConfirm(let ids), .confirm):
            presentations.dismiss(.marketUninstallConfirm)
            await uninstall(ids)
        case (.marketUpdateConfirm(let r), .confirm):
            presentations.dismiss(.marketUpdateConfirm)
            await runUpdate(r)
        case (.addBackConfirm(let ids), .confirm):
            presentations.dismiss(.addBackConfirm)
            await runAddBack(ids)
        case (let p, .cancel) where Self.asksFirst.contains(p.kind):
            presentations.dismiss(p.kind)
        default: break
        }
    }

    // MARK: Restore original setup

    /// Shown unless the last known presence is a full runner (which refuses).
    public var restoreAvailable: Bool { managementAllowed }

    /// Restore always asks first: this only records that it is waiting.
    public func requestRestore() {
        guard !isBusy else { return }
        presentations.present(.restoreConfirm)
    }

    public func cancelRestore() { presentations.dismiss(.restoreConfirm) }

    public func confirmPendingRestore() async {
        presentations.dismiss(.restoreConfirm)
        // Asked for from Settings: the report shows in the main window.
        onShowMainWindow?()
        await restore()
    }

    /// `scenery local restore --json`, after the confirm dialog. A success
    /// deletes the saved scan and the app's state (a pending lead stays); a
    /// refusal, a failure or a thrown error deletes nothing.
    public func restore() async {
        guard !isBusy else { return }
        isBusy = true
        error = nil
        actionMessage = nil
        defer { isBusy = false }
        restoreInterrupted = false
        let result: LocalCommandResult
        // Whatever the restore did, the Archive is read again when its page is next opened.
        forgetArchive()
        do {
            result = try await runner.restore()
        } catch {
            // The runner may have restored some items before it failed: show
            // fresh rows and say the restore may be partly done.
            let failure = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
            restoreReport = nil
            if let fresh = try? await runner.inventory() { adopt(fresh) }
            self.error = failure
            errorFromAdoption = false
            restoreInterrupted = true
            // Even a restore that may be partly done adopts nothing until Get started is pressed again.
            route = .welcome
            return
        }
        lastPresence = result.report.presence
        if RestoreReportBuilder.isRefused(result) {
            actionMessage = Copy.text(.restoreRefused)
            route = saved == nil ? .welcome : .results
            await refreshStatus()
            return
        }
        let report = RestoreReportBuilder.make(result)
        if report.nothingToRestore {
            // Nothing changed: keep the saved scan and state.
            actionMessage = Copy.text(.restoreNothing)
            restoreReport = nil
            route = saved == nil ? .welcome : .results
            return
        }
        restoreReport = report
        route = .restoreReport
        if report.failures.isEmpty {
            try? scans.delete()
            try? appState.delete()
            saved = nil
            saveFailed = false
            forgetAdoption()
            forgetMarket()
            lastSummary = nil
            lastPresence = nil
        }
    }

    /// "Done" on the restore report: the next screen is Welcome, whether the restore was whole or
    /// partial, so nothing adopts again until the user presses Get started.
    public func finishRestore() {
        restoreReport = nil
        route = .welcome
    }

    /// "Close" after a partial failure: refreshes the saved scan (some items may have been restored)
    /// without adopting anything, then shows Welcome.
    public func backToResults() async {
        if !isBusy, saved != nil, let fresh = try? await runner.inventory() { adopt(fresh) }
        finishRestore()
    }

    /// The error banner's Retry: a restore that was cut short runs the restore again; a failed
    /// adoption run runs the adoption again; anything else (Enable, Disable, Remove, Manage)
    /// is a plain scan.
    public func retry() async {
        if restoreInterrupted { await restore() }
        else if errorFromAdoption { await adoptAll() }
        else { await scan() }
    }

    // MARK: Enable sync

    /// Opens the Enable screen (from Results or the teams prompt).
    public func openEnable() {
        guard let handover, !isBusy, enableVisible else { return }
        enable = EnableModel(client: handover, bundleURL: bundleURL, home: home, records: enableRecords)
        route = .enableSync
    }

    /// The Enable screen's "Request a demo": back to the scan, then the form.
    public func requestDemoFromEnable() {
        closeEnable()
        openLeadForm(demo: true)
    }

    /// Install the agent and sign in. Success shows Status; any failure
    /// stays on the Enable screen with free mode unchanged.
    public func signInForSync() async {
        await signInForSyncRun()
        // Teams mode begins with a list: with no saved scan its first scan starts now.
        if enable?.phase == .done, saved == nil, !isBusy { await scan() }
    }

    private func signInForSyncRun() async {
        guard let enable, !isBusy else { return }
        isBusy = true
        defer { isBusy = false }
        await enable.signIn()
        if enable.phase == .done {
            handedOver = true
            leftoverAgent = false
            // Teams mode begins here: the menu bar item appears and the app starts at login.
            loginItem.set(true)
            // A notice about having signed out is no longer true.
            launchNotice = nil
            status = enable.finalStatus ?? status
            route = .results
        } else {
            await refreshStatus()
            // An agent of the app's that could not be removed stays
            // recorded; free mode carries on around it.
            leftoverAgent = enableRecords.load()?.appInstalledAgent == true
        }
    }

    public func cancelEnable() { enable?.cancel() }

    /// Quit or window close: stops a running sign-in and waits (bounded)
    /// for its undo, then waits (bounded) for a running runner command.
    /// Returns whether nothing is left running; if it is not, the
    /// launch-time rule cleans up next time.
    public func prepareToQuit(enableTimeout: TimeInterval, commandTimeout: TimeInterval) async -> Bool {
        if signInAgainRunning {
            cancelSignInAgain()
            let deadline = Date().addingTimeInterval(enableTimeout)
            while signInAgainRunning && Date() < deadline {
                try? await Task.sleep(nanoseconds: 20_000_000)
            }
        }
        if let enable, enable.isRunning {
            enable.cancel()
            let deadline = Date().addingTimeInterval(enableTimeout)
            while enable.isRunning && Date() < deadline {
                try? await Task.sleep(nanoseconds: 20_000_000)
            }
        }
        // A `local` command (manage, restore...) is left to finish, with
        // the app's own steps after it: killing it mid-way leaves work for
        // the runner to recover.
        let deadline = Date().addingTimeInterval(commandTimeout)
        while isBusy && Date() < deadline {
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        return !isBusy && enable?.isRunning != true && !signInAgainRunning
    }

    /// Whether quitting now would cut a sign-in or a runner command short.
    public var hasWorkRunning: Bool { isBusy || enable?.isRunning == true || signInAgainRunning }

    /// Back from the Enable screen (not while it runs).
    public func closeEnable() {
        guard enable?.isRunning != true else { return }
        enable = nil
        route = saved == nil ? .welcome : .results
    }

    // MARK: Restore when a full runner is installed

    public func requestFullRunnerRestore() {
        guard !isBusy, restoreOnFullRunnerVisible else { return }
        presentations.present(.statusRestoreConfirm)
    }

    public func cancelFullRunnerRestore() { presentations.dismiss(.statusRestoreConfirm) }

    /// `scenery uninstall --yes` (never `local restore`, which refuses here).
    /// Its plain output and exit code are shown; exit 0 deletes the saved
    /// scan and the app state.
    public func runFullRunnerRestore() async {
        presentations.dismiss(.statusRestoreConfirm)
        guard let handover, !isBusy, restoreOnFullRunnerVisible else { return }
        // Asked for from Settings: the restore has a page of its own in the main window while it runs, and what
        // the runner printed shows on it. A failure to run it returns to where the user was.
        let routeBefore = route
        route = .uninstallOutcome
        onShowMainWindow?()
        isBusy = true
        defer { isBusy = false }
        error = nil
        actionMessage = nil
        do {
            let out = try await handover.fullUninstall()
            let parts = [out.stdout, out.stderr]
                .map { String(decoding: $0, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
            let code = out.terminatedBySignal ? 128 + out.exitCode : out.exitCode
            uninstallOutcome = UninstallOutcome(exitCode: code, text: parts.joined(separator: "\n\n"))
            if code != 0 {
                // It may have restored part of the setup: show fresh rows and say so.
                actionMessage = Copy.text(.statusRestoreFailed)
                if saved != nil, let fresh = try? await runner.inventory() { adopt(fresh) }
            }
            if code == 0 {
                // The agent is gone with the uninstall: nothing left for the record to say.
                try? enableRecords.clear()
                try? scans.delete()
                try? appState.delete()
                saved = nil
                saveFailed = false
                forgetAdoption()
                forgetMarket()
                lastSummary = nil
                lastPresence = nil
                handedOver = false
                loginItem.set(false)
            }
        } catch {
            self.error = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
            route = routeBefore == .uninstallOutcome ? (saved == nil ? .welcome : .results) : routeBefore
        }
        await refreshStatus()
    }

    /// The restore is running and has printed nothing yet: its page shows a busy state, never Welcome.
    public var restoreRunning: Bool { route == .uninstallOutcome && uninstallOutcome == nil }

    /// Closes the uninstall output and goes where the launch rule says.
    public func closeUninstallOutcome() {
        uninstallOutcome = nil
        route = LaunchRouter.route(status: status, saved: saved, teamsMode: status?.hasRunner == true)
        // A runner remains and the restore removed the saved scan: the list scans, as at launch.
        if route == .results, saved == nil { firstScanTask = Task { await scanIfListHasNoScan() } }
    }

    /// After a restore: no report, no remembered choices, nothing skipped.
    private func forgetAdoption() {
        adoptionReport = nil
        skippedByAuto = [:]
        removedRows = []
    }

    public func dismissSummary() {
        lastSummary = nil
        actionMessage = nil
        useCopyNotice = nil
        removeNotice = nil
        addBackNotice = nil
    }

    /// One runner command at a time. Runs it, shows what happened, rescans
    /// and saves. A thrown `RunnerError` leaves the saved scan alone.
    /// Returns whether the command ran (false: nothing was run, or the runner threw).
    @discardableResult
    /// `quiet`: a result the caller shows in its own way (a removed row with Undo); no summary notice is shown
    /// for it, not even while the rescan runs.
    func run(needsFile: Bool, quiet: ((LocalCommandResult) -> Bool)? = nil,
                     _ command: (RunnerClient, URL?) async throws -> LocalCommandResult) async -> Bool {
        guard !isBusy else { return false }
        isBusy = true
        error = nil
        errorFromAdoption = false
        restoreInterrupted = false
        actionMessage = nil
        useCopyNotice = nil
        removeNotice = nil
        addBackNotice = nil
        defer { isBusy = false }
        var file: URL?
        if needsFile {
            guard let f = fileForManage() else { return false }
            file = f
        }
        let result: LocalCommandResult
        do {
            result = try await command(runner, file)
        } catch {
            // The runner may have changed things before it failed: show the
            // error, then rescan.
            let failure = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
            if let fresh = try? await runner.inventory() { adopt(fresh) }
            self.error = failure
            return false
        }
        lastPresence = result.report.presence
        var summary = ActionSummarizer.summarize(result, teamsMode: isTeamsMode)
        if let again = resolvingConflict, summary.conflicts.contains(again) {
            summary = ActionSummarizer.settingAside(again, in: summary)
        }
        let shown = !(quiet?(result) ?? false)
        lastSummary = shown ? summary : nil
        do {
            adopt(try await runner.inventory())
        } catch let e as RunnerError {
            error = e
        } catch {
            self.error = .launchFailed(error.localizedDescription)
        }
        if !summary.conflicts.isEmpty {
            conflictQueue = summary.conflicts
        }
        // Shown after whatever is up now (a form opened before the run).
        presentations.removeQueued(.conflict)
        if let next = conflictQueue.first(where: \.isChoosable) {
            // The sheet asks about these copies: no notice behind it says the same.
            if shown { lastSummary = ActionSummarizer.withoutChoosableConflicts(summary) }
            presentations.present(.conflict(next))
        }
        return true
    }

    /// The file to hand to `manage --from`. When the last save failed the
    /// stored URL may be old or missing, so the scan on screen is written
    /// again first; if that fails nothing is run.
    private func fileForManage() -> URL? {
        guard let current = saved else {
            actionMessage = Copy.text(.actionNoFile)
            return nil
        }
        if !saveFailed { return current.fileURL }
        do {
            let fresh = try scans.save(current.snapshot)
            saved = fresh
            saveFailed = false
            return fresh.fileURL
        } catch {
            actionMessage = Copy.text(.actionNoFileSave)
            return nil
        }
    }
}

/// A Sync now that did not work: one typed line, and the runner's own words when it gave any.
public struct SyncNotice: Equatable {
    public let text: String
    public let detail: String?
}
