import Foundation

public enum UpgradeReason: Equatable { case mcp(name: String), shareWithTeam(name: String) }

public struct LeadFlow: Equatable {
    public var form: LeadForm
    public let savesReport: Bool
}

public struct LeadOutcome: Equatable {
    public var reportURL: URL?
    /// The user picked a file but writing it failed.
    public var reportFailed: Bool
}

public enum Route: Equatable { case welcome, results, restoreReport, status, enableSync }

/// What the window shows and the one runner command that may run at a time.
@MainActor
public final class AppModel: ObservableObject {
    @Published public private(set) var route: Route = .welcome
    @Published public private(set) var saved: SavedScan?
    @Published public private(set) var isBusy = false
    /// The last scan is on screen but could not be written to disk.
    @Published public private(set) var saveFailed = false
    @Published public var error: RunnerError?
    /// The user has answered the post-scan question (any answer); saved in app-state.json.
    @Published public private(set) var questionAnswered = false
    @Published public private(set) var lastSummary: ActionSummary?
    @Published public var pendingConflict: ConflictGroup?
    /// Manageable items the basic check flagged, shown before "Manage all" runs.
    @Published public var confirmFlagged: [RowPresentation]?
    /// The open picker, if any.
    @Published public var picker: PickerModel?
    /// A message for a failed action that is not a runner error.
    @Published public private(set) var actionMessage: String?
    /// The "part of Scenery for teams" sheet, when one is open.
    @Published public var upgradePrompt: UpgradeReason?
    /// Ids waiting for the user's yes to a Remove.
    @Published public private(set) var pendingRemove: [String]?
    /// The report of the last restore, shown on the restore screen.
    @Published public private(set) var restoreReport: RestoreReportModel?
    /// Waiting for the user's yes to "Restore original setup".
    @Published public private(set) var pendingRestore = false
    /// The last restore threw (it may be partly done): the banner says so and retries Restore.
    @Published public private(set) var restoreInterrupted = false
    /// Presence from the last `scenery local` report (or status, later).
    private var lastPresence: Presence?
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

    /// The lead form, when it is open.
    @Published public var leadFlow: LeadFlow?
    /// What the user sees after submitting the form.
    @Published public private(set) var leadOutcome: LeadOutcome?
    @Published public private(set) var isSubmittingLead = false

    public init(runner: RunnerClient, scans: ScanStore, appState: AppStateStore,
                leads: LeadSending? = nil, pendingLeads: PendingLeadStore? = nil,
                reportDestination: ReportDestination? = nil, appVersion: String = "dev",
                machineName: @escaping () -> String? = { nil }) {
        self.runner = runner
        self.scans = scans
        self.appState = appState
        self.leads = leads
        self.pendingLeads = pendingLeads
        self.reportDestination = reportDestination
        self.appVersion = appVersion
        self.machineName = machineName
    }

