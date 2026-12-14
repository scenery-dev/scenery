import Foundation
import Testing
@testable import SceneryKit

/// Disable is gone for everything Scenery can remove: the state button reads Remove, the row disappears after it
/// and a short notice says how to get the tool back. Enable stays for a tool that is off, and a plugin Claude Code
/// installed itself keeps Disable (the runner cannot remove it).
@MainActor
struct RemoveNotDisableTests {
    final class Opened: @unchecked Sendable { var urls: [URL] = [] }

    private func free(_ item: InventoryItem) -> RowPresentation { RowPresenter.make(item, managementAllowed: true) }

    private func sharedPlugin(_ state: ItemState) -> InventoryItem {
        makeItem(id: "plugin:shared:writing@scn-o-r", kind: .plugin, client: "shared", name: "writing@scn-o-r",
                 state: state, enabled: state != .disabled)
    }

    private func teamsSkill(_ name: String, sync: ItemSync, state: ItemState) -> InventoryItem {
        let b = makeItem(kind: .skill, client: "shared", name: name, state: state)
        return InventoryItem(id: b.id, kind: b.kind, client: b.client, name: b.name, path: b.path, contentHash: nil,
                             state: b.state, enabled: nil, marketplace: nil, protected: false, paidOnly: false,
                             check: b.check, sync: sync)
    }

    /// An inventory snapshot of `file` without the items `drop`.
    private func without(_ drop: Set<String>, from file: String) throws -> InventorySnapshot {
        let base = try Fixtures.inventory(file)
        let inv = Inventory(schema: base.schema, runnerVersion: base.runnerVersion, scannedAt: base.scannedAt,
                            items: base.items.filter { !drop.contains($0.id) })
        return InventorySnapshot(inventory: inv, raw: try Fixtures.data(file))
    }

    private func listed(_ m: AppModel) -> [String] {
        guard let inv = m.saved?.snapshot.inventory else { return [] }
        return ResultsSections.rows(inv, category: .all, managementAllowed: m.managementAllowed,
                                    teamsMode: m.isTeamsMode).flatMap(\.ids)
    }

    // MARK: Rows, free mode

    @Test func a_managed_skill_offers_remove_as_its_state_button_and_no_disable() {
        let r = free(makeItem(kind: .skill, client: "shared", name: "x", state: .managed))
        #expect(r.actions == [.remove, .shareWithTeam])
        #expect(!r.actions.contains(.turnOff))
        #expect(r.stateControl == .remove)
        // Remove is the button, so the menu does not repeat it.
        #expect(r.moreActions == [.details, .shareWithTeam])
    }

    @Test func a_turned_off_skill_keeps_enable_with_remove_in_its_menu() {
        let r = free(makeItem(kind: .skill, client: "shared", name: "x", state: .disabled))
        #expect(r.actions == [.turnOn, .remove])
        #expect(r.stateControl == .enable)
        #expect(r.moreActions == [.details, .remove])
    }

    @Test func a_plugin_claude_code_installed_keeps_disable_and_enable() {
        let on = free(makeItem(kind: .plugin, name: "acme@m", enabled: true))
        #expect(on.actions == [.turnOff])
        #expect(on.stateControl == .disable)
        let off = free(makeItem(kind: .plugin, name: "acme@m", state: .disabled, enabled: false))
        #expect(off.actions == [.turnOn])
        #expect(off.stateControl == .enable)
    }

    @Test func a_plugin_scenery_installed_offers_remove_not_disable() {
        let on = free(sharedPlugin(.managed))
        #expect(on.actions == [.remove])
        #expect(on.stateControl == .remove)
        let off = free(sharedPlugin(.disabled))
        #expect(off.actions == [.turnOn, .remove])
        #expect(off.stateControl == .enable)
    }

    @Test func merged_copies_of_a_managed_skill_read_remove() {
        let a = free(makeItem(id: "skill:shared:x", kind: .skill, client: "shared", name: "x", state: .managed))
        let b = free(makeItem(id: "skill:shared:x2", kind: .skill, client: "shared", name: "x", state: .managed))
        let r = RowPresenter.merge([a, b])
        #expect(r.stateControl == .remove)
        #expect(!r.actions.contains(.turnOff))
        #expect(!r.moreActions.contains(.remove))
    }

    // MARK: Rows, Teams mode

