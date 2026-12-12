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

    private var observing = false
    private var loadTask: Task<Void, Never>?
    private var queued = false
    private var openTask: Task<Void, Never>?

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
        observer.start { [weak self] in self?.requestReload() }
        requestReload()
    }

    /// The item is gone: stop listening and forget what was read.
    public func stopObserving() {
        guard observing else { return }
        observing = false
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

    /// A click on a "Needs you" line: the window comes to the front on that item's page.
    public func open(_ item: MenuItem) {
        showWindow()
        openTask = Task { [weak self] in await self?.show(item) }
    }

    private func show(_ item: MenuItem) async {
        switch item.action {
        case .settings:
            await untilIdle()
            app.showSettings()
        case .list:
            await untilIdle()
            app.selectSidebar(.category(.all))
        case .tool(let id):
            // Never navigate in the middle of a run; wait for it to end.
            await untilIdle()
            if !app.scanListsItem(id) { await app.scan() }
            if app.scanListsItem(id) {
                app.reviewTool(id)
            } else {
                app.selectSidebar(.category(.all))
            }
        }
    }

    /// Returns once the app is not running a command. Observes `isBusy` (no polling).
    private func untilIdle() async {
        guard app.isBusy else { return }
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            var cancellable: AnyCancellable?
            // `$isBusy` publishes before the value lands: take the next main-loop turn.
            cancellable = app.$isBusy.filter { !$0 }.first().receive(on: DispatchQueue.main).sink { _ in
                continuation.resume()
                cancellable?.cancel()
            }
        }
    }

    /// "Open Scenery".
    public func openScenery() { showWindow() }

    /// "Open the portal".
    public func openPortal() { app.openPortal(.home) }
}
