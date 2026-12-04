import Foundation

public enum SelectionState: Equatable { case none, some, all }

/// One bulk action on the ticked rows: what it is and how many ticked rows it applies to.
public struct BulkAction: Equatable, Identifiable {
    public enum Kind: CaseIterable, Equatable {
        case manage, disable, enable, remove

        var rowAction: RowAction {
            switch self {
            case .manage: return .manage
            case .disable: return .turnOff
            case .enable: return .turnOn
            case .remove: return .remove
            }
        }
    }
    public let kind: Kind
    public let count: Int
    public var id: Kind { kind }
    /// "Manage", "Disable", "Enable" or "Remove".
    public var label: String {
        switch kind {
        case .manage: return Copy.text(.manage)
        case .disable: return Copy.text(.disable)
        case .enable: return Copy.text(.enable)
        case .remove: return Copy.text(.remove)
        }
    }
    /// With the count, for the button: "Disable (2)".
    public var title: String { Copy.format(.bulkTitle, label, count) }
}

public enum UpgradeReason: Equatable { case mcp(name: String), shareWithTeam(name: String) }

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

public enum ToolbarTrailing: Equatable { case status, enableSync }

public enum Route: Equatable { case welcome, results, restoreReport, status, enableSync }

/// What `scenery uninstall --yes` printed (it has no `--json`).
public struct UninstallOutcome: Equatable {
    public let exitCode: Int32
    public let text: String
}

/// What the window shows and the one runner command that may run at a time.
@MainActor
public final class AppModel: ObservableObject {
    @Published public private(set) var route: Route = .welcome
    @Published public private(set) var saved: SavedScan? { didSet { pruneToCurrentScan() } }
    @Published public private(set) var isBusy = false
    /// The last scan is on screen but could not be written to disk.
    @Published public private(set) var saveFailed = false
    @Published public var error: RunnerError?
    /// The user has answered the post-scan question (any answer); saved in app-state.json.
    @Published public private(set) var questionAnswered = false
    /// The sidebar row on the results screen. Not saved; every launch starts on All.
    @Published public var sidebarSelection: SidebarCategory = .all {
        didSet {
            pruneSelection()
            // Picking a category always shows the table of it.
            detailItemID = nil
        }
    }
    /// The ticked rows (ids). Not saved. Cleared by a scan and after a bulk action,
    /// pruned to rows still listed after anything else changes the scan or the sidebar filter.
    @Published public private(set) var selection: Set<String> = []
    /// The item whose detail page is open (a page, not a sheet). Not saved.
    @Published public private(set) var detailItemID: String?
    /// Set while the flagged confirm belongs to a bulk Manage: exactly the ids it will manage.
    public private(set) var pendingManageIDs: [String]?
    /// The pending ids came from ticked rows (so a confirmed run clears the ticks).
    private var pendingManageFromSelection = false
    private var pendingBulkRemove = false
    @Published public private(set) var lastSummary: ActionSummary?
    /// The one sheet on screen, and what waits to be shown next.
    public let presentations: PresentationCoordinator
    /// A message for a failed action that is not a runner error.
    @Published public private(set) var actionMessage: String?
    /// The report of the last restore, shown on the restore screen.
    @Published public private(set) var restoreReport: RestoreReportModel?
    /// The last restore threw (it may be partly done): the banner says so and retries Restore.
    @Published public private(set) var restoreInterrupted = false
    /// Presence from the last `scenery local` report (or status, later).
    private var lastPresence: Presence? { didSet { pruneSelection() } }
    private var conflictQueue: [ConflictGroup] = []

    private let runner: RunnerClient
    private let scans: ScanStore
    private let appState: AppStateStore
    private let leads: LeadSending?
    private let pendingLeads: PendingLeadStore?
    private let reportDestination: ReportDestination?
    private let appVersion: String
    private let machineName: () -> String?
    private var retriedPendingLeads = false
    private let handover: HandoverClient?
    private let bundleURL: URL
    private let home: URL
    private let registry: URL
    private let enableRecords: EnableRecordStore
    private let fallbackStatus: RunnerStatusSource?
    private let statusTimeout: UInt64
    /// The app's own agent from an unfinished sign-in could not be removed
    /// at launch: free mode carries on and the next launch tries again.
    private var leftoverAgent = false { didSet { pruneSelection() } }

