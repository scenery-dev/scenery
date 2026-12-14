import Foundation
import Testing
@testable import SceneryKit

struct ResultsSectionsTests {
    @Test func copies_in_every_client_are_one_row_with_every_id() {
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T14:02:00Z", items: [
            makeItem(client: "vscode", name: "a"), makeItem(client: "cursor", name: "a"),
            makeItem(client: "claude-code", name: "a"), makeItem(client: "shared", name: "a"),
        ])
        let rows = ResultsSections.rows(inv, managementAllowed: true)
        #expect(rows.count == 1)
        #expect(rows[0].ids == ["skill:claude-code:a", "skill:cursor:a", "skill:shared:a", "skill:vscode:a"])
        #expect(rows[0].id == "skill:claude-code:a")
    }

    @Test func rows_sort_by_kind_then_name() {
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T14:02:00Z", items: [
            makeItem(kind: .mcp, name: "a"), makeItem(kind: .plugin, name: "z"),
            makeItem(kind: .skill, name: "b"), makeItem(kind: .skill, name: "A"), makeItem(kind: .plugin, name: "y"),
        ])
        let names = ResultsSections.rows(inv, managementAllowed: true).map { "\($0.kindLabel):\($0.name)" }
        #expect(names == ["skill:A", "skill:b", "plugin:y", "plugin:z", "MCP server:a"])
    }

    @Test func counts_from_unmanaged_fixture() throws {
        let counts = ResultsSections.counts(try Fixtures.inventory("inventory-unmanaged.json"))
        #expect(counts == Counts(skills: 3, plugins: 3, mcpServers: 1, clients: 2))
    }

    @Test func unknown_client_uses_raw_id() {
        #expect(ResultsSections.clientTitle("zed") == "zed")
        #expect(ResultsSections.clientTitle("claude-code") == "Claude Code")
        #expect(ResultsSections.clientTitle("shared") == "Shared")
    }

    @Test func fixture_rows_merge_the_two_notes_copies() throws {
        let rows = ResultsSections.rows(try Fixtures.inventory("inventory-unmanaged.json"), managementAllowed: true)
        #expect(rows.count == 7)
        let notes = try #require(rows.first { $0.name == "notes" })
        #expect(notes.ids == ["skill:claude-code:notes", "skill:shared:notes"])
        let skillNames = rows.filter { $0.kindLabel == "skill" }.map(\.name)
        #expect(skillNames == skillNames.sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending })
        #expect(rows.prefix(3).allSatisfy { $0.kindLabel == "skill" })
    }

    @Test func counts_line_wording() {
        #expect(ResultsModel.countsLine(Counts(skills: 12, plugins: 3, mcpServers: 5, clients: 2))
            == "12 skills · 3 plugins · 5 MCP servers")
        #expect(ResultsModel.countsLine(Counts(skills: 1, plugins: 1, mcpServers: 1, clients: 1))
            == "1 skill · 1 plugin · 1 MCP server")
        #expect(ResultsModel.countsLine(Counts(skills: 0, plugins: 0, mcpServers: 0, clients: 0))
            == "0 skills · 0 plugins · 0 MCP servers")
    }

    @Test func scanned_text_is_relative_with_absolute_help() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        let date = try #require(inv.scannedDate)
        let now = date.addingTimeInterval(3 * 3600)
        let text = ResultsModel.scannedText(inv, now: now)
        #expect(text.hasPrefix("scanned "))
        #expect(text.contains("3 hours ago"))
        #expect(!ResultsModel.scannedAbsolute(inv).isEmpty)
    }

    /// Right after a scan the header never reads as a future time ("scanned in
    /// 0 seconds"): under a minute, and a scan time a little ahead of the clock,
    /// is "scanned just now".
    @Test func scanned_text_under_a_minute_is_just_now() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        let date = try #require(inv.scannedDate)
        for offset in [0.0, 0.4, 30, 59, -5] {
            #expect(ResultsModel.scannedText(inv, now: date.addingTimeInterval(offset)) == "scanned just now",
                    "\(offset)")
        }
        #expect(Copy.text(.scannedJustNow) == "scanned just now")
        #expect(ResultsModel.scannedText(inv, now: date.addingTimeInterval(120)).contains("2 minutes ago"))
    }
}

