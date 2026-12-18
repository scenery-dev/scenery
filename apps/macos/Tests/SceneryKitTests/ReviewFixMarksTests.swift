import Foundation
import Testing
@testable import SceneryKit

private func teams(_ name: String, _ state: SyncState, kind: ItemKind = .skill, client: String = "shared",
                   id: String? = nil, itemState: ItemState = .managed, enabled: Bool? = nil,
                   own: Bool = true) -> InventoryItem {
    let b = makeItem(id: id, kind: kind, client: client, name: name, state: itemState, enabled: enabled)
    return InventoryItem(id: b.id, kind: b.kind, client: b.client, name: b.name, path: b.path, contentHash: nil,
                         state: b.state, enabled: enabled, marketplace: nil, protected: false, paidOnly: false,
                         check: b.check, sync: ItemSync(state: state, skillId: "sk-\(name)", own: own))
}

private func inv(_ items: [InventoryItem]) -> Inventory {
    Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-14T10:00:00Z", items: items)
}

struct ReviewFixMarksTests {
    // 1. Turned-off tools are listed as Turned off, and are not in Action needed.
    @Test func turned_off_tools_are_listed_in_either_mode() {
        let free = inv([makeItem(id: "skill:shared:old", client: "shared", name: "old", state: .disabled),
                        makeItem(id: "skill:shared:on", client: "shared", name: "on", state: .managed)])
        #expect(ResultsSections.rows(free, category: .all, managementAllowed: true).map(\.name) == ["old", "on"])
        #expect(ResultsSections.categoryCounts(free, managementAllowed: true)[.all] == 2)
        #expect(ActionNeeded.rows(free, teamsMode: false, managementAllowed: true).isEmpty)

        let t = inv([teams("off", .turnedOff, itemState: .disabled), teams("on", .synced)])
        #expect(ResultsSections.rows(t, category: .all, managementAllowed: false, teamsMode: true).map(\.name) == ["off", "on"])
        #expect(ResultsSections.displayCounts(t, teamsMode: true).skills == 2)
        // Teams: Turned off (idle) does not wait on the user, even when sync attention lists it.
        let off = SyncAttentionItem(id: t.items[0].id, kind: .skill, name: "off", state: .turnedOff)
        #expect(ActionNeeded.rows(t, teamsMode: true, managementAllowed: false, attention: [off]).isEmpty)
        #expect(ResultsSections.rows(t, category: .all, managementAllowed: false, teamsMode: true)
            .first { $0.name == "off" }?.status.word == "Turned off")
        // A turned-off state read from sync alone (item state not disabled) is listed too.
        let t2 = inv([teams("off", .turnedOff)])
        #expect(ResultsSections.rows(t2, category: .all, managementAllowed: false, teamsMode: true).map(\.name) == ["off"])
        // Its page still offers Turn on and Remove.
        let page = DetailPresenter.make(free.items[0], managementAllowed: true)
        #expect(page.actions.contains(.turnOn) && page.actions.contains(.remove))
    }

    // 2. The portal page after a Teams Remove.
    @Test func the_portal_page_after_a_remove_fits_what_was_removed() {
        let own = teams("mine", .synced, own: true)
        let catalog = teams("cat", .synced, own: false)
        let mcp = teams("srv", .synced, kind: .mcp, id: "mcp:shared:srv")
        #expect(RemoveNotice.portalPage(for: [own]) == .mySkills)
        #expect(RemoveNotice.portalPage(for: [own, own]) == .mySkills)
        #expect(RemoveNotice.portalPage(for: [catalog]) == .catalog)
        #expect(RemoveNotice.portalPage(for: [own, catalog]) == .catalog)
        #expect(RemoveNotice.portalPage(for: [mcp]) == .catalog)
        #expect(RemoveNotice.portalPage(for: []) == .home)
    }

    // 3. A Scenery-installed plugin switched off in Claude Code is Turned off, never Action needed.
    @Test func a_scenery_plugin_switched_off_is_turned_off_in_both_modes_and_waits_nowhere() {
        let plugin = teams("writing", .synced, kind: .plugin, id: "plugin:shared:writing@scenery", enabled: false)
        let own = makeItem(id: "plugin:claude-code:shy@m", kind: .plugin, name: "shy@m", enabled: false)
        let i = inv([plugin, own])
        // Both plugins are listed: Scenery's as Turned off, the user's own by the sync state it has (none).
        let listed = ResultsSections.rows(i, category: .all, managementAllowed: false, teamsMode: true)
        #expect(listed.map(\.name) == ["shy@m", "writing"] && listed.last?.status.word == "Turned off")
        // Teams: Turned off does not wait on the user.
        #expect(ActionNeeded.rows(i, teamsMode: true, managementAllowed: false, attention: []).isEmpty)
        let page = DetailPresenter.make(plugin, managementAllowed: false, teamsMode: true)
        #expect(page.actions.contains(.remove))
        // Free mode: Turned off is a status here too, not a row.
        let free = makeItem(id: "plugin:shared:w@scn-o-r", kind: .plugin, client: "shared", name: "w@scn-o-r",
                            state: .managed, enabled: false)
        let fr = ActionNeeded.rows(inv([free]), teamsMode: false, managementAllowed: true)
        #expect(fr.isEmpty)
    }

    // 4. The Why names the finding, also for a not-added skill, and the button reviews it.
    @Test func a_not_added_skill_with_a_finding_names_it() {
        let item = makeItem(id: "skill:claude-code:bad", name: "bad", state: .unmanaged, status: .findings,
                            worst: .critical, findings: [makeFinding("sends data to an unknown server")])
        let rows = ActionNeeded.rows(inv([item]), teamsMode: false, managementAllowed: true)
        #expect(rows.first?.button == .reviewFinding && rows.first?.why.tone == .bad)
        #expect(rows.first?.why.word == "Critical finding: sends data to an unknown server")
    }

    // 5. The context menu offers what the details page offers.
    @Test func the_context_menu_matches_the_details_page() {
        let items: [(InventoryItem, Bool)] = [
            (makeItem(id: "skill:claude-code:a", name: "a", state: .unmanaged), false),
            (makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .disabled), false),
            (makeItem(id: "skill:shared:c", client: "shared", name: "c", state: .managed), false),
            (makeItem(kind: .mcp, name: "m"), false),
            (teams("t", .synced), true),
            (teams("u", .turnedOff, itemState: .disabled), true),
            (teams("p", .synced, kind: .plugin, id: "plugin:shared:p@scenery"), true),
        ]
        for (item, isTeams) in items {
            let row = RowPresenter.make(item, managementAllowed: !isTeams, teamsMode: isTeams)
            let page = DetailPresenter.make(item, managementAllowed: !isTeams, teamsMode: isTeams)
            let menu = row.menuActions.filter { $0 != .details }
            #expect(Set(menu) == Set(page.actions), "\(item.id)")
            #expect(menu.count == Set(menu).count)
        }
        let manage = RowPresenter.make(makeItem(id: "skill:claude-code:a", name: "a", state: .unmanaged),
                                       managementAllowed: true)
        #expect(manage.menuActions.contains(.manage))
        let lock = RowPresenter.make(makeItem(kind: .mcp, name: "m"), managementAllowed: true)
        #expect(lock.menuActions.contains(.teamsFeature))
    }

    // 7. A listed Teams row without Remove says why.
    @Test func a_listed_teams_row_without_remove_says_why() {
        let mcp = teams("srv", .tracked, kind: .mcp, client: "claude-code", id: "mcp:claude-code:srv")
        let page = DetailPresenter.make(mcp, managementAllowed: false, teamsMode: true)
        #expect(!page.actions.contains(.remove))
        #expect(page.removalNote == Copy.text(.detailNotRemovableNotInstalled))
        let plugin = teams("pl@m", .tracked, kind: .plugin, client: "cursor", id: "plugin:cursor:pl@m")
        #expect(DetailPresenter.make(plugin, managementAllowed: false, teamsMode: true).removalNote
                == Copy.text(.detailNotRemovableNotInstalled))
        // Claude Code's own plugin keeps its own sentence; a synced row (Remove offered) has none.
        let cc = teams("cc@m", .tracked, kind: .plugin, client: "claude-code", id: "plugin:claude-code:cc@m")
        #expect(DetailPresenter.make(cc, managementAllowed: false, teamsMode: true).removalNote
                == Copy.text(.detailNotRemovableClaudePlugin))
        let ok = teams("srv2", .synced, kind: .mcp, id: "mcp:shared:srv2")
        #expect(DetailPresenter.make(ok, managementAllowed: false, teamsMode: true).removalNote == nil)
        #expect(Copy.text(.detailNotRemovableNotInstalled) == "Scenery did not install this, so it cannot remove it.")
    }
}