    /// One line shown at launch (an unfinished earlier sign-in).
    @Published public private(set) var launchNotice: String?

    /// The runner's status, read at launch (nil: free mode, or it could not be read).
    @Published public private(set) var status: RunnerStatus? { didSet { pruneSelection() } }
    /// Sync was turned on in this session (management is then the runner's).
    @Published public private(set) var handedOver = false { didSet { pruneSelection() } }
    /// Nothing is shown until the launch status check is done.
    @Published public private(set) var isStarting = true
    /// The Enable screen, while it is open.
    @Published public private(set) var enable: EnableModel?
    /// The output of the last `scenery uninstall --yes`.
    @Published public private(set) var uninstallOutcome: UninstallOutcome?

    @Published public private(set) var isSubmittingLead = false

    public init(runner: RunnerClient, scans: ScanStore, appState: AppStateStore,
                registry: URL = AppConfig.defaultRegistry,
                leads: LeadSending? = nil, pendingLeads: PendingLeadStore? = nil,
                reportDestination: ReportDestination? = nil, appVersion: String = "dev",
                machineName: @escaping () -> String? = { nil }, handover: HandoverClient? = nil,
                bundleURL: URL = Bundle.main.bundleURL,
                home: URL = FileManager.default.homeDirectoryForCurrentUser,
                enableRecords: EnableRecordStore? = nil, fallbackStatus: RunnerStatusSource? = nil,
                statusTimeout: UInt64 = 5_000_000_000,
                presentations: PresentationCoordinator? = nil) {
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
    }

    /// A confirm sheet is gone by any path: what it was waiting for is forgotten.
    private func presentationEnded(_ p: Presentation) {
        switch p.kind {
        case .flaggedConfirm:
            pendingManageIDs = nil
            pendingManageFromSelection = false
        case .removeConfirm:
            pendingBulkRemove = false
        default:
            break
        }
    }

    // MARK: What is on screen (read from the coordinator)

    private var shown: Presentation? { presentations.current?.presentation }

    /// The flagged-items confirm before "Manage all".
    public var confirmFlagged: [RowPresentation]? {
        if case .flaggedConfirm(let rows) = shown { return rows } else { return nil }
    }

    /// The "part of Scenery for teams" sheet.
    public var upgradePrompt: UpgradeReason? {
        if case .upgrade(let r) = shown { return r } else { return nil }
    }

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

    /// Waiting for the user's yes to Restore on the Status screen.
    public var pendingStatusRestore: Bool { shown == .statusRestoreConfirm }

    /// Names the registry when it is not production (Enable screen, lead form).
    public var registryNotice: String? {
        registry == AppConfig.defaultRegistry ? nil : Copy.format(.registryNotice, registry.absoluteString)
    }

    /// Asks the runner's status (an error counts as free mode), loads the
    /// saved scan without running the scan, and picks the first screen.
    public func start() async {
        saved = scans.load()
        questionAnswered = appState.load().questionAnswered
        status = await readStatus()
        await finishLeftoverEnable()
        route = leftoverAgent ? (saved == nil ? .welcome : .results) : LaunchRouter.route(status: status, saved: saved)
        isStarting = false
        Task { await retryPendingLeads() }
    }

