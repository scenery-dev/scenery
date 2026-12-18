import Combine
import Foundation

/// One clickable line of the menu besides the fixed ones.
public struct MenuItem: Equatable, Identifiable {
    public enum Action: Equatable {
        /// The runner's sign-in: Settings (Runner section).
        case settings
        /// "Action needed: N": the results list filtered to the tools that need the user.
        case needsYou
        /// One tool of that list: its own page (the id is the row's first copy).
        case tool(String)
    }

    public let id: String
    public let title: String
    public let action: Action
}

/// One line of the menu, top to bottom. The AppKit controller only turns these into `NSMenuItem`s.
public struct MenuEntry: Equatable {
    public enum Kind: Equatable { case status, item, needsYou, tool, more, separator, syncNow, openScenery, openPortal, quit }
    public let kind: Kind
    public let title: String
    public let enabled: Bool
    public let item: MenuItem?
    /// The word on the right of a tool line (its status, "Held").
    public let detail: String
    /// The key equivalent (Command is implied): "o" and "q".
    public let keyEquivalent: String

    public init(kind: Kind, title: String, enabled: Bool, item: MenuItem?, detail: String = "", keyEquivalent: String = "") {
        self.kind = kind
        self.title = title
        self.enabled = enabled
        self.item = item
        self.detail = detail
        self.keyEquivalent = keyEquivalent
    }
}

/// What the menu bar item shows and does (Teams mode only). Every decision is here; `MenuBarController` is a
/// thin AppKit adapter. The model reads the runner when the menu opens, once when the item first appears and
/// on each change notification (coalesced). There is no timer. Nothing is decided in the menu itself: an item
/// opens the window on the right page.
@MainActor
public final class MenuBarModel: ObservableObject {
    private let app: AppModel
    private let runner: RunnerClient
    private let observer: RunnerChangeObserving
    private let now: () -> Date
    private let locale: Locale
    private let showWindow: () -> Void
    private var forward: AnyCancellable?

    @Published public private(set) var attention: [SyncAttentionItem] = []
    @Published private var signIn: SignInState?
    @Published private var readFailed = false
    @Published private var transient: String?
    @Published public private(set) var syncing = false

    /// Also runs on each runner change notification (the window's `TeamsRescan`); the menu owns the one listener.
    public var onRunnerChange: (@MainActor () -> Void)?

    private var observing = false
    private var loadTask: Task<Void, Never>?
    private var queued = false
    private var openTask: Task<Void, Never>?
    private var pendingID = 0
    private var pendingWaiter: IdleWaiter?
    /// Every wait for idle that was started (tests check each one ended exactly once with nothing subscribed).
    private(set) var idleWaiters: [IdleWaiter] = []
    /// Tests wait on this (with the new count) instead of sleeping.
    var onIdleWaiterCreated: ((Int) -> Void)?

    public init(app: AppModel, runner: RunnerClient, observer: RunnerChangeObserving,
                now: @escaping () -> Date = Date.init, locale: Locale = .current, showWindow: @escaping () -> Void) {
        self.locale = locale
        self.app = app
        self.runner = runner
        self.observer = observer
        self.now = now
        self.showWindow = showWindow
        // Teams mode coming and going shows up here (the controller adds or removes the item).
        forward = app.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        // The main window's "Try again" runs the same Sync now.
        app.syncNowHandler = { [weak self] in Task { @MainActor in await self?.syncNow() } }
    }

    // MARK: What the menu shows

    /// The status item exists exactly while this Mac is on Scenery Teams.
    public var visible: Bool { app.isTeamsMode }

    private var signInProblem: Bool {
        signIn == .locked || signIn?.needsSignInAgain == true || signIn?.needsPairAgain == true
    }

    /// The icon is a template image (macOS tints it); the AppKit side reads this.
    nonisolated public static let iconIsTemplate = true

