import AppKit
import Combine
import SceneryKit
import SwiftUI

/// AppKit lifecycle with a SwiftUI root view. A SwiftUI `WindowGroup`
/// autosaves its frame to `~/Library/Preferences/dev.scenery.mac.plist` the
/// moment the window opens (no opt-out before macOS 15), and launching the
/// app must create no file, so the window is made here without an autosave
/// name and without state restoration.
@main
enum SceneryApp {
    @MainActor static func main() {
        let app = NSApplication.shared
        // Hidden developer tool: draws every screen to PNGs and exits. Handled
        // before any window or delegate exists; nothing else reaches it.
        #if DEBUG
        if let directory = SnapshotRenderer.requestedDirectory(CommandLine.arguments) {
            app.setActivationPolicy(.prohibited)
            Task { @MainActor in exit(await SnapshotRenderer.run(into: directory)) }
            app.run()
            return
        }
        #endif
        let delegate = AppDelegate()
        app.delegate = delegate
        app.setActivationPolicy(.regular)
        withExtendedLifetime(delegate) { app.run() }
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuItemValidation, NSMenuDelegate {
    private var shell: WindowShell?
    private var model: AppModel?
    private var menuBar: MenuBarController?
    private var menuModel: MenuBarModel?
    private var rescan: TeamsRescan?
    private var runnerWatcher: RunnerWatcher?
    private var frontObservers: [NSObjectProtocol] = []
    private let loginItem = SystemLoginItem()
    /// The system opened the app at login: no window, no Dock icon, and only in Teams mode.
    private var launchedAsLoginItem = false
    private var windowClosing: NSObjectProtocol?
    /// The pending first reveal of the window (see `revealWhenReady`).
    private var revealObservation: AnyCancellable?
    private var revealCap: Task<Void, Never>?
    /// The Settings window: made on the first Settings… and reused after.
    private var settings: SingleWindowSlot<SettingsWindow>?

    func applicationDidFinishLaunching(_ notification: Notification) {
        // The launch Apple event is delivered after `applicationWillFinishLaunching`: read it here, first,
        // before any window is shown.
        launchedAsLoginItem = LaunchContext.launchedAsLoginItem
        let presentation = AppLifecyclePolicy.initialPresentation(launchedAsLoginItem: launchedAsLoginItem)
        if presentation == .menuBarOnly { NSApp.setActivationPolicy(.accessory) }
        NSApp.mainMenu = MainMenu.make(target: self)
        let shell = WindowShell()
        let window = shell.window
        let folder = AppFolder.standard()
        // Read once, here; every client gets the same registry.
        let registry = AppConfig.registry()
        let environment = ProcessInfo.processInfo.environment
        let bundleURL = Bundle.main.bundleURL
        let home = FileManager.default.homeDirectoryForCurrentUser
        let runner = LiveRunner.make(bundleURL: bundleURL, environment: environment, registry: registry)
        let market = LiveRunner.makeMarket(bundleURL: bundleURL, environment: environment, registry: registry)
        // Status and agent removal through the bundled runner.
        let handover: HandoverClient? = HelperLocator.resolve(bundleURL: bundleURL, environment: environment).map {
            ProcessHandoverClient(helper: $0, registry: registry, baseEnvironment: environment)
        }
        // Only when `status` fails or takes over 5 s at launch: routing from the plists alone.
        let plistStatus: RunnerStatusSource? = handover == nil ? nil : PlistStatusFallback(home: home)
        let model = AppModel(
            runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
            registry: registry,
            leads: LeadClient(registry: registry, appVersion: AppConfig.appVersion),
            pendingLeads: PendingLeadStore(folder: folder),
            reportDestination: SavePanel(), appVersion: AppConfig.appVersion,
            machineName: { Host.current().localizedName }, handover: handover,
            bundleURL: bundleURL, home: home, enableRecords: EnableRecordStore(folder: folder),
            fallbackStatus: plistStatus,
            presentations: PresentationCoordinator(isWindowVisible: { [weak self, weak window] in
                // A sheet that never appeared is cleared only while its window could show it.
                let target = self?.model?.presentations.current?.window == .settings
                    ? self?.settings?.window?.window : window
                guard let target else { return false }
                return target.isVisible && !target.isMiniaturized && target.occlusionState.contains(.visible)
                    && !NSApp.isHidden && target.canBecomeKey
            }),
            market: market, marketStore: MarketStore(folder: folder),
            urlOpener: { ExternalLinks.openURL($0) },
            revealCopy: { ExternalLinks.revealInFinder($0) },
            loginItem: loginItem)
        self.model = model
        settings = SingleWindowSlot(make: { SettingsWindow(model: model) },
                                    show: { window, first in window.show(firstTime: first) })
        model.onOpenSettings = { [weak self] in self?.settings?.open() }
        model.onShowMainWindow = { [weak self] in self?.showWindow() }
        shell.install(model: model)
        window.center()
        self.shell = shell

        // The menu bar item (Teams mode only): the model decides, the controller mirrors it.
        let menuModel = MenuBarModel(
            app: model, runner: runner, observer: DarwinRunnerChangeObserver(),
            showWindow: { [weak self] in self?.showWindow() })
        let menuBar = MenuBarController(
            model: menuModel, quit: { NSApp.terminate(nil) },
            onRemoved: { [weak self] in self?.menuBarRemoved() })
        self.menuModel = menuModel
        self.menuBar = menuBar
        // Teams mode: rescan once the first status is known, and on the runner's change notification while the
        // window shows (no timer). Free mode rescans by itself only at launch.
        let rescan = TeamsRescan(app: model, windowVisible: { [weak window] in
            guard let window else { return false }
            return window.isVisible && !window.isMiniaturized && !NSApp.isHidden
        })
        self.rescan = rescan
        let watcher = RunnerWatcher(model: model, windowVisible: { [weak window] in
            guard let window else { return false }
            return window.isVisible && !window.isMiniaturized && !NSApp.isHidden
        })
        self.runnerWatcher = watcher
        model.onRunnerRefresh = { [weak watcher] in watcher?.check(reason: "refresh") }
        menuModel.onRunnerChange = { [weak rescan] in rescan?.runnerChanged() }
        // The last window closing in Teams mode leaves the app running in the menu bar, without a Dock icon,
        // unless another window of the app (About, a panel) is still showing.
        windowClosing = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: nil, queue: .main) { [weak self] note in
            MainActor.assumeIsolated {
                // Any window of the app (main, About): the last visible one closing is what matters. Status-bar and
                // menu windows cannot become key and are ignored.
                guard let self, let closing = note.object as? NSWindow, closing.canBecomeKey else { return }
                let other = NSApp.windows.contains { $0 !== closing && $0.isVisible && $0.canBecomeKey }
                let action = AppLifecyclePolicy.windowClosed(
                    hasStatusItem: self.menuBar?.hasStatusItem == true, otherWindowVisible: other)
                if action == .becomeAccessory { NSApp.setActivationPolicy(.accessory) }
            }
        }

        // The window or the app coming to the front reads the runner once (Teams mode), so the last sync time is
        // current when the user looks. An observer, not a timer.
        for name in [NSApplication.didBecomeActiveNotification, NSWindow.didBecomeKeyNotification] {
            frontObservers.append(NotificationCenter.default.addObserver(
                forName: name, object: nil, queue: .main) { [weak self] note in
                MainActor.assumeIsolated {
                    if name == NSWindow.didBecomeKeyNotification, (note.object as? NSWindow) !== self?.shell?.window { return }
                    self?.menuModel?.windowCameToFront()
                    self?.runnerWatcher?.check(reason: name == NSWindow.didBecomeKeyNotification ? "key" : "activate")
                }
            })
        }

        if presentation == .window { revealWhenReady() }
        let loginLaunch = launchedAsLoginItem
        Task { @MainActor [weak self] in
            await model.start()
            guard let self else { return }
            // Free mode has nothing at login, whatever started this launch (never registers, only unregisters).
            if AppLifecyclePolicy.shouldUnregisterLoginItem(
                isTeamsMode: model.isTeamsMode, statusKnown: model.runnerStatusKnown,
                loginItemRegistered: model.loginItemRegistered) {
                model.turnLoginItemOff()
            }
            if AppLifecyclePolicy.shouldRegisterLoginItem(
                isTeamsMode: model.isTeamsMode, statusKnown: model.runnerStatusKnown,
                loginItemRegistered: model.loginItemRegistered) {
                model.turnLoginItemOn()
            }
            let outcome = AppLifecyclePolicy.launchOutcome(
                launchedAsLoginItem: loginLaunch, isTeamsMode: model.isTeamsMode, statusKnown: model.runnerStatusKnown)
            if AppLifecyclePolicy.showsWithheldWindow(launchedAsLoginItem: loginLaunch, outcome: outcome) {
                self.showWindow()
            }
            switch outcome {
            case .normal:
                break
            case .menuBarOnly:
                break
            case .turnOffAndQuit:
                model.turnLoginItemOff()
                NSApp.terminate(nil)
                return
            }
            self.menuBar?.start()
            self.rescan?.launchStatusKnown()
            self.runnerWatcher?.check(reason: "launch")
        }
    }

    /// "Open Scenery", a click on a line, or a second launch: the window, the Dock icon and the front.
    func showWindow() {
        guard let window = shell?.window else { return }
        NSApp.setActivationPolicy(.regular)
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    /// Teams mode ended while the app ran only in the menu bar: show the window rather than linger unseen.
    private func menuBarRemoved() {
        if AppLifecyclePolicy.statusItemRemoved(windowVisible: shell?.window.isVisible == true) == .showWindow {
            showWindow()
        }
    }

    /// The app is opened again (Dock, Finder, Spotlight) while it runs in the menu bar.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            switch LaunchReveal.reopen(isStarting: model?.isStarting == true) {
            case .waitForReveal: revealWhenReady()
            case .showNow: showWindow()
            }
        }
        return true
    }

    /// Shows the window once the launch route is known (`isStarting` goes false), or after `LaunchReveal.cap`
    /// seconds if the check is slow: observed, not polled. Asked again (a Dock click meanwhile) it is the same one.
    private func revealWhenReady() {
        guard revealObservation == nil, let model else { return }
        guard model.isStarting else { return showWindow() }
        let reveal: @MainActor () -> Void = { [weak self] in
            guard let self, self.revealObservation != nil else { return }
            self.revealObservation = nil
            self.revealCap?.cancel()
            self.revealCap = nil
            // The shell fits the window to the known route (Welcome shrinks it) first, then it is shown.
            self.shell?.syncChrome()
            self.showWindow()
        }
        // The sink runs in willSet, when isStarting still reads true: reveal one main turn later, after it landed.
        revealObservation = model.$isStarting.filter { !$0 }.first().sink { _ in
            DispatchQueue.main.async { MainActor.assumeIsolated { reveal() } }
        }
        revealCap = Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(LaunchReveal.cap * 1_000_000_000))
            if !Task.isCancelled { reveal() }
        }
    }

    // MARK: View menu

    @objc func scanAgain() {
        guard let model, model.canScanAgain else { return }
        Task { @MainActor in await model.adoptAll() }
    }

    @objc func addRepository() {
        guard let model, model.canAddRepository else { return }
        model.requestAddRepository()
    }

    @objc func refreshRepository() {
        guard let model, model.canRefreshRepository, let id = model.currentSource?.id else { return }
        Task { @MainActor in await model.refreshRepository(id) }
    }

    @objc func removeRepository() {
        guard let model, model.canRefreshRepository, let id = model.currentSource?.id else { return }
        model.requestRemoveRepository(id)
    }

    @objc func openMyTools() {
        guard let model, model.portalMenuAvailable else { return }
        model.openPortal(.mySkills)
    }

    @objc func openShare() {
        guard let model, model.portalMenuAvailable else { return }
        model.openPortal(.shareSkills)
    }

    @objc func openRequestMcp() {
        guard let model, model.portalMenuAvailable else { return }
        model.openPortal(.requestMcp)
    }

    /// Scenery > Sync now (Teams only): the same call as the menu bar item's.
    @objc func syncNow() {
        guard let menuModel, menuModel.syncNowEnabled else { return }
        Task { @MainActor in await menuModel.syncNow() }
    }

    /// Edit > Find (Cmd-F): the toolbar search field takes the keyboard.
    @objc func focusSearch() {
        guard model?.showsSearch == true else { return }
        shell?.focusSearch()
    }

    @objc func goBack() {
        guard let model, model.canGoBackFromMenu else { return }
        model.closeDetail()
    }

    @objc func toggleSidebar() { shell?.toggleSidebar() }

    /// Settings… (Cmd-,): the Settings window, made once and brought to the front after.
    @objc func openSettings() {
        model?.openSettings()
    }

    @objc func openEnableSync() {
        guard let model, model.canUse(.enableSync) else { return }
        model.openEnable()
    }

    // MARK: Tool menu

    /// Edit > Select All: text being edited handles it; anywhere else (the table, the sidebar) it selects every row
    /// of the page's table (`KeyboardRouting.selectAll`).
    @objc func selectAllTools(_ sender: Any?) {
        // Only with the main window in front: a sheet or the Settings window has its own Select All.
        let mainKey = NSApp.keyWindow != nil && NSApp.keyWindow === shell?.window && shell?.window.attachedSheet == nil
        let holder = ToolNSTableView.holder(of: NSApp.keyWindow?.firstResponder)
        switch KeyboardRouting.selectAll(holder: holder, pageTableShowing: mainKey && model?.pageTableShowing == true) {
        case .pageTable: model?.selectAllRows()
        case .responderChain: _ = NSApp.sendAction(#selector(NSText.selectAll(_:)), to: nil, from: sender)
        }
    }

    @objc func toolOpen() {
        guard let model else { return }
        if model.catalogTableShowing {
            if let id = model.selectedCatalogRowIDs.first { model.showCatalogDetail(id) }
        } else if let id = model.selectedRows.first?.id {
            model.showDetail(id)
        }
    }

    @objc func toolShowInFinder() {
        guard let model else { return }
        let ids = model.selectedRows.map(\.id)
        Task { @MainActor in await model.performRowAction(.showInFinder, ids: ids) }
    }

    @objc func toolRemove() {
        guard let model else { return }
        Task { @MainActor in if await !model.removeSelected() { NSSound.beep() } }
    }

    /// One of the selection's own fixes (Turn on, Add to Scenery, Choose a copy...).
    @objc func toolRun(_ sender: NSMenuItem) {
        guard let model, let action = (sender.representedObject as? ToolMenuPick)?.action else { return }
        if model.catalogTableShowing {
            Task { @MainActor in await model.performCatalogSelection(action) }
            return
        }
        if model.archiveTableShowing {
            let ids = model.selectedArchiveRowIDs
            Task { @MainActor in await model.performArchiveAction(action, ids: ids) }
            return
        }
        let ids = model.selectedRows.map(\.id)
        Task { @MainActor in await model.performRowAction(action, ids: ids) }
    }

    final class ToolMenuPick: NSObject {
        let action: RowMenuAction
        init(_ action: RowMenuAction) { self.action = action }
    }

    /// The selection's fixes go between Show in Finder and Remove; Remove names how many tools.
    func menuNeedsUpdate(_ menu: NSMenu) {
        guard let model, menu.items.contains(where: { $0.action == #selector(toolOpen) }) else { return }
        menu.items.filter { $0.tag == 100 }.forEach(menu.removeItem)
        let onCatalog = model.catalogTableShowing
        let onArchive = model.archiveTableShowing
        // On the catalog the selection's own entry is Install (N), Update or Undo; Show in Finder and Remove are off.
        // On the Archive it is Add back, Show backup in Finder or Undo; Remove stays off.
        let entries = onCatalog ? model.catalogMenuEntries(for: model.selectedCatalogRowIDs)
            : onArchive ? model.archiveMenuEntries(for: model.selectedArchiveRowIDs)
            : model.menuEntries(for: model.selectedRows.map(\.id))
        let remove = menu.items.first { $0.action == #selector(toolRemove) }
        remove?.title = VisibleText.escaped(entries.last(where: { $0.action == .row(.remove) })?.title ?? Copy.text(.remove))
        guard let anchor = menu.items.firstIndex(where: { $0.action == #selector(toolShowInFinder) }) else { return }
        var at = anchor + 1
        for entry in entries {
            if onArchive {
                guard entry.action != .separator else { continue }
            } else if onCatalog {
                guard entry.action != .open, entry.action != .separator else { continue }
            } else {
                guard case .row(let action) = entry.action, action != .remove else { continue }
            }
            let item = NSMenuItem(title: VisibleText.escaped(entry.title), action: #selector(toolRun(_:)), keyEquivalent: "")
            item.target = self
            item.tag = 100
            item.isEnabled = entry.enabled
            item.representedObject = ToolMenuPick(entry.action)
            if entry.action == .row(.openInPortal) { item.image = ExternalLinkArrow.image }
            menu.insertItem(item, at: at)
            at += 1
        }
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        switch item.action {
        case #selector(toolOpen):
            return model?.toolOpenEnabled ?? false
        case #selector(toolShowInFinder):
            return model?.toolRowsMenuEnabled ?? false
        case #selector(toolRun(_:)):
            return model?.toolMenuEnabled ?? false
        case #selector(toolRemove):
            // Command-Delete in a text field edits the text; Remove is off when the row menu's Remove is.
            return (model?.toolRemoveEnabled ?? false) && !(NSApp.keyWindow?.firstResponder is NSText)
        case #selector(scanAgain):
            return model?.canScanAgain ?? false
        case #selector(addRepository):
            return model?.canAddRepository ?? false
        case #selector(refreshRepository), #selector(removeRepository):
            return model?.canRefreshRepository ?? false
        case #selector(openMyTools), #selector(openShare), #selector(openRequestMcp):
            return model?.portalMenuAvailable ?? false
        case #selector(syncNow):
            // Teams only: absent otherwise. While it runs the title says so; unavailable, the reason is the tooltip.
            let visible = menuModel?.visible ?? false
            item.isHidden = !visible
            item.title = menuModel?.syncNowTitle ?? Copy.text(.menuBarSyncNow)
            item.toolTip = menuModel?.syncNowUnavailableReason
            return visible && (menuModel?.syncNowEnabled ?? false)
        case #selector(focusSearch):
            return model?.showsSearch ?? false
        case #selector(goBack):
            return model?.canGoBackFromMenu ?? false
        case #selector(openSettings):
            return model?.canOpenSettings ?? false
        case #selector(openEnableSync):
            return model?.canUse(.enableSync) ?? false
        case #selector(toggleSidebar):
            item.title = Copy.text(shell?.sidebarCollapsed == false ? .menuHideSidebar : .menuShowSidebar)
            return shell?.sidebarAvailable ?? false
        default:
            return true
        }
    }

    /// Free mode: closing the window quits. While the menu bar item exists (Teams mode) the app keeps running.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        AppLifecyclePolicy.shouldTerminateAfterLastWindowClosed(hasStatusItem: menuBar?.hasStatusItem == true)
    }

    /// Quit (or the last window closing) during a sign-in: stop `auth
    /// login` and remove the agent the app installed, for up to a few
    /// seconds. During a runner command (manage, restore...): let it and
    /// the app's steps after it finish, for up to 30 seconds. Whatever is
    /// left is cleaned up at the next launch.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let model, model.hasWorkRunning else { return .terminateNow }
        Task { @MainActor in
            _ = await model.prepareToQuit(enableTimeout: 5, commandTimeout: 30)
            NSApp.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}
