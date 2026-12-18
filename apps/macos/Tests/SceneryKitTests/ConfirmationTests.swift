import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"

/// Return does nothing on what cannot be undone, Esc cancels; a reversible one keeps Return on the action.
extension ConfirmationTests {
    private func askModel(folder: AppFolder) async throws -> AppModel {
        let file = "inventory-market.json"
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
        try MarketStore(folder: folder).save(try Fixtures.market("market-add.json").report)
        let m = AppModel(runner: ScriptedRunner([try Fixtures.inventory(file)]),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: nil, home: folder.url, presentations: steadyCoordinator(),
                         market: try FakeMarketClient(), marketStore: MarketStore(folder: folder))
        await m.start()
        return m
    }

    @Test func irreversibleHasNoDefault() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await askModel(folder: folder)
        let held = UseCopyRequest(heldID: "skill:claude-code:notes", name: "notes", path: "~/x", own: true,
                                  publishedID: "skill:shared:notes")
        let irreversible: [(Presentation, String)] = [
            (.restoreConfirm, "restore original setup"), (.statusRestoreConfirm, "status restore"),
            (.removeConfirm(["skill:shared:fetcher"]), "remove"),
            (.useCopyConfirm(held), "use this copy"),
            (.removeRepositoryConfirm(repo), "remove repository"),
            (.signOutConfirm, "sign out"),
            (.marketUninstallConfirm(["market:\(repo):skill:plugins/writing/skills/proofread"]), "uninstall"),
            // Their own text says the app cannot undo them and the app has no way back: no default button.
            (.manageConfirm(["skill:shared:fetcher"]), "Add to Scenery: only a whole-Mac restore puts one tool back"),
            (.marketUpdateConfirm(MarketUpdateRequest(install: [], update: ["x"], fromSelection: false)),
             "Marketplace update: the app cannot go back to the replaced copy"),
            (.addBackConfirm(["skill:shared:notes"]), "Teams add back: Remove leaves it in the portal, not the Archive"),
            (.addBackConfirm(["skill:shared:a", "skill:shared:b"]), "Teams add back of several"),
        ]
        for (p, name) in irreversible {
            let c = try #require(m.confirmation(for: p), "\(name)")
            #expect(c.isIrreversible, "\(name)")
            #expect(c.defaultChoice == nil, "\(name)")
            #expect(c.choice(for: .returnKey) == nil, "\(name): Return does nothing")
            #expect(c.choice(for: .escape) == .cancel, "\(name): Esc cancels")
            #expect(c.buttons.map(\.isDefault) == [false, false], "\(name): neither button is the default")
            #expect(c.buttons.first?.role == .cancel && c.buttons.last?.role == .destructive, "\(name)")
        }
    }

    /// Turn on: Remove takes the tool out of the AI clients again wherever the app may remove tools, so Return
    /// stays on the action and the text names Remove. Under a full runner the app removes nothing: no way back.
    @Test func turnOnIsReversibleWhereRemoveExists() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await askModel(folder: folder)
        #expect(m.managementAllowed)
        let c = try #require(m.confirmation(for: .turnOnConfirm(["skill:shared:fetcher"])))
        #expect(c.message.contains("Remove takes it out of them again") && !c.message.contains("stays on"))
        m.lastPresence = .fullRunner
        #expect(!m.managementAllowed)
        let stuck = try #require(m.confirmation(for: .turnOnConfirm(["skill:shared:fetcher"])))
        #expect(stuck.isIrreversible && stuck.defaultChoice == nil && stuck.choice(for: .returnKey) == nil)
        #expect(stuck.message.contains("cannot remove it here"))
    }

    @Test func turnOnIsReversible() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await askModel(folder: folder)
        let reversible: [Presentation] = [
            .turnOnConfirm(["skill:shared:fetcher"]), .restartRunnerConfirm,
        ]
        for p in reversible {
            let c = try #require(m.confirmation(for: p), "\(p.kind)")
            #expect(!c.isIrreversible, "\(p.kind)")
            #expect(c.defaultChoice == .confirm, "\(p.kind)")
            #expect(c.choice(for: .returnKey) == .confirm, "\(p.kind)")
            #expect(c.choice(for: .escape) == .cancel, "\(p.kind)")
            let b = c.buttons
            #expect(b.first?.role == .cancel && b.last?.role == .confirm && b.last?.isDefault == true, "\(p.kind)")
        }
    }

    @Test func installWithFindingsDefaultsToCancel() {
        let one = Confirmation.installAnyway(names: ["fetcher"])
        #expect(one.title == "Install fetcher anyway?")
        #expect(one.message == "The basic check found this. It can miss things, and a finding is not proof of harm.")
        #expect(one.defaultChoice == .cancel && !one.isIrreversible)
        #expect(one.choice(for: .returnKey) == .cancel && one.choice(for: .escape) == .cancel)
        // Install anyway (secondary) first, Cancel (the default) trailing.
        #expect(one.buttons.map(\.label) == ["Install anyway", "Cancel"])
        #expect(one.buttons.map(\.isDefault) == [false, true])
        #expect(one.buttons.last?.role == .cancel)
        #expect(Confirmation.installAnyway(names: ["a", "b", "c"]).title == "Install 3 tools anyway?")
    }
}
