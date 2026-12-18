import Foundation
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// The Archive (what was removed from this Mac, and Add back), the notice a Remove leaves, Remove on every removable
/// Teams row, and Teams Action needed agreeing with the marks.
@MainActor
struct ArchiveTests {
    final class Opened: @unchecked Sendable { var urls: [URL] = [] }

    private func inv(_ items: [InventoryItem]) -> Inventory {
        Inventory(schema: 1, runnerVersion: "2.9.0", scannedAt: "2026-12-14T10:00:00Z", items: items)
    }

    private func snapshot(_ items: [InventoryItem]) -> InventorySnapshot {
        InventorySnapshot(inventory: inv(items), raw: Data("{}".utf8))
    }

    private func with(_ item: InventoryItem, sync: ItemSync? = nil, source: InventorySource? = nil) -> InventoryItem {
        InventoryItem(id: item.id, kind: item.kind, client: item.client, name: item.name, path: item.path,
                      contentHash: item.contentHash, state: item.state, enabled: item.enabled,
                      marketplace: item.marketplace, protected: false, paidOnly: false, check: item.check,
                      source: source, sync: sync)
    }

    private func freeModel(_ f: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return m
    }

    private func teamsModel(_ f: FakeRunnerClient, _ folder: AppFolder, opened: Opened = Opened()) async throws -> AppModel {
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         urlOpener: { opened.urls.append($0) })
        await m.start()
        return m
    }

    private func local(_ file: String) throws -> LocalCommandResult {
        LocalCommandResult(report: try Fixtures.report(file), exitCode: try Fixtures.entry(file).exit)
    }

    // MARK: Loading

    @Test func launching_reads_no_archive_and_opening_the_page_does() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-managed.json"), raw: try Fixtures.data("inventory-managed.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        #expect(f.calls.isEmpty, "launching runs nothing")
        #expect(m.archive == nil && m.archiveRows.isEmpty)
        // Other pages read nothing either.
        m.selectSidebar(.category(.needsYou))
        m.selectSidebar(.category(.all))
        #expect(!f.calls.contains(.archive))

        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        #expect(m.sidebarSelection == .archive)
        #expect(f.calls == [.archive])
        #expect(m.archiveRows.map(\.name) == ["notes"])
        #expect(m.archiveRows.first?.kindLabel == "Skill")
        #expect(m.archiveRows.first?.removedText.hasPrefix("Removed") == false)
        // Nothing to tick on the Archive, and the kind lists stay out of it.
        #expect(m.listedRowIDs.isEmpty)
        #expect(ResultsSections.rows(m.saved!.snapshot.inventory, category: .archive, managementAllowed: true).isEmpty)
        // Opening it again reads it again.
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        #expect(f.calls == [.archive, .archive])
    }

    @Test func an_empty_archive_and_a_failed_read() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive-empty.json"))
        let m = await freeModel(f, folder)
        await m.loadArchive()
        #expect(m.archive != nil && m.archiveRows.isEmpty && m.archiveError == nil)
        #expect(Copy.text(.archiveEmpty) == "Nothing has been removed from this Mac")
        f.archiveResult = .failure(.unreadableOutput(exitCode: 1, stderr: "locked"))
        await m.loadArchive()
        #expect(m.archiveError == .unreadableOutput(exitCode: 1, stderr: "locked"))
        #expect(!m.archiveLoading)
    }

    @Test func removed_times_read_in_words() {
        let now = RunnerJSON.parseDate("2026-12-14T10:00:00Z")!
        #expect(ArchivePresenter.removedText(nil, now: now) == "Earlier")
        #expect(ArchivePresenter.removedText(now.addingTimeInterval(-20), now: now) == "Just now")
        let twoDays = ArchivePresenter.removedText(now.addingTimeInterval(-2 * 86_400), now: now)
        #expect(twoDays.contains("2"))
    }

    @Test func columns() {
        let columns = ToolColumns.archive()
        #expect(columns.map(\.id) == ["name", "kind", "removed", "actions"])
        #expect(columns.map(\.width) == [nil, 130, 160, 112])
        let entries = RowMenu.archiveEntries(canUndo: false)
        #expect(entries.map(\.title) == ["Add back", "Show backup in Finder"])
        #expect(entries.map(\.action) == [.addBack, .showInFinder])
        #expect(RowMenu.archiveEntries(canUndo: true).map(\.action) == [.undo])
        // No backup path: Show backup in Finder is dimmed, Add back is not.
        #expect(RowMenu.archiveEntries(canUndo: false, hasBackup: false).map(\.enabled) == [true, false])
        #expect(entries.map(\.enabled) == [true, true])
    }

    /// The Removed cell keeps the removal time in full as its hover text; the help is not the relative words.
    @Test func removedCellKeepsTheAbsoluteDateAsItsTooltip() throws {
        let report = try Fixtures.archive("local-archive.json")
        let rows = ArchivePresenter.rows(report).map(ArchiveListRow.archived)
        let table = ArchiveView.tableRows(rows, busy: false)
        let help = try #require(table.first?.cellHelp["removed"])
        #expect(!help.isEmpty && help != table.first?.sortText("removed"), "the date in full, not the relative words")
        #expect(table.first?.cells["removed"] == .text(ArchivePresenter.rows(report)[0].removedText, secondary: false,
                                                       truncation: .byTruncatingTail))
    }

    @Test func removedColumnIsRelative() {
        let now = RunnerJSON.parseDate("2026-12-14T10:00:00Z")!
        let text = ArchivePresenter.removedText(now.addingTimeInterval(-14 * 86_400), now: now)
        #expect(text == "2 weeks ago")
        #expect(!text.contains("Removed"))
    }

    // MARK: Add back

    /// Free mode: Add back can be undone, so it runs at once and the row stays, "Added back", with Undo (the row says
    /// it; no notice).
    @Test func add_back_restores_the_tool_and_says_so() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        f.restoreOneResult = .success(try local("local-restore-one.json"))
        let m = await freeModel(f, folder)
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        // After it, the runner lists nothing in the Archive.
        f.archiveResult = .success(try Fixtures.archive("local-archive-empty.json"))
        let before = f.calls.count
        await m.addBack("skill:shared:notes")
        #expect(Array(f.calls.dropFirst(before)) == [.restoreOne(["skill:shared:notes"]), .inventory, .archive])
        #expect(m.addBackNotice == nil, "the row says it")
        #expect(m.lastSummary == nil && m.actionMessage == nil && m.error == nil)
        #expect(m.archiveRows.isEmpty)
        #expect(m.archiveListRows.map(\.id) == ["addedBack\u{1F}skill:shared:notes"])
        #expect(m.addedBackRows.first?.ids == ["skill:shared:notes"])
        #expect(m.sidebarSelection == .archive, "the page stays")
    }

    @Test func add_back_when_the_name_is_taken_shows_the_runners_words_and_changes_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        f.restoreOneResult = .success(try local("local-restore-one-name-taken.json"))
        let m = await freeModel(f, folder)
        await m.loadArchive()
        await m.addBack("skill:shared:notes")
        let words = try Fixtures.report("local-restore-one-name-taken.json").results[0].message
        #expect(m.actionMessage == nil, "the sheet says it, not the inline notice")
        #expect(m.presentations.current?.presentation == .addBackRefused(AddBackRefusal(name: "notes", message: words)))
        #expect(m.addBackNotice == nil && m.lastSummary == nil && m.error == nil)
        #expect(m.archiveRows.map(\.id) == ["skill:shared:notes"], "still in the Archive")
    }

    @Test func nameTakenIsSheet() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        f.restoreOneResult = .success(try local("local-restore-one-name-taken.json"))
        let m = await freeModel(f, folder)
        await m.loadArchive()
        await m.addBack("skill:shared:notes")
        guard case .addBackRefused(let refusal)? = m.presentations.current?.presentation else {
            Issue.record("expected the refusal sheet"); return
        }
        #expect(m.addBackNotice == nil && m.actionMessage == nil)
        #expect(refusal.title == "notes is already on this Mac")
        #expect(refusal.message == (try Fixtures.report("local-restore-one-name-taken.json").results[0].message))
        #expect(Copy.text(.ok) == "OK")
    }

    /// OK and Escape (the system closing the sheet) both leave the coordinator idle and the Archive as it was.
    @Test func closingTheRefusalSheetChangesNothing() async throws {
        for byEscape in [false, true] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let f = try FakeRunnerClient(inventory: "inventory-managed.json")
            f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
            f.restoreOneResult = .success(try local("local-restore-one-name-taken.json"))
            let m = await freeModel(f, folder)
            await m.loadArchive()
            let before = m.archiveListRows
            await m.addBack("skill:shared:notes")
            #expect(m.presentations.current?.presentation.kind == .addBackRefused)
            if byEscape { m.presentations.dismiss(.addBackRefused) } else { m.closeAddBackRefused() }
            viewReportsDismissed(m.presentations)
            #expect(m.presentations.isIdle && m.presentations.current == nil)
            #expect(m.archiveListRows == before, "nothing was added back")
            #expect(m.actionMessage == nil && m.addBackNotice == nil)
        }
    }

    @Test func name_taken_in_a_summary_is_the_runners_words_not_a_rescan_notice() throws {
        let s = ActionSummarizer.summarize(try local("local-restore-one-name-taken.json"))
        #expect(s.changed.isEmpty && s.failures.isEmpty)
        #expect(s.notices.map(\.text) == [try Fixtures.report("local-restore-one-name-taken.json").results[0].message])
    }

    // MARK: Remove notices

    @Test func a_notice_goes_away_when_the_person_goes_to_another_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        let m = await freeModel(f, folder)
        await m.requestRemove(["skill:shared:fetcher"])
        await m.confirmPendingRemove()
        #expect(m.removeNotice != nil)
        m.selectSidebar(.category(.skills))
        #expect(m.removeNotice == nil && m.lastSummary == nil && m.actionMessage == nil)
    }

    @Test func a_local_remove_points_to_the_archive_and_its_button_opens_it() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        let m = await freeModel(f, folder)
        #expect((m.confirmRemoveTitle(["skill:shared:fetcher"]) + " " + m.confirmRemove(["skill:shared:fetcher"]))
            == "Remove fetcher? It disappears from every AI client. It goes to the Archive, where you can add it back.")
        await m.requestRemove(["skill:shared:fetcher"])
        await m.confirmPendingRemove()
        #expect(m.removeNotice == RemoveNotice(text: "Removed fetcher. It is in the Archive.", link: .archive))
        #expect(!f.calls.contains(.archive), "the Archive was never opened, so it is not read")
        m.openArchive()
        await m.archiveTask?.value
        #expect(m.sidebarSelection == .archive && f.calls.last == .archive)
        // With the list read once, the next Remove reads it again.
        m.selectSidebar(.category(.all))
        await m.confirmPendingRemove(["skill:shared:fetcher"])
        #expect(f.calls.suffix(3) == [.remove(["skill:shared:fetcher"]), .inventory, .archive])
    }

    @Test func a_marketplace_skill_remove_points_to_the_marketplace_not_the_archive() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let source = InventorySource(origin: "local_market", repo: "o/r", commit: "abc1234", itemId: "market:o/r:skill:skills/pdf")
        let market = with(makeItem(id: "skill:shared:pdf", client: "shared", name: "pdf", state: .managed), source: source)
        let own = makeItem(id: "skill:shared:notes", client: "shared", name: "notes", state: .managed)
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        f.inventoryResult = .success(snapshot([market, own]))
        let m = await freeModel(f, folder)
        #expect((m.confirmRemoveTitle(["skill:shared:pdf"]) + " " + m.confirmRemove(["skill:shared:pdf"]))
            == "Remove pdf? It disappears from every AI client. You can install it again from the Marketplace.")
        #expect(!(m.confirmRemoveTitle(["skill:shared:pdf"]) + " " + m.confirmRemove(["skill:shared:pdf"])).contains("Archive"))
        #expect(m.removedNotice(["skill:shared:pdf"])
            == RemoveNotice(text: "Removed pdf. You can install it again from the Marketplace.", link: nil))
        // Both kinds at once: each way back is named.
        let mixed = m.removedNotice(["skill:shared:pdf", "skill:shared:notes"])
        #expect(mixed.link == .archive && mixed.text.contains("Archive") && mixed.text.contains("Marketplace"))
        // A whole plugin from a repository likewise.
        let plugin = makeItem(id: "plugin:shared:writing@scn-o-r", kind: .plugin, client: "shared",
                              name: "writing@scn-o-r", state: .managed, enabled: true)
        f.inventoryResult = .success(snapshot([plugin]))
        await m.scan()
        #expect((m.confirmRemoveTitle(["plugin:shared:writing@scn-o-r"]) + " " + m.confirmRemove(["plugin:shared:writing@scn-o-r"])).hasSuffix("You can install it again from the Marketplace."))
        // The local remove of the skill itself (the runner removes it) shows the Marketplace notice.
        f.inventoryResult = .success(snapshot([market]))
        await m.scan()
        await m.requestRemove(["skill:shared:pdf"])
        await m.confirmPendingRemove()
        #expect(m.removeNotice?.text == "Removed pdf. You can install it again from the Marketplace.")
        #expect(m.removeNotice?.link == nil)
    }

    @Test func teams_remove_notice_is_unchanged_and_links_to_the_portal() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-remove-teams.json")
        let m = try await teamsModel(f, folder)
        #expect(m.removedNotice(["skill:shared:mine"])
            == RemoveNotice(text: "Removed mine. You can add it again from the Scenery portal.", link: .portal))
        #expect(m.archivePortalLineVisible)
        #expect(Copy.text(.archiveTeamsLine).contains("portal"))
    }

    // MARK: Remove on Teams rows

    private func teamsRow(_ item: InventoryItem) -> RowPresentation {
        RowPresenter.make(item, managementAllowed: false, teamsMode: true)
    }

    @Test func teams_offers_remove_on_own_and_catalog_skills_and_mcp_servers_only() {
        let own = with(makeItem(id: "skill:shared:mine", client: "shared", name: "mine", state: .managed),
                       sync: ItemSync(state: .synced, skillId: "sk-mine", own: true))
        let catalog = with(makeItem(id: "skill:shared:catalog", client: "shared", name: "catalog", state: .managed),
                           sync: ItemSync(state: .synced, skillId: "sk-catalog", own: false))
        let mcp = with(makeItem(id: "mcp:shared:linear", kind: .mcp, client: "shared", name: "linear", state: .managed),
                       sync: ItemSync(state: .synced, own: false))
        let blockedMcp = with(makeItem(id: "mcp:shared:jira", kind: .mcp, client: "shared", name: "jira", state: .managed),
                              sync: ItemSync(state: .blocked, reason: "revoked", own: false))
        let blockedSkill = with(makeItem(id: "skill:shared:old", client: "shared", name: "old", state: .managed),
                                sync: ItemSync(state: .blocked, reason: "revoked", own: false))
        let plugin = with(makeItem(id: "plugin:claude-code:acme@acme", kind: .plugin, name: "acme@acme", enabled: true),
                          sync: ItemSync(state: .synced, own: false))
        let foundMcp = with(makeItem(id: "mcp:claude-code:github", kind: .mcp, name: "github"),
                            sync: ItemSync(state: .inReview, discoveryId: "d", own: false))
        #expect(teamsRow(own).removable)
        #expect(teamsRow(catalog).removable)
        #expect(teamsRow(mcp).removable)
        #expect(!teamsRow(blockedMcp).removable)
        #expect(!teamsRow(blockedSkill).removable)
        #expect(!teamsRow(plugin).removable)
        #expect(!teamsRow(foundMcp).removable, "an MCP server Scenery did not install has nothing to remove here")
        // Free mode never offers Remove on an MCP server.
        #expect(!RowPresenter.make(mcp, managementAllowed: true).removable)
        // A plugin Claude Code installed itself (not `@scenery`) is refused by the runner: no Remove, no stop-gap note.
        let page = DetailPresenter.make(plugin, managementAllowed: false, teamsMode: true)
        #expect(!page.actions.contains(.remove))
        #expect(page.removalNote == "Claude Code installed this plugin itself, so Scenery cannot remove it. Remove it in Claude Code.")
    }

    private func governedPlugin(_ state: SyncState, reason: String? = nil) -> InventoryItem {
        let base = with(makeItem(id: "plugin:shared:toolkit@scenery", kind: .plugin, client: "shared", name: "toolkit",
                                 state: .managed), sync: ItemSync(state: state, reason: reason, own: false))
        return InventoryItem(id: base.id, kind: .plugin, client: "shared", name: "toolkit", path: base.path,
                             contentHash: base.contentHash, state: .managed, enabled: nil, marketplace: "scenery",
                             protected: false, paidOnly: false, check: base.check,
                             parts: PluginParts(skills: ["pdf"], commands: [], agents: [], hooks: 0, mcpServers: ["Notion"]),
                             sync: base.sync)
    }

    @Test func teams_governed_plugin_offers_remove_when_synced_and_not_when_blocked() throws {
        let synced = governedPlugin(.synced)
        let blocked = governedPlugin(.blocked, reason: "revoked")
        #expect(teamsRow(synced).removable)
        #expect(teamsRow(synced).mark == .online)
        #expect(!teamsRow(blocked).removable)
        let page = DetailPresenter.make(synced, managementAllowed: false, teamsMode: true)
        #expect(page.actions.contains(.remove))
        #expect(page.removalNote == nil)
        #expect(page.skillNames == ["pdf"] && page.mcpServers == ["Notion"])
        // The fixture's plugin is removable too; the Claude Code one is not.
        let inventory = try Fixtures.inventory("inventory-teams.json")
        let rows = ResultsSections.rows(inventory, category: .all, managementAllowed: false, teamsMode: true)
        let removable = Set(rows.filter(\.removable).flatMap(\.ids))
        #expect(removable.contains("plugin:shared:toolkit@scenery"))
        #expect(!removable.contains("plugin:claude-code:acme-toolkit@acme"))
    }

    @Test func teams_plugin_remove_names_what_came_with_it_and_notices_after() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let plugin = governedPlugin(.synced)
        let f = try FakeRunnerClient(inventory: "inventory-teams.json")
        let m = try await teamsModel(f, folder)
        m.adopt(snapshot([plugin]))
        #expect((m.confirmRemoveTitle([plugin.id]) + " " + m.confirmRemove([plugin.id])) == "Remove toolkit from this Mac? It disappears from every AI client here. You can add it again from the Scenery portal. The skills and MCP servers that came with it (pdf, Notion) are removed too.")
        // Four parts: counted, not named.
        let big = InventoryItem(id: plugin.id, kind: .plugin, client: "shared", name: "toolkit", path: plugin.path,
                                contentHash: nil, state: .managed, enabled: nil, marketplace: "scenery",
                                protected: false, paidOnly: false, check: plugin.check,
                                parts: PluginParts(skills: ["a", "b", "c"], commands: [], agents: [], hooks: 0, mcpServers: ["d"]),
                                sync: plugin.sync)
        m.adopt(snapshot([big]))
        #expect((m.confirmRemoveTitle([plugin.id]) + " " + m.confirmRemove([plugin.id])).hasSuffix("The 4 skills and MCP servers that came with it are removed too."))
        m.adopt(snapshot([plugin]))
        f.localResult = .success(try local("local-remove-teams-plugin.json"))
        f.inventoryResult = .success(snapshot([]))
        await m.confirmPendingRemove([plugin.id])
        #expect(f.calls.contains(.remove([plugin.id])))
        #expect(m.removeNotice == RemoveNotice(text: "Removed toolkit. You can add it again from the Scenery portal.", link: .portal,
                                               page: .catalog))
    }

    @Test func teams_remove_of_a_catalog_skill_and_an_mcp_server_runs_local_remove() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // The runner's recorded answers when they are there; the same shape inline otherwise.
        func answer(_ file: String, id: String) throws -> LocalCommandResult {
            if let r = try? local(file) { return r }
            let json = #"{"schema": 1, "command": "remove", "presence": "full_runner", "results": [{"id": "\#(id)", "result": "removed", "message": "Removed from every AI client on this Mac. You can add it again from the Scenery portal.", "candidates": []}]}"#
            return LocalCommandResult(report: try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8)),
                                      exitCode: 0)
        }
        let catalog = with(makeItem(id: "skill:shared:catalog", client: "shared", name: "catalog", state: .managed),
                           sync: ItemSync(state: .synced, skillId: "sk-catalog", own: false))
        let mcp = with(makeItem(id: "mcp:shared:linear", kind: .mcp, client: "shared", name: "linear", state: .managed),
                       sync: ItemSync(state: .synced, own: false))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json")
        let m = try await teamsModel(f, folder)
        m.adopt(snapshot([catalog, mcp]))
        #expect(m.isTeamsMode)
        for (id, file, name) in [("skill:shared:catalog", "local-remove-teams-catalog.json", "catalog"),
                                 ("mcp:shared:linear", "local-remove-teams-mcp.json", "linear")] {
            f.localResult = .success(try answer(file, id: id))
            f.inventoryResult = .success(snapshot([catalog, mcp].filter { $0.id != id }))
            #expect((m.confirmRemoveTitle([id]) + " " + m.confirmRemove([id])).hasSuffix("You can add it again from the Scenery portal."))
            // The confirmation's Remove (a second sheet would wait for the view to report the first one gone).
            await m.confirmPendingRemove([id])
            #expect(f.calls.contains(.remove([id])), "\(id)")
            #expect(m.removeNotice == RemoveNotice(text: "Removed \(name). You can add it again from the Scenery portal.",
                                                   link: .portal, page: .catalog), "\(id)")
            m.adopt(snapshot([catalog, mcp]))
        }
        // A blocked tool is never sent (no Remove on its row).
        let blocked = with(makeItem(id: "mcp:shared:jira", kind: .mcp, client: "shared", name: "jira", state: .managed),
                           sync: ItemSync(state: .blocked, reason: "revoked", own: false))
        m.adopt(snapshot([blocked]))
        let before = f.calls.count
        await m.confirmPendingRemove(["mcp:shared:jira"])
        #expect(!f.calls.dropFirst(before).contains(.remove(["mcp:shared:jira"])))
    }

    @Test func the_teams_fixture_lists_remove_on_its_catalog_skill_and_mcp_server() async throws {
        let inventory = try Fixtures.inventory("inventory-teams.json")
        let rows = ResultsSections.rows(inventory, category: .all, managementAllowed: false, teamsMode: true)
        let removable = Set(rows.filter(\.removable).flatMap(\.ids))
        #expect(removable.contains("skill:shared:mine"))
        for id in ["skill:shared:catalog", "mcp:shared:linear"] where inventory.items.contains(where: { $0.id == id }) {
            #expect(removable.contains(id), "\(id)")
        }
        #expect(!removable.contains { $0.hasPrefix("plugin:claude-code:") })
        for item in inventory.items where item.sync?.state == .blocked { #expect(!removable.contains(item.id)) }
    }

    // MARK: Teams Action needed agrees with the marks

    @Test func teams_action_needed_is_the_union_of_attention_and_held_status() {
        let held = with(makeItem(id: "skill:shared:a", client: "shared", name: "a", state: .managed),
                        sync: ItemSync(state: .held, reason: "secrets_detected", own: false))
        let failed = with(makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .managed),
                          sync: ItemSync(state: .failed, reason: "scan_rejected", own: false))
        let fine = with(makeItem(id: "skill:shared:c", client: "shared", name: "c", state: .managed),
                        sync: ItemSync(state: .synced, own: true))
        let blocked = with(makeItem(id: "mcp:shared:jira", kind: .mcp, client: "shared", name: "jira", state: .managed),
                           sync: ItemSync(state: .blocked, reason: "revoked", own: false))
        let switchedOff = with(makeItem(id: "plugin:claude-code:off@m", kind: .plugin, name: "off@m", enabled: false),
                               sync: ItemSync(state: .rejected, own: false))
        let i = inv([held, failed, fine, blocked, switchedOff])
        // Attention lists "a", a refused sync the scan does not list yet, and a failure that is only retried; the
        // statuses add "b". The blocked tool (Revoked) and the retrying one (Syncing) do not wait on the user.
        let attention = [SyncAttentionItem(id: held.id, kind: .skill, name: "a", state: .held, reason: "secrets_detected"),
                         SyncAttentionItem(id: "skill:shared:gone", kind: .skill, name: "gone", state: .failed,
                                           reason: "scan_rejected"),
                         SyncAttentionItem(id: "skill:shared:retry", kind: .skill, name: "retry", state: .failed)]
        let rows = ActionNeeded.rows(i, teamsMode: true, managementAllowed: false, attention: attention)
        // All are cue (Held): the list's own order, then the one the scan does not list yet.
        #expect(rows.map(\.name) == ["a", "b", "gone"])
        #expect(Set(rows.map(\.id)).count == rows.count, "each once")
        // A plugin switched off in the client is not listed anywhere, whatever its mark.
        #expect(!rows.contains { $0.name == "off@m" })
        // With nothing from the runner, the statuses alone decide.
        #expect(ActionNeeded.rows(i, teamsMode: true, managementAllowed: false).map(\.name) == ["a", "b"])
    }

    @Test func teams_action_needed_count_follows_the_union() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-teams.json")
        let m = try await teamsModel(f, folder)
        let failed = with(makeItem(id: "skill:shared:b", client: "shared", name: "b", state: .managed),
                          sync: ItemSync(state: .failed, reason: "scan_rejected", own: false))
        m.adopt(snapshot([failed]))
        m.setSyncAttention([])
        #expect(m.needsYouCount == 1 && m.actionNeededRows.map(\.name) == ["b"])
        m.setSyncAttention([SyncAttentionItem(id: "skill:shared:b", kind: .skill, name: "b", state: .failed,
                                           reason: "scan_rejected")])
        #expect(m.needsYouCount == 1, "listed by both: counted once")
    }

    // MARK: Words

    @Test func archive_and_notice_texts_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.sidebarArchive, "Archive"),
            (.archiveEmpty, "Nothing has been removed from this Mac"),
            (.archiveAddBack, "Add back"),
            (.addedBackOne, "Added %@ back. It is in All tools again."),
            (.openArchive, "Open the Archive"),
            (.resultsTitle, "On this Mac"),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
        let banned = ["Enable", "Disable", "Manage"]
        for key in [CopyKey.archiveTeamsLine, .archiveAddBackLabel, .removedMixedMany, .removeConfirmMixedMany] {
            #expect(!banned.contains { Copy.text(key).contains($0) }, "\(key)")
        }
    }
}