    /// The dot: the sidebar's Action needed number is above zero, or the sign-in has to be done again (ended or
    /// unreadable) or this Mac has to be paired again (IT revoked it). Never the runner's own attention list.
    public var showsDot: Bool {
        visible && (needsYouCount > 0 || signIn?.needsSignInAgain == true || signIn?.needsPairAgain == true)
    }

    public var accessibilityLabel: String {
        Copy.text(showsDot ? .menuBarLabelAttention : .menuBarLabel)
    }

    public var statusLine: String {
        // A sign-in line always wins: nothing sync does hides that the sign-in has to be redone.
        if signIn?.needsPairAgain == true { return Copy.text(.menuBarPairAgain) }
        if signIn?.needsSignInAgain == true { return Copy.text(.menuBarSignInAgain) }
        if signIn == .locked { return Copy.text(.statusKeychainLocked) }
        if let transient { return transient }
        if readFailed { return Copy.text(.menuBarRunnerNotRunning) }
        // Computed from the last read and the clock each time the menu is built: fresh at every open, no ticking.
        if let lastSync = app.lastSync { return relative(lastSync) }
        return Copy.text(.menuBarNotSyncedYet)
    }

    /// How many tools need the user; the same number as the sidebar row's count (`AppModel.needsYouCount`).
    public var needsYouCount: Int { visible ? app.needsYouCount : 0 }

    /// The sign-in line, when the runner's sign-in can be fixed from here. The status line says what is wrong;
    /// this one is the action. A locked keychain has nothing to click, so the status line alone carries it.
    private var signInItem: MenuItem? {
        guard visible else { return nil }
        // IT revoked this Mac: Settings offers "Pair this Mac again…".
        if signIn?.needsPairAgain == true {
            return MenuItem(id: "pair", title: Copy.text(.menuBarPairAction), action: .settings)
        }
        guard signIn?.needsSignInAgain == true else { return nil }
        return MenuItem(id: "sign-in", title: Copy.text(.menuBarSignInAction), action: .settings)
    }

    /// "Action needed: N", only while N > 0.
    private var needsYouItem: MenuItem? {
        let n = needsYouCount
        return n > 0 ? MenuItem(id: "needs-you", title: Copy.format(.menuBarNeedsYouCount, n), action: .needsYou) : nil
    }

    /// The clickable lines above Sync now: the sign-in line, then "Action needed: N".
    public var items: [MenuItem] { [signInItem, needsYouItem].compactMap { $0 } }

    /// Sync now runs while this Mac can sync: not while one runs, not when the sign-in has to be redone, the
    /// keychain is locked or the runner cannot be read (the status line says which).
    public var syncNowEnabled: Bool { visible && !syncing && syncNowUnavailableReason == nil }

    /// Why Sync now is unavailable (the same words as the status line), nil when it is available or running.
    public var syncNowUnavailableReason: String? {
        guard visible, !syncing else { return nil }
        if readFailed { return Copy.text(.menuBarRunnerNotRunning) }
        if signIn?.needsPairAgain == true { return Copy.text(.menuBarPairAgain) }
        if signIn?.needsSignInAgain == true { return Copy.text(.menuBarSignInAgain) }
        if signIn == .locked { return Copy.text(.statusKeychainLocked) }
        return nil
    }

    /// The title of Sync now in the Scenery menu: "Syncing…" while it runs.
    public var syncNowTitle: String { Copy.text(syncing ? .menuBarSyncing : .menuBarSyncNow) }

    /// The tool lines under "Action needed: N": the first five, by name with their Status word.
    static let toolLineLimit = 5
    private var toolItems: [(item: MenuItem, status: String)] {
        guard visible else { return [] }
        return app.actionNeededRows.prefix(Self.toolLineLimit).map { row in
            (MenuItem(id: "tool:" + row.id, title: row.name, action: .tool(row.ids.first ?? row.id)), row.status.word)
        }
    }