    /// Loads the saved scan without running the helper.
    public func start() {
        saved = scans.load()
        questionAnswered = appState.load().questionAnswered
        route = saved == nil ? .welcome : .results
        Task { await retryPendingLeads() }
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

    // MARK: Report and lead

    /// "Get the report" opens the form with the box unchecked and saves the
    /// report on submit; "Request a demo" opens it checked and saves none.
    public func openLeadForm(demo: Bool) {
        leadFlow = LeadFlow(form: LeadForm(demoRequested: demo), savesReport: !demo)
    }

    public func closeLeadForm() { leadFlow = nil }

    public func submitLeadFlow() async {
        guard let flow = leadFlow else { return }
        await submitLead(flow.form, thenSaveReport: flow.savesReport)
    }

    public func closeLeadOutcome() { leadOutcome = nil }

    /// Starts the lead POST without waiting for it, then (for the report)
    /// asks where to save and writes the file. A lead that cannot be sent
    /// is queued for the next launch, a rejected one is dropped. The user
    /// is thanked in every case.
    public func submitLead(_ form: LeadForm, thenSaveReport: Bool) async {
        guard form.errors.isEmpty, !isSubmittingLead else { return }
        isSubmittingLead = true
        defer { isSubmittingLead = false }
        let inventory = saved?.snapshot.inventory
        let payload = form.payload(summary: inventory.map { ScanSummary(ResultsSections.counts($0)) }, appVersion: appVersion)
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
        leadFlow = nil
        leadOutcome = outcome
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
    /// when something can be managed. Otherwise it is the "Manage..." button.
    public var question: QuestionState {
        saved != nil && !questionAnswered && hasManageableRows ? .asking : .collapsed
    }

    /// Whether the "Manage..." button has anything to open.
    public var hasManageableRows: Bool {
        guard let inventory = saved?.snapshot.inventory else { return false }
        return !PickerModel.make(.manage, inventory: inventory).rows.isEmpty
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

    public func openPicker(_ mode: PickerMode) {
        guard !isBusy, let inventory = saved?.snapshot.inventory else { return }
        picker = PickerModel.make(mode, inventory: inventory)
    }

    /// "Manage all" as the button does it: asks first when any manageable
    /// item was flagged, otherwise runs.
    public func requestManageAll() async {
        guard !isBusy, let inventory = saved?.snapshot.inventory else { return }
        let rows = PickerModel.make(.manage, inventory: inventory).rows
        let flaggedRows = rows.filter(\.flagged)
        if flaggedRows.isEmpty {
            await manageAll()
        } else {
            confirmFlagged = flaggedRows
        }
    }

    // MARK: Manage

    /// `scenery local manage --from <saved scan> --all`.
    public func manageAll() async {
        confirmFlagged = nil
        guard !isBusy, let inventory = saved?.snapshot.inventory else { return }
        // The ids the app shows as manageable, so what the user saw is what is managed.
        let ids = PickerModel.make(.manage, inventory: inventory).rows.map(\.id)
        await manage(ids: ids)
    }

    /// `scenery local manage --from <saved scan> --id ...`.
    public func manage(ids: [String]) async {
        guard !ids.isEmpty else { return }
        picker = nil
        await run(markAnswered: true, needsFile: true) { runner, file in
            try await runner.manage(from: file!, selection: .ids(ids), keep: [])
        }
    }

    /// Manages every candidate and keeps the chosen copy.
    public func resolveConflict(_ g: ConflictGroup, keep: String) async {
        guard !isBusy else { return }
        pendingConflict = nil
        conflictQueue.removeAll { $0 == g }
        await run(markAnswered: true, needsFile: true) { runner, file in
            try await runner.manage(from: file!, selection: .ids(g.candidates), keep: [keep])
        }
    }

    /// The user pressed Cancel on the conflict sheet: forget the queue.
    public func cancelConflicts() {
        pendingConflict = nil
        conflictQueue.removeAll()
    }

    /// The sheet went away (also from SwiftUI's binding). Keeps the queue.
    public func hideConflict() {
        pendingConflict = nil
    }

    public var pendingConflictCount: Int { conflictQueue.count }

    public func cancelPicker() {
        picker = nil
    }

    // MARK: Turn off, turn on, remove, and the teams prompts

    /// One action on the rows the app shows as eligible for it. Ids the
    /// action does not apply to are dropped, so nothing the app does not
    /// offer ever reaches the runner (an `mcp:` id never does).
    public func perform(_ action: RowAction, on ids: [String]) async {
        guard let inventory = saved?.snapshot.inventory else { return }
        let rows = ResultsSections.make(inventory, managementAllowed: true).flatMap(\.rows)
        let byId = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        switch action {
        case .shareWithTeam:
            if let row = ids.compactMap({ byId[$0] }).first(where: { $0.actions.contains(.shareWithTeam) }) {
                upgradePrompt = .shareWithTeam(name: row.name)
            }
        case .teamsFeature:
            promptForMcp(ids.compactMap { byId[$0] })
        case .manage:
            let eligible = ids.filter { byId[$0]?.actions.contains(.manage) == true }
            if eligible.isEmpty { promptForMcp(ids.compactMap { byId[$0] }) } else { await manage(ids: eligible) }
        case .turnOff, .turnOn, .remove:
            let eligible = ids.filter { byId[$0]?.actions.contains(action) == true }
            guard !eligible.isEmpty else {
                promptForMcp(ids.compactMap { byId[$0] })
                return
            }
            // Only manage (or "Not now") answers the post-scan question.
            await run(markAnswered: false, needsFile: false) { runner, _ in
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
            upgradePrompt = .mcp(name: row.name)
        }
    }

    public func dismissUpgrade() { upgradePrompt = nil }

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
        picker = nil
        pendingRemove = ids
    }

    public func confirmPendingRemove() async {
        guard let ids = pendingRemove else { return }
        pendingRemove = nil
        await perform(.remove, on: ids)
    }

    /// Whether a picker in this mode would have any rows.
    public func hasRows(for mode: PickerMode) -> Bool {
        guard let inventory = saved?.snapshot.inventory else { return false }
        return !PickerModel.make(mode, inventory: inventory).rows.isEmpty
    }

    /// The alert went away by any route.
    public func dismissRemoveAlert() { pendingRemove = nil }

    public func cancelRemove() { pendingRemove = nil }

    // MARK: Restore original setup

    /// Shown unless the last known presence is a full runner (which refuses).
    public var restoreAvailable: Bool { lastPresence != .fullRunner }

    /// Restore always asks first: this only records that it is waiting.
    public func requestRestore() {
        guard !isBusy else { return }
        pendingRestore = true
    }

    public func cancelRestore() { pendingRestore = false }

    public func confirmPendingRestore() async {
        pendingRestore = false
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

    /// Leaves the status screen (the refusal) for where the user was.
    public func closeStatus() {
        route = saved == nil ? .welcome : .results
    }

    public func dismissSummary() {
        lastSummary = nil
        actionMessage = nil
    }

    /// One runner command at a time. Runs it, shows what happened, rescans
    /// and saves. A thrown `RunnerError` leaves the saved scan alone.
    private func run(markAnswered mark: Bool, needsFile: Bool,
                     _ command: (RunnerClient, URL?) async throws -> LocalCommandResult) async {
        guard !isBusy else { return }
        isBusy = true
        error = nil
        restoreInterrupted = false
        actionMessage = nil
        defer { isBusy = false }
        if mark { markAnswered() }
        var file: URL?
        if needsFile {
            guard let f = fileForManage() else { return }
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
            return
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
        pendingConflict = conflictQueue.first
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