@MainActor
struct AppModelTests {
    private func model(_ fake: FakeRunnerClient, _ folder: AppFolder) -> AppModel {
        AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder))
    }

    @Test func start_without_saved_scan_is_welcome() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = model(try FakeRunnerClient(), folder)
        await m.start()
        #expect(m.route == .welcome)
        #expect(m.saved == nil)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
    }

    @Test func start_with_saved_scan_is_results() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory("inventory-managed.json"),
                              raw: try Fixtures.data("inventory-managed.json")))
        let m = model(fake, folder)
        await m.start()
        #expect(m.route == .results)
        #expect(m.saved?.snapshot.inventory == (try Fixtures.inventory("inventory-managed.json")))
        #expect(fake.calls.isEmpty)
    }

    @Test func scan_saves_and_routes_to_results() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        #expect(fake.calls == [.inventory])
        #expect(m.route == .results)
        #expect(m.error == nil)
        #expect(!m.isBusy)
        #expect(!m.saveFailed)
        #expect(try Data(contentsOf: try #require(m.saved).fileURL) == (try Fixtures.data("inventory-unmanaged.json")))
        #expect(ScanStore(folder: folder).load() == m.saved)
    }

    @Test func scan_failure_keeps_previous_saved_scan() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        let before = try #require(m.saved)
        fake.inventoryResult = .failure(.timedOut(command: "scenery inventory --json"))
        await m.scan()
        #expect(m.saved == before)
        #expect(m.error == .timedOut(command: "scenery inventory --json"))
        #expect(!m.isBusy)
        #expect(m.route == .results)
        #expect(ScanStore(folder: folder).load() == before)
    }

    @Test func failed_first_scan_stays_on_welcome_and_retry_clears_the_error() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.inventoryResult = .failure(.rootRefused)
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        #expect(m.route == .welcome)
        #expect(m.error == .rootRefused)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
        fake.inventoryResult = .success(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-unmanaged.json"), raw: try Fixtures.data("inventory-unmanaged.json")))
        await m.scan()
        #expect(m.error == nil)
        #expect(m.route == .results)
    }

    @Test func missing_helper_is_an_error_state() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = AppModel(runner: MissingHelperRunner(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder))
        await m.start()
        await m.scan()
        #expect(m.error == .helperMissing)
        #expect(m.route == .welcome)
        #expect(!m.isBusy)
    }

    @Test func live_runner_without_helper_is_missing_helper_runner() async throws {
        let runner = LiveRunner.make(
            bundleURL: URL(fileURLWithPath: "/nonexistent/Scenery.app"), environment: [:],
            registry: URL(string: "https://app.scenery.dev")!)
        do {
            _ = try await runner.inventory()
            Issue.record("expected helperMissing")
        } catch let e as RunnerError {
            #expect(e == .helperMissing)
        }
    }

    @Test func unwritable_folder_still_shows_results_and_says_so() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try FileManager.default.createDirectory(
            at: folder.url.deletingLastPathComponent(), withIntermediateDirectories: true)
        // a file where the folder should be makes the save fail
        try Data().write(to: folder.url)
        let m = model(try FakeRunnerClient(), folder)
        await m.start()
        await m.scan()
        #expect(m.route == .results)
        #expect(m.saved != nil)
        #expect(m.saveFailed)
        #expect(m.error == nil)
    }

    @Test func scan_while_busy_is_ignored() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = model(fake, folder)
        await m.start()
        async let first: Void = m.scan()
        await m.scan()
        await first
        #expect(fake.calls == [.inventory])
    }
}

struct ErrorCopyTests {
    @Test func retry_only_where_it_can_help() {
        #expect(!RunnerError.helperMissing.isRetryable)
        #expect(!RunnerError.incompatibleSchema(2).isRetryable)
        #expect(!RunnerError.usage(stderr: "x").isRetryable)
        #expect(RunnerError.timedOut(command: "x").isRetryable)
        #expect(RunnerError.rootRefused.isRetryable)
        #expect(RunnerError.unreadableOutput(exitCode: 1, stderr: "").isRetryable)
        #expect(RunnerError.launchFailed("x").isRetryable)
    }

    @Test func empty_inventory_text() {
        #expect(Copy.text(.emptyInventory).hasPrefix("Nothing was found."))
    }

    @Test func every_error_has_plain_text() throws {
        let errors: [RunnerError] = [
            .helperMissing, .incompatibleSchema(2), .incompatibleSchema(nil),
            .unreadableOutput(exitCode: 1, stderr: "x"), .usage(stderr: "x"), .rootRefused,
            .timedOut(command: "scenery inventory --json"), .launchFailed("x"),
        ]
        let banned = try NSRegularExpression(pattern: #"(?i)\b(safe|safely|clean|secure|guarantee[sd]?)\b"#)
        for e in errors {
            let text = Copy.message(for: e)
            #expect(!text.isEmpty)
            #expect(banned.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) == nil, "\(e)")
        }
        #expect(Copy.message(for: .helperMissing) != Copy.message(for: .rootRefused))
    }
}


struct SharedPluginRowTests {
    private func pluginItem(state: ItemState = .managed, enabled: Bool? = true) throws -> InventoryItem {
        let p = try #require(try Fixtures.inventory("inventory-market-plugin.json").items.first { $0.kind == .plugin })
        return InventoryItem(
            id: p.id, kind: p.kind, client: p.client, name: p.name, path: p.path, contentHash: p.contentHash,
            state: state, enabled: enabled, marketplace: p.marketplace, protected: false, paidOnly: false,
            check: p.check, source: p.source, clients: p.clients, parts: p.parts)
    }

    private let itemID = "market:scenery-fixtures/market-demo:plugin:writing"

