import Combine
import Foundation

/// One line under "Needs you".
public struct MenuItem: Equatable, Identifiable {
    public enum Action: Equatable {
        /// A tool that needs the user: its page.
        case tool(String)
        /// The runner's sign-in: Settings (Runner section).
        case settings
        /// "and n more": the list.
        case list
    }

    public let id: String
    public let title: String
    public let action: Action
}

/// One line of the menu, top to bottom. The AppKit controller only turns these into `NSMenuItem`s.
public struct MenuEntry: Equatable {
    public enum Kind: Equatable { case status, header, item, separator, syncNow, openScenery, openPortal, quit }
    public let kind: Kind
    public let title: String
    public let enabled: Bool
    public let item: MenuItem?
}

/// What the menu bar item shows and does (Teams mode only). Every decision is here; `MenuBarController` is a
/// thin AppKit adapter. The model reads the runner when the menu opens, once when the item first appears and
/// on each change notification (coalesced). There is no timer. Nothing is decided in the menu itself: an item
/// opens the window on the right page.
@MainActor
public final class MenuBarModel: ObservableObject {
    /// At most this many lines under "Needs you"; the rest read "and n more".
    public static let maxItems = 8

    private let app: AppModel
    private let runner: RunnerClient
    private let observer: RunnerChangeObserving
    private let now: () -> Date
    private let locale: Locale
    private let showWindow: () -> Void
    private var forward: AnyCancellable?

    @Published public private(set) var attention: [SyncAttentionItem] = []
    @Published private var signIn: SignInState?
    @Published private var lastSync: Date?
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
    }

    // MARK: What the menu shows

    /// The status item exists exactly while this Mac is on Scenery Teams.
    public var visible: Bool { app.isTeamsMode }

    private var signInProblem: Bool {
        switch signIn {
        case .unreadable, .missing, .locked: return true
        default: return false
        }
    }

    /// The dot: something needs the user, the sign-in cannot be read, or the runner cannot be read at all.
    public var needsAttention: Bool { visible && (!attention.isEmpty || signInProblem || readFailed) }

    public var accessibilityLabel: String {
        Copy.text(needsAttention ? .menuBarLabelAttention : .menuBarLabel)
    }

    public var statusLine: String {
        if let transient { return transient }
        if readFailed { return Copy.text(.menuBarRunnerNotRunning) }
        switch signIn {
        case .unreadable, .missing: return Copy.text(.menuBarSignInAgain)
        case .locked: return Copy.text(.statusKeychainLocked)
        default: break
        }
        // Computed from the last read and the clock each time the menu is built: fresh at every open, no ticking.
        if let lastSync { return relative(lastSync) }
        return Copy.text(.menuBarNotSyncedYet)
    }

    private var allItems: [MenuItem] {
        guard visible else { return [] }
        var out: [MenuItem] = []
        // The status line says what is wrong; one line under "Needs you" is the action. A locked keychain has
        // nothing to click, so the status line alone carries it.
        switch signIn {
        case .unreadable, .missing:
            out.append(MenuItem(id: "sign-in", title: Copy.text(.menuBarSignInAction), action: .settings))
        default: break
        }
        // The copies of one tool in several clients are one line, as they are one row in the table.
        var seen = Set<String>()
        for item in attention {
            guard let words = TeamsStatePresenter.attentionWords(state: item.state, reason: item.reason) else { continue }
            let key = [item.kind.rawValue, item.name, item.state.rawValue, item.reason ?? ""].joined(separator: "\u{1f}")
            guard seen.insert(key).inserted else { continue }
            out.append(MenuItem(id: item.id, title: Copy.format(.menuBarItem, item.name, words), action: .tool(item.id)))
        }
        return out
    }

    /// The lines under "Needs you": at most eight, then "and n more".
    public var items: [MenuItem] {
        let all = allItems
        guard all.count > Self.maxItems else { return all }
        let more = all.count - Self.maxItems
        return Array(all.prefix(Self.maxItems))
            + [MenuItem(id: "more", title: Copy.format(.menuBarMore, more), action: .list)]
    }

    public var syncNowEnabled: Bool { visible && !syncing }

    /// The whole menu, top to bottom.
    public var entries: [MenuEntry] {
        var out = [MenuEntry(kind: .status, title: statusLine, enabled: false, item: nil),
                   MenuEntry(kind: .separator, title: "", enabled: false, item: nil)]
        let lines = items
        if !lines.isEmpty {
            out.append(MenuEntry(kind: .header, title: Copy.text(.menuBarNeedsYou), enabled: false, item: nil))
            out += lines.map { MenuEntry(kind: .item, title: $0.title, enabled: true, item: $0) }
            out.append(MenuEntry(kind: .separator, title: "", enabled: false, item: nil))
        }
        out += [MenuEntry(kind: .syncNow, title: Copy.text(.menuBarSyncNow), enabled: syncNowEnabled, item: nil),
                MenuEntry(kind: .openScenery, title: Copy.text(.menuBarOpenScenery), enabled: true, item: nil),
                MenuEntry(kind: .openPortal, title: Copy.text(.openPortal), enabled: true, item: nil),
                MenuEntry(kind: .separator, title: "", enabled: false, item: nil),
                MenuEntry(kind: .quit, title: Copy.text(.menuQuit), enabled: true, item: nil)]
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
        signIn = nil
        lastSync = nil
        readFailed = false
        transient = nil
    }

    // MARK: Reading the runner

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
            signIn = report.signIn
            lastSync = report.lastSync.flatMap(Self.parse)
            readFailed = false
        } catch {
            // The runner's data cannot be read (not running, or locked): say so, list nothing.
            attention = []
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
    public func syncNow() async {
        guard syncNowEnabled else { return }
        syncing = true
        transient = Copy.text(.menuBarSyncing)
        var started = false
        do {
            started = try await runner.syncNow().started
        } catch {
            started = false
        }
        syncing = false
        if started {
            transient = nil
            await reload()
        } else {
            transient = Copy.text(.menuBarRunnerNotRunning)
        }
    }

    /// A click on a "Needs you" line: the window comes to the front, and the item's page opens once the app is
    /// idle. Exactly one navigation is ever pending, the latest click's: a new click cancels and replaces it.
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
            app.showResultsForMenuBar()
            app.showSettings()
        case .list:
            guard app.showResultsForMenuBar() else { return }
            app.selectSidebar(.category(.all))
        case .tool(let toolID):
            if !app.scanListsItem(toolID) {
                // Unstructured, so cancelling this navigation never reaches the inventory process (the executor
                // turns a cancelled task into SIGTERM and the scan would fail with an error banner).
                await Task { await app.scan() }.value
                // A newer click came while the rescan ran: it, not this one, decides the page.
                guard isCurrent(id) else { return }
                // An Enable sign-in may have started meanwhile.
                if app.enable?.isRunning == true { return }
            }
            // Nothing saved even after a rescan: the window stays where it is.
            guard app.showResultsForMenuBar() else { return }
            if app.scanListsItem(toolID) {
                app.reviewTool(toolID)
            } else {
                app.selectSidebar(.category(.all))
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
