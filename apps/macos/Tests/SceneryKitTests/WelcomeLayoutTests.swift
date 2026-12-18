import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct WelcomeLayoutTests {
    @Test func strings() {
        let expected: [(CopyKey, String)] = [
            (.welcomeTitle, "Take charge of the AI tools on this Mac"),
            (.welcomeLineScan, "Scenery scans this Mac for skills, plugins and MCP servers. The scan runs here and nothing is sent."),
            (.welcomeLineBackup, "It looks after the skills it finds and backs up the originals, so you can always put them back."),
            (.welcomeLineAction, "Anything that fails the basic check waits for you in Action needed. MCP servers are listed only."),
            (.getStartedButton, "Get started"),
            (.welcomeCompanyLink, "My company uses Scenery"),
            (.welcomeTeamsLine, "Scenery for Teams adds IT review and sync across your team."),
            (.welcomeLearnMore, "Learn more"),
            (.appName, "Scenery"),
        ]
        for (key, text) in expected {
            #expect(Copy.text(key) == text, "\(key)")
            let lower = text.lowercased()
            for word in ["manage", "managed", "managing"] { #expect(!lower.contains(word), "\(key) has \(word)") }
        }
    }

    private func started(_ inventory: String?) async throws -> (AppModel, AppFolder) {
        let folder = tempFolder()
        if let inventory {
            _ = try ScanStore(folder: folder).save(InventorySnapshot(
                inventory: try Fixtures.inventory(inventory), raw: try Fixtures.data(inventory)))
        }
        let f = try FakeRunnerClient()
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: try FakeHandoverClient(status: .success(try Fixtures.status("status-none.json"))),
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        return (m, folder)
    }

    @Test func preferredSize() async throws {
        let (welcome, f1) = try await started(nil); defer { cleanUp(f1) }
        #expect(welcome.route == .welcome)
        #expect(welcome.preferredContentSize == CGSize(width: 600, height: 380))
        let (results, f2) = try await started("inventory-managed.json"); defer { cleanUp(f2) }
        #expect(results.route == .results)
        #expect(results.preferredContentSize == nil)
    }

    @Test func nothingPreferredWhileStarting() throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: try FakeHandoverClient(status: .success(try Fixtures.status("status-none.json"))),
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        #expect(m.isStarting)
        #expect(m.preferredContentSize == nil)
        #expect(m.showsWindowTitle)
    }

    @Test func titleShowsOnEveryScreenButWelcome() async throws {
        let (welcome, f1) = try await started(nil); defer { cleanUp(f1) }
        #expect(!welcome.showsWindowTitle)
        #expect(welcome.windowTitle == "Welcome", "kept for VoiceOver and the Window menu")
        let (results, f2) = try await started("inventory-managed.json"); defer { cleanUp(f2) }
        #expect(results.showsWindowTitle)
    }

    @Test func minimumContentSize() {
        typealias S = WelcomeWindowSizing
        // Welcome cannot be dragged below its own block; every other screen keeps the main window's minimum.
        #expect(S.minimumContentSize(preferred: S.welcomeSize) == CGSize(width: 600, height: 380))
        #expect(S.minimumContentSize(preferred: nil) == CGSize(width: 900, height: 560))
        #expect(S.clamped(CGSize(width: 500, height: 300), preferred: S.welcomeSize) == CGSize(width: 600, height: 380))
        #expect(S.clamped(CGSize(width: 700, height: 500), preferred: S.welcomeSize) == CGSize(width: 700, height: 500))
        #expect(S.clamped(CGSize(width: 700, height: 500), preferred: nil) == CGSize(width: 900, height: 560))
    }

    @Test func launchRevealWaitsForTheRoute() {
        typealias R = LaunchReveal
        #expect(!R.windowReady(isStarting: true, waited: 0.2))
        #expect(R.windowReady(isStarting: false, waited: 0.2))
        // A slow check still shows a window.
        #expect(R.windowReady(isStarting: true, waited: R.cap))
    }

    @Test func sizingDecision() {
        let size = CGSize(width: 600, height: 380)
        typealias S = WelcomeWindowSizing
        // Entering Welcome shrinks the window, unless it is full screen or the user resized it.
        #expect(S.action(preferred: size, isFullScreen: false, userResized: false, shrunk: false) == .shrink(size))
        #expect(S.action(preferred: size, isFullScreen: true, userResized: false, shrunk: false) == .none)
        #expect(S.action(preferred: size, isFullScreen: false, userResized: true, shrunk: false) == .none)
        // Already shrunk: nothing more to do while on Welcome.
        #expect(S.action(preferred: size, isFullScreen: false, userResized: false, shrunk: true) == .none)
        // Leaving restores the saved frame; in full screen it waits until the window leaves it.
        #expect(S.action(preferred: nil, isFullScreen: false, userResized: false, shrunk: true) == .restore)
        #expect(S.action(preferred: nil, isFullScreen: false, userResized: true, shrunk: true) == .restore)
        #expect(S.action(preferred: nil, isFullScreen: true, userResized: false, shrunk: true) == .none)
        #expect(S.action(preferred: nil, isFullScreen: false, userResized: false, shrunk: false) == .none)
    }
}