    @Test func shared_plugin_row_offers_remove_not_disable() throws {
        let row = RowPresenter.make(try pluginItem(), managementAllowed: true)
        #expect(row.actions == [.remove])
        #expect(row.stateControl == .remove)
        // The state text no longer says "listed only".
        #expect(!row.stateText.contains(Copy.text(.stateListedOnly)))
        let off = RowPresenter.make(try pluginItem(state: .disabled, enabled: false), managementAllowed: true)
        #expect(off.actions == [.turnOn, .remove])
        #expect(!off.stateText.contains(Copy.text(.stateListedOnly)))
    }

    @Test func shared_plugin_row_offers_update_when_catalog_says_so() throws {
        let market = [itemID: PluginMarketState(updateAvailable: true, missingClients: [])]
        let row = RowPresenter.make(try pluginItem(), managementAllowed: true, market: market)
        #expect(row.actions == [.remove, .update])
        let finish = [itemID: PluginMarketState(updateAvailable: false, missingClients: [.codex])]
        #expect(RowPresenter.make(try pluginItem(), managementAllowed: true, market: finish).actions
                == [.remove, .finishInstall])
        let both = [itemID: PluginMarketState(updateAvailable: true, missingClients: [.codex])]
        #expect(RowPresenter.make(try pluginItem(state: .disabled, enabled: false), managementAllowed: true, market: both).actions
                == [.turnOn, .remove], "the runner refuses Update and Finish install while off")
        #expect(RowPresenter.make(try pluginItem(), managementAllowed: true,
                                  market: [itemID: PluginMarketState(updateAvailable: false, missingClients: [])]).actions
                == [.remove])
    }

    @Test func the_menu_lists_update_and_finish_install_after_details_and_before_remove() throws {
        let both = [itemID: PluginMarketState(updateAvailable: true, missingClients: [.codex])]
        let row = RowPresenter.make(try pluginItem(), managementAllowed: true, market: both)
        // Remove is the state button of a plugin that is on, so the menu does not repeat it.
        #expect(row.menuActions == [.details, .update, .finishInstall])
        #expect(row.moreActions == [.details])
        #expect(RowPresenter.make(try pluginItem(), managementAllowed: true).menuActions == [.details])
        // Turned off: Enable is the button and Remove stays in the menu.
        let off = RowPresenter.make(try pluginItem(state: .disabled, enabled: false), managementAllowed: true, market: both)
        #expect(off.menuActions == [.details, .remove])
    }

    @Test func with_a_full_runner_the_shared_plugin_row_is_read_only() throws {
        let both = [itemID: PluginMarketState(updateAvailable: true, missingClients: [.codex])]
        for state in [ItemState.managed, .disabled] {
            let row = RowPresenter.make(try pluginItem(state: state), managementAllowed: false, market: both)
            #expect(row.actions.isEmpty)
        }
    }

    @Test func every_client_title_comes_from_one_place() {
        for c in ClientID.allCases where c != .unknown {
            #expect(ResultsSections.clientTitle(c.rawValue) == c.title)
        }
        #expect(ResultsSections.clientTitle("vscode") == ClientID.vsCode.title)
        #expect(ResultsSections.clientTitle("shared") == Copy.text(.clientShared))
        #expect(ResultsSections.clientTitle("zed") == "zed")
    }

    @Test func detail_shows_client_lines_and_parts_instead_of_installed_in() throws {
        let d = try #require(DetailPresenter.make(copies: [try pluginItem()], managementAllowed: true))
        #expect(d.installedIn.isEmpty)
        #expect(d.clientLines.map(\.id) == [.claudeCode, .codex] && d.clientLines[0].status == Copy.text(.planInstalled))
        // The catalog page's order: Commands, Agents, Skills, Hooks, MCP servers.
        #expect(d.parts.map(\.label) == [Copy.text(.pluginPartsCommands), Copy.text(.pluginPartsAgents),
                                         Copy.text(.pluginPartKindSkills), Copy.text(.pluginPartsHooks), Copy.text(.pluginPartsMcp)])
        #expect(d.parts.map(\.count) == [1, 0, 1, 0, 1])
        // Any other item keeps its list and has no client lines.
        let skill = DetailPresenter.make(makeItem(name: "s"), managementAllowed: true)
        #expect(skill.clientLines.isEmpty && skill.parts.isEmpty && skill.installedIn.count == 1)
    }

    @Test func catalog_state_is_never_compared_with_the_inventory_hash() throws {
        // The index is built from the catalog item's own state, whatever hash either side carries.
        let installed = try Fixtures.market("market-install-plugin.json").report
        #expect(installed.pluginMarketIndex[itemID] == PluginMarketState(updateAvailable: false, missingClients: []))
        let update = try Fixtures.market("market-list-plugin-update.json").report
        // Cursor appeared after the install, so it is missing too.
        #expect(update.pluginMarketIndex[itemID] == PluginMarketState(updateAvailable: true, missingClients: [.cursor]))
        let missing = try Fixtures.market("market-list-missing-clients.json").report
        #expect(missing.pluginMarketIndex[itemID] == PluginMarketState(updateAvailable: false, missingClients: [.codex]))
    }
}