    /// A long name is cut in the middle so the Status word stays on the same line.
    static func shortened(_ name: String, limit: Int = 28) -> String {
        guard name.count > limit else { return name }
        let head = (limit - 1) / 2 + 1
        let tail = limit - 1 - head
        return String(name.prefix(head)) + "\u{2026}" + String(name.suffix(tail))
    }
    /// The whole menu, top to bottom.
    public var entries: [MenuEntry] {
        var out = [MenuEntry(kind: .status, title: statusLine, enabled: false, item: nil),
                   MenuEntry(kind: .separator, title: "", enabled: false, item: nil)]
        if let signInItem { out.append(MenuEntry(kind: .item, title: signInItem.title, enabled: true, item: signInItem)) }
        if let needsYouItem {
            out.append(MenuEntry(kind: .needsYou, title: needsYouItem.title, enabled: true, item: needsYouItem))
            for tool in toolItems {
                out.append(MenuEntry(kind: .tool, title: Self.shortened(tool.item.title), enabled: true, item: tool.item,
                                     detail: tool.status))
            }
            if needsYouCount > Self.toolLineLimit {
                out.append(MenuEntry(kind: .more, title: Copy.format(.menuBarMoreInActionNeeded, needsYouCount - Self.toolLineLimit),
                                     enabled: false, item: nil))
            }
        } else {
            out.append(MenuEntry(kind: .needsYou, title: Copy.text(.menuBarNothingNeedsYou), enabled: false, item: nil))
        }
        out.append(MenuEntry(kind: .separator, title: "", enabled: false, item: nil))
        out += [MenuEntry(kind: .syncNow, title: Copy.text(.menuBarSyncNow), enabled: syncNowEnabled, item: nil),
                MenuEntry(kind: .openScenery, title: Copy.text(.menuBarOpenScenery), enabled: true, item: nil,
                          keyEquivalent: "o"),
                MenuEntry(kind: .openPortal, title: Copy.text(.openPortal), enabled: true, item: nil),
                MenuEntry(kind: .separator, title: "", enabled: false, item: nil),
                MenuEntry(kind: .quit, title: Copy.text(.menuQuit), enabled: true, item: nil, keyEquivalent: "q")]
        return out
    }

    // MARK: Listening

    /// The item has appeared (Teams mode): listen for the runner's notification and read once. Not in free mode.
    public func startObserving() {
        guard visible, !observing else { return }
        observing = true
        observer.start { [weak self] in
            self?.requestReload()
            self?.onRunnerChange?()
        }
        requestReload()
    }

    /// The item is gone: stop listening and forget what was read.
    public func stopObserving() {
        guard observing else { return }
        observing = false
        cancelPending()
        observer.stop()
        attention = []
        app.setSyncAttention([])
        signIn = nil
        app.setLastSync(nil)
        app.setSyncNotice(nil)
        readFailed = false
        transient = nil
    }

    // MARK: Reading the runner

    /// The app or its window came to the front (Teams mode): read once. The runner posts no notification for a sync
    /// that changed nothing the app shows, so this read is what moves the last sync time. Not a timer.
    public func windowCameToFront() {
        guard visible, observing else { return }
        requestReload()
    }

    /// The menu is about to open: read now and wait for it.
    public func reload() async {
        requestReload()
        await settle()
    }

    /// Asks for a read. One runs at a time; while one runs, any number of requests become one more read.
    func requestReload() {
        if loadTask != nil {
            queued = true
            return
        }
        loadTask = Task { [weak self] in
            guard let self else { return }
            repeat {
                self.queued = false
                await self.readRunner()
            } while self.queued
            self.loadTask = nil
        }
    }

    /// Waits for the read in flight (and the one queued behind it) and for a click's work.
    public func settle() async {
        await loadTask?.value
        await openTask?.value
    }

