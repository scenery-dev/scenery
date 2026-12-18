import Foundation
import Testing
@testable import SceneryKit

private let acme = "plugin:claude-code:acme-toolkit@acme"
private let userOff = "plugin:claude-code:user-off@acme"

private func item(_ file: String, _ id: String) throws -> InventoryItem {
    try #require(try Fixtures.inventory(file).items.first { $0.id == id })
}

/// A plugin turned off earlier offers Turn on, from the runner's own output.
struct PluginTurnOnTests {
    @Test func plugin_turned_off_by_scenery_shows_turn_on() throws {
        let on = try item("inventory-managed.json", acme)
        #expect(on.state == .unmanaged && on.enabled == true)
        // On: Claude Code installed it; free mode offers Remove (to the Archive), no Turn off any more.
        #expect(RowPresenter.make(on, managementAllowed: true).actions == [.remove])
        #expect(RowPresenter.make(on, managementAllowed: false).actions.isEmpty)

        let off = try item("inventory-disabled.json", acme)
        #expect(off.state == .disabled && off.enabled == false)
        // Turn on stays, with Remove beside it in free mode.
        #expect(RowPresenter.make(off, managementAllowed: true).actions == [.turnOn, .remove])
        #expect(RowPresenter.make(off, managementAllowed: false).actions == [.turnOn])
        for allowed in [true, false] {
            #expect(RowPresenter.make(off, managementAllowed: allowed).stateText == Copy.text(.stateOff))
        }
        let rows = ResultsSections.rows(try Fixtures.inventory("inventory-disabled.json"), managementAllowed: true)
        #expect(rows.first { $0.id == acme }?.actions == [.turnOn, .remove])
        #expect(rows.first { $0.id == userOff }?.actions.contains(.turnOn) == false)

        let back = try item("inventory-unmanaged.json", acme)
        #expect(back.state == .unmanaged)
    }

    @Test func plugin_the_user_disabled_shows_no_turn_on() throws {
        for file in ["inventory-unmanaged.json", "inventory-managed.json", "inventory-disabled.json"] {
            let off = try item(file, userOff)
            #expect(off.state == .unmanaged && off.enabled == false, "\(file)")
            for allowed in [true, false] {
                let r = RowPresenter.make(off, managementAllowed: allowed)
                // Never Turn on; free mode can still remove it.
                #expect(r.actions == (allowed ? [.remove] : []), "\(file)")
                #expect(r.stateText == Copy.text(.stateOffInClient))
            }
        }
    }
}

struct RunnerVersionTests {
    @Test func compares_numerically() throws {
        let v = { (s: String) in try #require(RunnerVersion(s)) }
        #expect(try v("2.9.0") < v("2.10.0"))
        #expect(try v("2.10.0") > v("2.9.9"))
        #expect(try v("10.0.0") > v("9.99.99"))
        #expect(try v("2.9.0") == v("2.9.0-rc.1"))
        #expect(try v("2.9.0+abc") == v("2.9.0"))
        for bad in ["dev", "", "2.9", "2.9.0.1", "a.b.c", "2..0", "-1.0.0"] {
            #expect(RunnerVersion(bad) == nil, "\(bad)")
        }
    }

    @Test func outdated_only_for_a_known_full_runner_with_an_agent() throws {
        let signedIn = try Fixtures.status("status-user-agent-signed-in.json")  // daemon 2.9.0
        #expect(!LaunchRouter.runnerOutdated(signedIn, bundledVersion: "2.9.0"))
        #expect(!LaunchRouter.runnerOutdated(signedIn, bundledVersion: "2.8.3"))
        #expect(LaunchRouter.runnerOutdated(signedIn, bundledVersion: "2.9.1"))
        #expect(LaunchRouter.runnerOutdated(signedIn, bundledVersion: "2.10.0"))
        #expect(!LaunchRouter.runnerOutdated(signedIn, bundledVersion: "dev"))
        // Null daemon_version: older than `status`, or never started.
        let brew = try Fixtures.status("status-brew-old-daemon.json")
        #expect(LaunchRouter.runnerOutdated(brew, bundledVersion: "2.9.0"))
        #expect(LaunchRouter.runnerOutdated(brew, bundledVersion: "dev"))
        for file in ["status-none.json", "status-free-mode.json"] {
            #expect(!LaunchRouter.runnerOutdated(try Fixtures.status(file), bundledVersion: "2.9.0"), "\(file)")
        }
        // No agent (tokens left behind) or a guessed status: no claim.
        #expect(!LaunchRouter.runnerOutdated(makeStatus(presence: .fullRunner, signedIn: true), bundledVersion: "2.9.0"))
        var guessed = makeStatus(presence: .fullRunner, installKind: .brew)
        guessed.detailsKnown = false
        #expect(!LaunchRouter.runnerOutdated(guessed, bundledVersion: "2.9.0"))
        #expect(!LaunchRouter.runnerOutdated(nil, bundledVersion: "2.9.0"))
    }
}

@MainActor
struct OldDaemonGuardTests {
    private func model(_ status: RunnerStatus, _ folder: AppFolder, appVersion: String) throws -> AppModel {
        AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                 appVersion: appVersion, handover: FakeHandoverClient(status: .success(status)),
                 bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"), home: URL(fileURLWithPath: "/Users/ada"),
                 presentations: steadyCoordinator())
    }

    @Test func older_daemon_shows_the_notice_and_offers_no_action() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-disabled.json"), raw: try Fixtures.data("inventory-disabled.json")))
        let m = try model(try Fixtures.status("status-brew-old-daemon.json"), folder, appVersion: "2.9.0")
        await m.start()
        #expect(m.route == .results)
        #expect(m.runnerOutdated)
        #expect(!m.managementAllowed && !m.enableVisible && !m.restoreAvailable)
        let p = StatusPresentation.make(try #require(m.status), bundledRunnerVersion: m.bundledRunnerVersion)
        #expect(p.notice == "The Scenery runner on this Mac has not reported its version: it is older than this app, or it has not started yet. Update it or start it before using this app to manage your AI tools.")
        let inventory = try #require(m.saved).snapshot.inventory
        let rows = ResultsSections.rows(inventory, managementAllowed: m.managementAllowed, actionsAllowed: m.rowActionsAllowed)
        #expect(rows.allSatisfy { $0.actions.isEmpty })
        m.selectAllRows()
        #expect(await m.removeSelected() == false)  // nothing can be removed: Delete beeps
        await m.perform(.turnOn, on: [acme])
        #expect(m.lastSummary == nil)
    }

    @Test func same_version_daemon_keeps_the_runner_actions() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-disabled.json"), raw: try Fixtures.data("inventory-disabled.json")))
        let m = try model(try Fixtures.status("status-user-agent-signed-in.json"), folder, appVersion: "2.9.0")
        await m.start()
        #expect(!m.runnerOutdated && m.rowActionsAllowed)
        let rows = ResultsSections.rows(try #require(m.saved).snapshot.inventory, managementAllowed: m.managementAllowed,
                                        actionsAllowed: m.rowActionsAllowed)
        #expect(rows.first { $0.id == acme }?.actions == [.turnOn])
    }
}
