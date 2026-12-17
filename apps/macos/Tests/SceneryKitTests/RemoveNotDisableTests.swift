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
        #expect(r.moreActions == [.details, .remove, .shareWithTeam])
    }

    @Test func a_turned_off_skill_keeps_enable_with_remove_in_its_menu() {
        let r = free(makeItem(kind: .skill, client: "shared", name: "x", state: .disabled))
        #expect(r.actions == [.turnOn, .remove])
        #expect(r.moreActions == [.details, .turnOn, .remove])
    }

    @Test func a_plugin_claude_code_installed_offers_remove_and_turn_on_when_off_earlier() {
        let on = free(makeItem(kind: .plugin, name: "acme@m", enabled: true))
        #expect(on.actions == [.remove] && on.removable)
        let off = free(makeItem(kind: .plugin, name: "acme@m", state: .disabled, enabled: false))
        #expect(off.actions == [.turnOn, .remove])
    }

    @Test func a_plugin_scenery_installed_offers_remove_not_disable() {
        let on = free(sharedPlugin(.managed))
        #expect(on.actions == [.remove])
        let off = free(sharedPlugin(.disabled))
        #expect(off.actions == [.turnOn, .remove])
    }

    @Test func merged_copies_of_a_managed_skill_read_remove() {
        let a = free(makeItem(id: "skill:shared:x", kind: .skill, client: "shared", name: "x", state: .managed))
        let b = free(makeItem(id: "skill:shared:x2", kind: .skill, client: "shared", name: "x", state: .managed))
        let r = RowPresenter.merge([a, b])
        #expect(r.moreActions.contains(.remove))
    }

    // MARK: Rows, Teams mode

    @Test func teams_own_synced_skill_offers_remove_not_disable() {
        let item = teamsSkill("a", sync: ItemSync(state: .synced, skillId: "sk-a", own: true), state: .managed)
        let r = RowPresenter.make(item, managementAllowed: false, teamsMode: true)
        #expect(r.actions.contains(.remove) && r.removable)
        #expect(r.moreActions == [.details, .remove, .openInPortal])
        #expect(r.mark == .online)
    }

    @Test func teams_catalog_skills_offer_remove_and_turned_off_skills_do_not() {
        let catalog = teamsSkill("a", sync: ItemSync(state: .synced, skillId: "sk-a", own: false), state: .managed)
        #expect(RowPresenter.make(catalog, managementAllowed: false, teamsMode: true).actions.contains(.remove))
        // A turned-off skill keeps Enable (the inventory cannot say whether it is the user's own).
        let off = teamsSkill("b", sync: ItemSync(state: .turnedOff, own: false), state: .disabled)
        let r = RowPresenter.make(off, managementAllowed: false, teamsMode: true)
        #expect(!r.actions.contains(.remove))
    }

    // MARK: Bulk bar

    @Test func remove_is_the_only_bulk_action_and_a_claude_code_plugin_can_be_ticked() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        m.toggleSelection("skill:shared:fetcher")
        #expect(m.bulkActions.map(\.kind) == [.remove])
        m.toggleSelection("plugin:claude-code:acme-toolkit@acme")
        #expect(m.bulkActions.map(\.kind) == [.remove])
        #expect(m.selection.contains("plugin:claude-code:acme-toolkit@acme"))
        // Both go to the Archive, so the bulk Remove runs at once.
        #expect(m.bulkActions.first?.asks == false)
        // The official marketplace's plugin is never offered.
        m.toggleSelection("plugin:claude-code:github@claude-plugins-official")
        #expect(!m.selection.contains("plugin:claude-code:github@claude-plugins-official"))
    }

    // MARK: Remove and its notice

    @Test func free_mode_remove_drops_the_row_and_says_it_is_in_the_archive() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        #expect(listed(m).contains("skill:shared:fetcher"))
        f.inventoryResult = .success(try without(["skill:shared:fetcher"], from: "inventory-managed.json"))
        await m.requestRemove(["skill:shared:fetcher"])
        await m.confirmPendingRemove()
        #expect(f.calls.contains(.remove(["skill:shared:fetcher"])))
        #expect(!listed(m).contains("skill:shared:fetcher"))
        #expect(m.removeNotice == RemoveNotice(text: "Removed fetcher. It is in the Archive.", link: .archive))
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
        await m.requestRemove(["skill:shared:fetcher"])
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
        #expect((m.confirmRemoveTitle(["skill:shared:mine"]) + " " + m.confirmRemove(["skill:shared:mine"]))
            == "Remove mine from this Mac? It disappears from every AI client here. You can add it again from the Scenery portal.")
        f.inventoryResult = .success(try without(["skill:shared:mine"], from: "inventory-teams.json"))
        // Only the own synced copy is sent; a held copy is dropped.
        await m.requestRemove(["skill:shared:mine", "skill:shared:notes"])
        await m.confirmPendingRemove()
        #expect(f.calls.contains(.remove(["skill:shared:mine"])))
        #expect(!listed(m).contains("skill:shared:mine"))
        #expect(m.removeNotice == RemoveNotice(text: "Removed mine. You can add it again from the Scenery portal.",
                                               link: .portal))
        m.openRemovedInPortal()
        #expect(opened.urls == [URL(string: "https://dev.scenery.dev/portal/skills/mine")!])
    }

    // MARK: Words

    @Test func remove_texts_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.removedOne, "Removed %@. It is in the Archive."),
            (.removedMany, "Removed %d tools. They are in the Archive."),
            (.removedMarketOne, "Removed %@. You can install it again from the Marketplace."),
            (.removedMarketMany, "Removed %d tools. You can install them again from the Marketplace."),
            (.removedTeamsOne, "Removed %@. You can add it again from the Scenery portal."),
            (.removedTeamsMany, "Removed %d tools. You can add them again from the Scenery portal."),
            (.removeConfirmOne, "It disappears from every AI client. It goes to the Archive, where you can add it back."),
            (.removeConfirmMarketOne,
             "It disappears from every AI client. You can install it again from the Marketplace."),
            (.removeConfirmOneTeams,
             "It disappears from every AI client here. You can add it again from the Scenery portal."),
            (.removeConfirmManyTeams,
             "They disappear from every AI client here. You can add them again from the Scenery portal."),
        ]
        for (key, text) in expected {
            #expect(Copy.text(key) == text, "\(key)")
            #expect(!text.contains("\u{2014}"), "\(key)")
            // The way back is the Archive, the Marketplace or the portal, never a whole-Mac restore.
            #expect(!text.contains("Restore original setup"), "\(key)")
        }
    }
}