    private func readRunner() async {
        guard visible else { return }
        do {
            let report = try await runner.syncAttention()
            attention = report.items
            app.setSyncAttention(report.items)
            signIn = report.signIn
            // A sign-in that has to be redone replaces any old Sync now notice; it does not come back after signing in.
            if signInProblem { app.setSyncNotice(nil) }
            app.setLastSync(report.lastSync.flatMap(Self.parse))
            readFailed = false
            // The sign-in changed while the app is open (the server ended the session, or a sign-in came
            // back): the window's notice and Settings read the runner's status again.
            await app.runnerSignInChanged(report.signIn)
        } catch {
            // The runner's data cannot be read (not running, or locked): say so, list nothing.
            attention = []
            app.setSyncAttention([])
            readFailed = true
        }
        // A line left by "Sync now" (the runner was not running) lasts until the next read; "Syncing…" until it is done.
        if !syncing { transient = nil }
    }

    private func relative(_ date: Date) -> String {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        formatter.locale = locale
        let current = now()
        // A clock a little ahead of this Mac's reads as "now", never "in 5 seconds".
        return Copy.format(.menuBarSynced, formatter.localizedString(for: min(date, current), relativeTo: current))
    }

    static func parse(_ text: String) -> Date? {
        let plain = ISO8601DateFormatter()
        if let d = plain.date(from: text) { return d }
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return fractional.date(from: text)
    }

    // MARK: Actions

    /// "Sync now": asks the runner once; disabled while it runs. The line says "Syncing…", then the read after it.
    /// A failure shows in the menu and, with "Try again", in the main window: a runner that is not running (the
    /// command answered `started: false`) reads differently from every other failure (a timeout, a signal, a bad
    /// exit, output that cannot be read), which reads "Couldn't sync. Try again.". A success removes the notice;
    /// the sync time in the window's subtitle moves with the read that follows.
    public func syncNow() async {
        guard syncNowEnabled else { return }
        syncing = true
        transient = Copy.text(.menuBarSyncing)
        app.setSyncNotice(nil)
        var result: SyncNowResult?
        var failure: RunnerError?
        do {
            result = try await runner.syncNow()
        } catch {
            failure = (error as? RunnerError) ?? .launchFailed(error.localizedDescription)
        }
        syncing = false
        if let result, result.started {
            transient = nil
            await reload()
        } else if result != nil {
            let text = Copy.text(.menuBarRunnerNotRunning)
            transient = text
            app.setSyncNotice(SyncNotice(text: text, detail: nil))
        } else {
            let text = Copy.text(.syncFailed)
            transient = text
            app.setSyncNotice(SyncNotice(text: text, detail: failure.flatMap(detail)))
        }
    }

    /// The runner's own words for a failure, when it gave any.
    private func detail(_ error: RunnerError) -> String? {
        switch error {
        case .unreadableOutput(_, let stderr), .usage(let stderr): return RunnerText.detail(stderr, home: app.home)
        case .launchFailed(let text): return RunnerText.detail(text, home: app.home)
        default: return nil
        }
    }

    /// A click on a line: the window comes to the front, and its page opens once the app is idle. Exactly one navigation is ever pending, the latest click's: a new click cancels and replaces it.
    public func open(_ item: MenuItem) {
        showWindow()
        cancelPending()
        let id = pendingID
        // Waiting starts now, so a later click can end it (and nothing is left subscribed).
        if app.isBusy { pendingWaiter = makeWaiter() }
        openTask = Task { [weak self] in await self?.run(item, id: id) }
    }

    /// Drops the pending navigation (a newer click, or the item going away): its task is cancelled and its wait
    /// ends at once, with no subscription left.
    private func cancelPending() {
        pendingID += 1
        openTask?.cancel()
        openTask = nil
        pendingWaiter?.finish()
        pendingWaiter = nil
    }

