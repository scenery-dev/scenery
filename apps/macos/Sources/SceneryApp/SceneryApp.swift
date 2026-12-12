import AppKit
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
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuItemValidation {
    private var shell: WindowShell?
    private var model: AppModel?

    func applicationDidFinishLaunching(_ notification: Notification) {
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
            presentations: PresentationCoordinator(isWindowVisible: { [weak window] in
                // A sheet that never appeared is cleared only while the window could show it.
                guard let window else { return false }
                return window.isVisible && !window.isMiniaturized && window.occlusionState.contains(.visible)
                    && !NSApp.isHidden && window.canBecomeKey
            }),
            market: market, marketStore: MarketStore(folder: folder),
            urlOpener: { ExternalLinks.openURL($0) },
            revealCopy: { ExternalLinks.revealInFinder($0) })
        Task { @MainActor in await model.start() }
        self.model = model
        shell.install(model: model)
        window.center()
        window.makeKeyAndOrderFront(nil)
        self.shell = shell
        NSApp.activate(ignoringOtherApps: true)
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

    @objc func goBack() {
        guard let model, model.canGoBackFromMenu else { return }
        model.closeDetail()
    }

    @objc func toggleSidebar() { shell?.toggleSidebar() }

    @objc func openSettings() {
        guard let model, model.canOpenSettings else { return }
        model.selectSidebar(.settings)
    }

    @objc func showStatus() {
        guard let model, model.canUse(.status) else { return }
        model.showStatus()
    }

    @objc func openEnableSync() {
        guard let model, model.canUse(.enableSync) else { return }
        model.openEnable()
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        switch item.action {
        case #selector(scanAgain):
            return model?.canScanAgain ?? false
        case #selector(addRepository):
            return model?.canAddRepository ?? false
        case #selector(refreshRepository):
            return model?.canRefreshRepository ?? false
        case #selector(goBack):
            return model?.canGoBackFromMenu ?? false
        case #selector(openSettings):
            return model?.canOpenSettings ?? false
        case #selector(showStatus):
            return model?.canUse(.status) ?? false
        case #selector(openEnableSync):
            return model?.canUse(.enableSync) ?? false
        case #selector(toggleSidebar):
            item.title = Copy.text(shell?.sidebarCollapsed == false ? .menuHideSidebar : .menuShowSidebar)
            return shell?.sidebarAvailable ?? false
        default:
            return true
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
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