    /// An Enable that never finished (quit, crash): when the runner says it
    /// is not signed in, the agent the app installed is removed and free mode
    /// carries on; when it is signed in, the record is simply cleared. When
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
        if known.signedIn {
            try? enableRecords.clear()
            return
        }
        switch (try? await handover.removeAgentAfterFailedSignIn())?.outcome {
        case .removed:
            try? enableRecords.clear()
            launchNotice = Copy.text(.enableLeftoverRemoved)
            status = await readStatus()
        case .nothingToRemove:
            try? enableRecords.clear()
            launchNotice = Copy.text(.enableLeftoverNothing)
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

    private func refreshStatus() async {
        status = await readStatus()
    }

    // MARK: Existing installs

    /// Free-mode Manage, skill Disable and Remove, and the post-scan
    /// question. Off under a full runner (from status or the last report).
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

    /// The runner version this app bundles (the app and its helper share it), for the Status screen.
    public var bundledRunnerVersion: String { appVersion }

    /// The results table is on screen (not Welcome, not another screen). The
    /// sidebar and the toolbar's Status / Enable sync buttons show only then.
    public var resultsShowing: Bool { !isStarting && route == .results && saved != nil }

    /// A sheet or alert is on screen, closing or about to show.
    public var presentationActive: Bool { !presentations.isIdle }

    /// Refresh (button and menu item): on the results screen, nothing running, no sheet showing.
    public var canScanAgain: Bool { resultsShowing && !isBusy && !presentationActive }

    /// The toolbar's trailing button: Enable sync when it is offered, else Status when management is off.
    public var toolbarTrailing: ToolbarTrailing? {
        guard resultsShowing else { return nil }
        if enableVisible { return .enableSync }
        if !managementAllowed { return .status }
        return nil
    }

    /// The View menu items for those buttons: the same rule, and nothing running, no sheet showing.
    public func canUse(_ trailing: ToolbarTrailing) -> Bool {
        toolbarTrailing == trailing && !isBusy && !presentationActive
    }

    /// "Enable sync with Scenery" (otherwise the Status button).
    public var enableVisible: Bool { handover != nil && managementAllowed }

    public var restoreOnStatusVisible: Bool { LaunchRouter.restoreOnStatusVisible(status) }

    public func showStatus() {
        guard !isBusy else { return }
        route = .status
        Task { await refreshStatus() }
    }

    /// Scans, saves, and shows the results. A failure leaves the previous
    /// scan as it was and sets `error`.
    public func scan() async {
        guard !isBusy else { return }
        isBusy = true
        error = nil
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

    private func adopt(_ snapshot: InventorySnapshot) {
        do {
            saved = try scans.save(snapshot)
            saveFailed = false
        } catch {
            saved = SavedScan(snapshot: snapshot, fileURL: scans.fileURL)
            saveFailed = true
        }
    }

    // MARK: Selection and bulk actions

    /// Ids of the listed rows (under the sidebar filter) that support at least one bulk
    /// action (manage, disable, enable, remove). Rows that only offer the Teams upgrade are not selectable.
    public var selectableIDs: [String] {
        let bulk: [RowAction] = BulkAction.Kind.allCases.map(\.rowAction)
        return visibleRows.filter { row in row.actions.contains(where: bulk.contains) }.map(\.id)
    }

    private var visibleRows: [RowPresentation] {
        guard let inventory = saved?.snapshot.inventory else { return [] }
        return ResultsSections.make(inventory, category: sidebarSelection, managementAllowed: managementAllowed,
                                    actionsAllowed: rowActionsAllowed).flatMap(\.rows)
    }

    /// For the header checkbox: none, some (a mix) or all selectable rows ticked.
    public var selectionState: SelectionState {
        let selectable = Set(selectableIDs)
        let n = selection.intersection(selectable).count
        if n == 0 { return .none }
        return n == selectable.count ? .all : .some
    }

    /// Ticks or unticks a row that offers an action; any other id is ignored.
    public func toggleSelection(_ id: String) {
        if selection.contains(id) { selection.remove(id) }
        else if selectableIDs.contains(id) { selection.insert(id) }
    }

    /// Ticks every selectable row listed under the current sidebar filter.
    public func selectAll() { selection.formUnion(selectableIDs) }

    public func selectNone() { selection = [] }

    private func pruneSelection() {
        guard !selection.isEmpty else { return }
        let keep = Set(selectableIDs)
        let pruned = selection.intersection(keep)
        if pruned != selection { selection = pruned }
    }

    private func pruneToCurrentScan() {
        pruneSelection()
        if let id = detailItemID, ResultsSections.visible(saved?.snapshot.inventory ?? Inventory(schema: 1, runnerVersion: "", scannedAt: "", items: []))
            .items.contains(where: { $0.id == id }) == false {
            detailItemID = nil
        }
    }

    /// The bulk actions that apply to the ticked rows, in the order Manage,
    /// Disable, Enable, Remove, each with how many ticked rows support it.
    /// An action no ticked row supports is not listed.
    public var bulkActions: [BulkAction] {
        BulkAction.Kind.allCases.compactMap { kind in
            let n = bulkIDs(kind).count
            return n == 0 ? nil : BulkAction(kind: kind, count: n)
        }
    }

    private func bulkIDs(_ kind: BulkAction.Kind) -> [String] {
        let wanted = kind.rowAction
        return allRows.filter { selection.contains($0.id) && $0.actions.contains(wanted) }.map(\.id)
    }

    /// Runs one bulk action on the ticked rows that support it; the others are
    /// skipped silently. Manage of flagged items asks first (exactly those ids),
    /// Remove always asks. The selection is cleared when the action is done.
    public func performBulk(_ kind: BulkAction.Kind) async {
        guard !isBusy else { return }
        let ids = bulkIDs(kind)
        guard !ids.isEmpty else { return }
        switch kind {
        case .manage:
            guard managementAllowed else { return }
            let flagged = allRows.filter { ids.contains($0.id) && $0.flagged }
            if flagged.isEmpty {
                finishBulk(await manage(ids: ids))
            } else {
                pendingManageIDs = ids
                pendingManageFromSelection = true
                presentations.present(.flaggedConfirm(flagged))
            }
        case .disable:
            finishBulk(await perform(.turnOff, on: ids))
        case .enable:
            finishBulk(await perform(.turnOn, on: ids))
        case .remove:
            pendingBulkRemove = true
            requestRemove(ids)
        }
    }

    /// The ticks go only when the action actually ran; otherwise they stay (pruned to what is listed).
    private func finishBulk(_ ran: Bool) {
        if ran { selection = [] } else { pruneSelection() }
    }

    // MARK: Detail page

    /// Opens the detail page of a listed item (anything else is ignored).
    public func showDetail(_ id: String) {
        guard let inventory = saved?.snapshot.inventory,
              ResultsSections.visible(inventory).items.contains(where: { $0.id == id }) else { return }
        detailItemID = id
    }

    public func closeDetail() { detailItemID = nil }

    /// The open detail page's content, or nil when none is open or the item is gone.
    public var detail: DetailPresentation? {
        guard let id = detailItemID, let inventory = saved?.snapshot.inventory,
              let item = ResultsSections.visible(inventory).items.first(where: { $0.id == id }) else { return nil }
        return DetailPresenter.make(item, managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed)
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

    // MARK: The post-scan question

    /// The question shows only with a saved scan, while unanswered, and
    /// when something can be managed. Otherwise it is the "Manage all" button.
    public var question: QuestionState {
        saved != nil && !questionAnswered && managementAllowed && hasManageableRows ? .asking : .collapsed
    }

    /// Whether "Manage all" has anything to manage.
    public var hasManageableRows: Bool { !manageableRows.isEmpty }

    /// Every manageable item on this Mac, whatever the sidebar shows or the user ticked.
    private var manageableRows: [RowPresentation] {
        allRows.filter { $0.actions.contains(.manage) }
    }

    /// Every row of the saved scan (protected ones included; they offer nothing).
    private var allRows: [RowPresentation] {
        guard let inventory = saved?.snapshot.inventory else { return [] }
        return ResultsSections.make(inventory, managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed)
            .flatMap(\.rows)
    }

    /// "Not now": remembers the answer and changes nothing else.
    public func notNow() {
        markAnswered()
    }

    private func markAnswered() {
        guard !questionAnswered else { return }
        questionAnswered = true
        try? appState.save(AppState(questionAnswered: true))
    }

    public func cancelFlagged() {
        pendingManageIDs = nil
        pendingManageFromSelection = false
        presentations.dismiss(.flaggedConfirm)
    }

    /// "Manage all" as the button does it: asks first when any manageable
    /// item was flagged, otherwise runs. Ignores the sidebar filter and the selection.
    public func requestManageAll() async {
        guard !isBusy, managementAllowed, saved?.snapshot.inventory != nil else { return }
        pendingManageIDs = nil
        pendingManageFromSelection = false
        let flaggedRows = manageableRows.filter(\.flagged)
        if flaggedRows.isEmpty {
            await manageAll()
        } else {
            presentations.present(.flaggedConfirm(flaggedRows))
        }
    }

    /// The confirm sheet's Manage button: the ids of a bulk Manage when it
    /// was asked for one, otherwise everything manageable.
    public func confirmFlaggedManage() async {
        guard let ids = pendingManageIDs else { return await manageAll() }
        let fromSelection = pendingManageFromSelection
        pendingManageIDs = nil
        pendingManageFromSelection = false
        presentations.dismiss(.flaggedConfirm)
        let ran = await manage(ids: ids)
        if fromSelection { finishBulk(ran) }
    }

    /// The flagged confirm's main button: "Manage all", or "Manage" for a ticked set.
    public var flaggedConfirmButtonTitle: String {
        Copy.text(pendingManageIDs == nil ? .manageAll : .manage)
    }

    // MARK: Manage

    /// `scenery local manage --from <saved scan> --all`.
    public func manageAll() async {
        presentations.dismiss(.flaggedConfirm)
        pendingManageIDs = nil
        pendingManageFromSelection = false
        guard !isBusy, saved?.snapshot.inventory != nil else { return }
        // Always every manageable item, whatever the sidebar shows or is ticked.
        await manage(ids: manageableRows.map(\.id))
    }

    /// `scenery local manage --from <saved scan> --id ...`.
    @discardableResult
    public func manage(ids: [String]) async -> Bool {
        guard !ids.isEmpty, managementAllowed else { return false }
        return await run(markAnswered: true, needsFile: true) { runner, file in
            try await runner.manage(from: file!, selection: .ids(ids), keep: [])
        }
    }

    /// Manages every candidate and keeps the chosen copy.
    public func resolveConflict(_ g: ConflictGroup, keep: String) async {
        guard !isBusy, managementAllowed else { return }
        presentations.dismiss(.conflict)
        conflictQueue.removeAll { $0 == g }
        await run(markAnswered: true, needsFile: true) { runner, file in
            try await runner.manage(from: file!, selection: .ids(g.candidates), keep: [keep])
        }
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
        guard !isBusy, saved?.snapshot.inventory != nil else { return false }
        let rows = allRows
        let byId = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        switch action {
        case .details:
            return false
        case .shareWithTeam:
            if let row = ids.compactMap({ byId[$0] }).first(where: { $0.actions.contains(.shareWithTeam) }) {
                presentations.present(.upgrade(.shareWithTeam(name: row.name)))
            }
            return false
        case .teamsFeature:
            promptForMcp(ids.compactMap { byId[$0] })
            return false
        case .manage:
            let eligible = ids.filter { byId[$0]?.actions.contains(.manage) == true }
            if eligible.isEmpty {
                promptForMcp(ids.compactMap { byId[$0] })
                return false
            }
            // A flagged item asks first, exactly like a bulk Manage, with just these ids.
            let flagged = eligible.compactMap { byId[$0] }.filter(\.flagged)
            if !flagged.isEmpty {
                pendingManageIDs = eligible
                pendingManageFromSelection = false
                presentations.present(.flaggedConfirm(flagged))
                return false
            }
            return await manage(ids: eligible)
        case .turnOff, .turnOn, .remove:
            let eligible = ids.filter { byId[$0]?.actions.contains(action) == true }
            guard !eligible.isEmpty else {
                promptForMcp(ids.compactMap { byId[$0] })
                return false
            }
            // Only manage (or "Not now") answers the post-scan question.
            return await run(markAnswered: false, needsFile: false) { runner, _ in
                switch action {
                case .turnOff: return try await runner.disable(eligible)
                case .turnOn: return try await runner.enable(eligible)
                default: return try await runner.remove(eligible)
                }
            }
        }
    }

    /// An MCP row that is not built in opens the teams prompt; anything else
    /// (a built-in or protected row, an unknown id) does nothing.
    private func promptForMcp(_ rows: [RowPresentation]) {
        if let row = rows.first(where: { $0.actions.contains(.teamsFeature) }) {
            presentations.present(.upgrade(.mcp(name: row.name)))
        }
    }

    public func dismissUpgrade() { presentations.dismiss(.upgrade) }

    /// The teams prompt's "Request a demo": the form opens once the prompt has closed.
    public func requestDemoFromUpgrade() {
        presentations.dismiss(.upgrade)
        openLeadForm(demo: true)
    }

    /// The text of the confirmation shown before a Remove.
    public func confirmRemove(_ ids: [String]) -> String {
        if ids.count == 1 {
            let name = saved?.snapshot.inventory.items.first { $0.id == ids[0] }?.name
                ?? ActionSummarizer.displayName(ids[0])
            return Copy.format(.removeConfirmOne, name)
        }
        return Copy.format(.removeConfirmMany, ids.count)
    }

    /// Remove always asks first: this only records what is waiting.
    public func requestRemove(_ ids: [String]) {
        guard !isBusy, !ids.isEmpty else { return }
        presentations.present(.removeConfirm(ids))
    }

    /// Yes to the Remove confirmation. The view passes the ids it showed.
    public func confirmPendingRemove(_ shownIds: [String]? = nil) async {
        guard let ids = shownIds ?? pendingRemove else { return }
        let wasBulk = pendingBulkRemove
        pendingBulkRemove = false
        presentations.dismiss(.removeConfirm)
        let ran = await perform(.remove, on: ids)
        if wasBulk { finishBulk(ran) }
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
            return Confirmation(title: Copy.text(.remove), message: confirmRemove(ids),
                                confirmLabel: Copy.text(.removeConfirmButton), cancelLabel: Copy.text(.cancel))
        case .restoreConfirm:
            return Confirmation(title: Copy.text(.restoreConfirmTitle), message: Copy.text(.restoreConfirmBody),
                                confirmLabel: Copy.text(.restoreConfirmButton), cancelLabel: Copy.text(.cancel))
        case .statusRestoreConfirm:
            return Confirmation(title: Copy.text(.restoreConfirmTitle), message: Copy.text(.statusRestoreConfirmBody),
                                confirmLabel: Copy.text(.restoreConfirmButton), cancelLabel: Copy.text(.cancel))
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
        case (.statusRestoreConfirm, .confirm): await runStatusRestore()
        case (.statusRestoreConfirm, .cancel): cancelStatusRestore()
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
        do {
            result = try await runner.restore()
        } catch {
            // The runner may have restored some items before it failed: show
            // fresh rows and say the restore may be partly done.
            let failure = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
            restoreReport = nil
            if let fresh = try? await runner.inventory() { adopt(fresh) }
            self.error = failure
            restoreInterrupted = true
            route = saved == nil ? .welcome : .results
            return
        }
        lastPresence = result.report.presence
        if RestoreReportBuilder.isRefused(result) {
            actionMessage = Copy.text(.restoreRefused)
            route = .status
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
            questionAnswered = false
            lastSummary = nil
            lastPresence = nil
        }
    }

    /// "Done" on the restore report: the next screen is Welcome.
    public func finishRestore() {
        restoreReport = nil
        route = saved == nil ? .welcome : .results
    }

    /// "Back to results" after a partial failure: rescans first, since some items may have been restored.
    public func backToResults() async {
        finishRestore()
        if saved != nil { await scan() }
    }

    /// Leaves the status screen for the scan: Results, or Welcome with no saved scan.
    public func closeStatus() {
        guard !isBusy else { return }
        actionMessage = nil
        route = saved == nil ? .welcome : .results
    }

    // MARK: Enable sync

    /// Opens the Enable screen (from Results or the teams prompt).
    public func openEnable() {
        guard let handover, !isBusy, enableVisible else { return }
        enable = EnableModel(client: handover, bundleURL: bundleURL, home: home, records: enableRecords)
        route = .enableSync
    }

    /// The teams prompt's "Enable sync with Scenery".
    public func enableFromUpgrade() {
        presentations.dismiss(.upgrade)
        // The screen changes once the prompt has closed.
        presentations.whenIdle { [weak self] in self?.openEnable() }
    }

    /// The Enable screen's "Request a demo": back to the scan, then the form.
    public func requestDemoFromEnable() {
        closeEnable()
        openLeadForm(demo: true)
    }

    /// Install the agent and sign in. Success shows Status; any failure
    /// stays on the Enable screen with free mode unchanged.
    public func signInForSync() async {
        guard let enable, !isBusy else { return }
        isBusy = true
        defer { isBusy = false }
        await enable.signIn()
        if enable.phase == .done {
            handedOver = true
            leftoverAgent = false
            status = enable.finalStatus ?? status
            route = .status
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
        return !isBusy && enable?.isRunning != true
    }

    /// Whether quitting now would cut a sign-in or a runner command short.
    public var hasWorkRunning: Bool { isBusy || enable?.isRunning == true }

    /// Back from the Enable screen (not while it runs).
    public func closeEnable() {
        guard enable?.isRunning != true else { return }
        enable = nil
        route = handedOver ? .status : (saved == nil ? .welcome : .results)
    }

    // MARK: Restore on the Status screen

    public func requestStatusRestore() {
        guard !isBusy, restoreOnStatusVisible else { return }
        presentations.present(.statusRestoreConfirm)
    }

    public func cancelStatusRestore() { presentations.dismiss(.statusRestoreConfirm) }

    /// `scenery uninstall --yes` (never `local restore`, which refuses here).
    /// Its plain output and exit code are shown; exit 0 deletes the saved
    /// scan and the app state.
    public func runStatusRestore() async {
        presentations.dismiss(.statusRestoreConfirm)
        guard let handover, !isBusy, restoreOnStatusVisible else { return }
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
                actionMessage = Copy.format(.statusRestoreFailed, Int(code), parts.joined(separator: " "))
                if saved != nil, let fresh = try? await runner.inventory() { adopt(fresh) }
            }
            if code == 0 {
                try? scans.delete()
                try? appState.delete()
                saved = nil
                saveFailed = false
                questionAnswered = false
                lastSummary = nil
                lastPresence = nil
                handedOver = false
            }
        } catch {
            self.error = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
        }
        await refreshStatus()
    }

    /// Closes the uninstall output and goes where the launch rule says.
    public func closeUninstallOutcome() {
        uninstallOutcome = nil
        route = handedOver ? .status : LaunchRouter.route(status: status, saved: saved)
    }

    public func dismissSummary() {
        lastSummary = nil
        actionMessage = nil
    }

    /// One runner command at a time. Runs it, shows what happened, rescans
    /// and saves. A thrown `RunnerError` leaves the saved scan alone.
    /// Returns whether the command ran (false: nothing was run, or the runner threw).
    @discardableResult
    private func run(markAnswered mark: Bool, needsFile: Bool,
                     _ command: (RunnerClient, URL?) async throws -> LocalCommandResult) async -> Bool {
        guard !isBusy else { return false }
        isBusy = true
        error = nil
        restoreInterrupted = false
        actionMessage = nil
        defer { isBusy = false }
        if mark { markAnswered() }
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
        let summary = ActionSummarizer.summarize(result)
        lastSummary = summary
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
        if let next = conflictQueue.first { presentations.present(.conflict(next)) }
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