    @Test func teams_own_synced_skill_offers_remove_not_disable() {
        let item = teamsSkill("a", sync: ItemSync(state: .synced, skillId: "sk-a", own: true), state: .managed)
        let r = RowPresenter.make(item, managementAllowed: false, teamsMode: true)
        #expect(r.actions.contains(.remove) && !r.actions.contains(.turnOff))
        #expect(r.moreActions == [.details, .openInPortal, .remove])
        if case .label = r.stateControl {} else { Issue.record("Teams shows the sync state, not a button") }
    }

    @Test func teams_catalog_and_turned_off_skills_offer_no_remove() {
        let catalog = teamsSkill("a", sync: ItemSync(state: .synced, skillId: "sk-a", own: false), state: .managed)
        #expect(!RowPresenter.make(catalog, managementAllowed: false, teamsMode: true).actions.contains(.remove))
        // A turned-off skill keeps Enable (the inventory cannot say whether it is the user's own).
        let off = teamsSkill("b", sync: ItemSync(state: .turnedOff, own: false), state: .disabled)
        let r = RowPresenter.make(off, managementAllowed: false, teamsMode: true)
        #expect(r.stateControl == .enable)
        #expect(!r.actions.contains(.remove))
    }

    // MARK: Bulk bar

    @Test func bulk_disable_is_offered_only_for_a_claude_code_plugin() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        m.toggleSelection("skill:shared:fetcher")
        #expect(m.bulkActions.map(\.kind) == [.remove])
        m.toggleSelection("plugin:claude-code:acme-toolkit@acme")
        #expect(m.bulkActions.map(\.kind) == [.disable, .remove])
        #expect(m.bulkActions.first { $0.kind == .disable }?.count == 1)
    }

    // MARK: Remove and its notice

    @Test func free_mode_remove_drops_the_row_and_says_restore_brings_it_back() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        #expect(listed(m).contains("skill:shared:fetcher"))
        f.inventoryResult = .success(try without(["skill:shared:fetcher"], from: "inventory-managed.json"))
        m.requestRemove(["skill:shared:fetcher"])
        await m.confirmPendingRemove()
        #expect(f.calls.contains(.remove(["skill:shared:fetcher"])))
        #expect(!listed(m).contains("skill:shared:fetcher"))
        #expect(m.removeNotice == RemoveNotice(
            text: "Removed fetcher. A backup is kept, and Restore original setup brings it back.", portal: false))
        #expect(m.lastSummary == nil)
        m.dismissSummary()
        #expect(m.removeNotice == nil)
    }

    @Test func a_remove_that_did_not_finish_shows_the_runners_words_instead() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-disable-failed.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        m.requestRemove(["skill:shared:fetcher"])
        await m.confirmPendingRemove()
        #expect(m.removeNotice == nil)
        #expect(m.lastSummary != nil)
    }

    @Test func teams_remove_runs_local_remove_and_links_to_the_portal() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-remove-teams.json")
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let opened = Opened()
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         urlOpener: { opened.urls.append($0) })
        await m.start()
        #expect(m.isTeamsMode)
        #expect(m.confirmRemove(["skill:shared:mine"])
            == "Remove mine from this Mac? It disappears from every AI client here. You can add it again from the Scenery portal.")
        f.inventoryResult = .success(try without(["skill:shared:mine"], from: "inventory-teams.json"))
        // Only the own synced copy is sent; a held copy is dropped.
        m.requestRemove(["skill:shared:mine", "skill:shared:notes"])
        await m.confirmPendingRemove()
        #expect(f.calls.contains(.remove(["skill:shared:mine"])))
        #expect(!listed(m).contains("skill:shared:mine"))
        #expect(m.removeNotice == RemoveNotice(text: "Removed mine. You can add it again from the Scenery portal.",
                                               portal: true))
        m.openRemovedInPortal()
        #expect(opened.urls == [URL(string: "https://dev.scenery.dev/portal/skills/mine")!])
    }

    // MARK: Words

    @Test func remove_texts_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.removedOne, "Removed %@. A backup is kept, and Restore original setup brings it back."),
            (.removedMany, "Removed %d tools. A backup is kept, and Restore original setup brings them back."),
            (.removedTeamsOne, "Removed %@. You can add it again from the Scenery portal."),
            (.removedTeamsMany, "Removed %d skills. You can add them again from the Scenery portal."),
            (.removeConfirmOneTeams,
             "Remove %@ from this Mac? It disappears from every AI client here. You can add it again from the Scenery portal."),
            (.removeConfirmManyTeams,
             "Remove %d skills from this Mac? They disappear from every AI client here. You can add them again from the Scenery portal."),
        ]
        for (key, text) in expected {
            #expect(Copy.text(key) == text, "\(key)")
            #expect(!text.contains("\u{2014}"), "\(key)")
        }
    }
}