    private func makeWaiter() -> IdleWaiter {
        let waiter = IdleWaiter()
        // `$isBusy` publishes before the value lands: take the next main-loop turn.
        waiter.attach(app.$isBusy.filter { !$0 }.first().receive(on: DispatchQueue.main)
            .sink { [weak waiter] _ in waiter?.finish() })
        idleWaiters.append(waiter)
        onIdleWaiterCreated?(idleWaiters.count)
        return waiter
    }

    private func isCurrent(_ id: Int) -> Bool { id == pendingID && !Task.isCancelled }

    private func run(_ item: MenuItem, id: Int) async {
        // Never navigate in the middle of a run. The model can be busy again right after it went idle
        // (chained steps), so look again after every wait.
        while app.isBusy {
            guard isCurrent(id) else { return }
            if pendingWaiter == nil || pendingWaiter?.ended == true { pendingWaiter = makeWaiter() }
            guard let waiter = pendingWaiter else { return }
            await waiter.wait()
        }
        // The latest click wins and fires when the model is idle, wherever the run left the window.
        guard isCurrent(id) else { return }
        // A running Enable sign-in is never interrupted: the window is shown and that is all.
        if app.enable?.isRunning == true { return }
        switch item.action {
        case .settings:
            // The Settings window, in front of the main one.
            app.showSettings()
        case .needsYou, .tool:
            // Nothing saved yet: scan first (unstructured, so cancelling this navigation never reaches the
            // inventory process: the executor turns a cancelled task into SIGTERM and the scan would fail).
            if app.saved == nil {
                await Task { await app.scan() }.value
                // A newer click came while the rescan ran: it, not this one, decides the page.
                guard isCurrent(id) else { return }
                // An Enable sign-in may have started meanwhile.
                if app.enable?.isRunning == true { return }
            }
            // Nothing saved even after a rescan: the window stays where it is.
            guard app.showResultsForMenuBar() else { return }
            // A tool line opens that tool's page; one the scan does not list yet (or the count line) opens the list.
            if case .tool(let id) = item.action, app.scanListsItem(id) {
                app.reviewTool(id)
            } else {
                app.selectSidebar(.category(.needsYou))
            }
        }
    }

    /// "Open Scenery".
    public func openScenery() { showWindow() }

    /// "Open the portal".
    public func openPortal() { app.openPortal(.home) }
}

/// One wait for the app to stop running a command. It ends exactly once: when the model is idle, or when it is
/// cancelled, whichever comes first; either way its subscription is released and its continuation resumed once.
final class IdleWaiter: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Void, Never>?
    private var subscription: AnyCancellable?
    private var done = false
    private var ends = 0
    private var resumes = 0

    /// How many times the wait ended (always 0 or 1).
    var endCount: Int { lock.lock(); defer { lock.unlock() }; return ends }
    /// How many times a continuation was resumed (never more than 1).
    var continuationResumes: Int { lock.lock(); defer { lock.unlock() }; return resumes }
    var ended: Bool { lock.lock(); defer { lock.unlock() }; return done }
    var subscribed: Bool { lock.lock(); defer { lock.unlock() }; return subscription != nil }

    func attach(_ cancellable: AnyCancellable) {
        lock.lock()
        if done {
            lock.unlock()
            cancellable.cancel()
        } else {
            subscription = cancellable
            lock.unlock()
        }
    }

    func finish() {
        lock.lock()
        guard !done else { lock.unlock(); return }
        done = true
        ends += 1
        let c = continuation
        continuation = nil
        let s = subscription
        subscription = nil
        if c != nil { resumes += 1 }
        lock.unlock()
        s?.cancel()
        c?.resume()
    }

    /// Waits; returns at once when it already ended. Cancelling the calling task ends it.
    func wait() async {
        await withTaskCancellationHandler {
            await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
                lock.lock()
                if done {
                    resumes += 1
                    lock.unlock()
                    c.resume()
                } else {
                    continuation = c
                    lock.unlock()
                }
            }
        } onCancel: {
            finish()
        }
    }
}
