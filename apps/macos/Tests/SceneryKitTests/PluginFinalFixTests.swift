import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"
private let writing = "market:\(repo):plugin:writing"
private let hooky = "market:\(repo):plugin:hooky"
private let writingRow = "plugin:shared:writing@scn-scenery-fixtures-market-demo"

/// The last review's app fixes: a plan the card shows is always the one for the catalog on screen, what the
/// Update card promises, the new disclosures, and the small consistency fixes.
@MainActor
struct PluginFinalFixTests {
    private func model(_ market: MarketClient, _ folder: AppFolder, cache: String,
                       inventory: String = "inventory-market.json") async throws -> AppModel {
        let inv = try Fixtures.inventory(inventory)
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inv, raw: try Fixtures.data(inventory)))
        try MarketStore(folder: folder).save(try Fixtures.market(cache).report)
        let m = AppModel(runner: ScriptedRunner([inv]), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder), handover: nil, presentations: steadyCoordinator(),
                         market: market, marketStore: MarketStore(folder: folder))
        await m.start()
        m.showRepository(repo)
        return m
    }

    private func installs(_ market: FakeMarketClient) -> [FakeMarketClient.Call] {
        market.calls.filter { if case .install = $0 { return true } else if case .update = $0 { return true } else { return false } }
    }

    // MARK: C1 a stale plan is never confirmed

    @Test func refresh_with_an_install_card_open_clears_the_plan_and_blocks_the_button() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(market, folder, cache: "market-add.json")
        market.planResult = .success(try Fixtures.plan("market-plan.json", alignedTo: "market-add.json"))
        m.showCatalogDetail(writing)
        await m.pluginPlanSettled()
        #expect(m.currentPluginPlan != nil && m.pluginCardAction == .install)
        // The repository moves: the refreshed catalog has another commit and hash.
        let moved = try Fixtures.moved("market-add.json")
        market.refreshResult = .success(moved)
        market.planResult = .success(try Fixtures.plan("market-plan.json", alignedTo: moved.report))
        await m.refreshRepository(repo)
        // At once: the old plan is gone and the card is waiting for the new one.
        #expect(m.pluginPlan == nil && m.currentPluginPlan == nil && m.pluginPlanLoading)
        await m.runPluginCardAction(.install)
        #expect(installs(market).isEmpty, "nothing was installed from a plan the user did not read")
        await m.pluginPlanSettled()
        #expect(m.currentPluginPlan?.commit == moved.report.sources[0].commit && !m.pluginPlanLoading)
        // The new plan was shown, so now the button works.
        await m.runPluginCardAction(.install)
        #expect(installs(market) == [.install([writing], false)])
    }

    @Test func refresh_with_an_update_card_open_does_the_same() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(market, folder, cache: "market-list-plugin-update.json",
                                inventory: "inventory-market-plugin.json")
        market.planResult = .success(try Fixtures.plan("market-plan-installed.json", alignedTo: "market-list-plugin-update.json"))
        _ = await m.perform(.update, on: [writingRow])
        await m.pluginPlanSettled()
        #expect(m.pluginCardAction == .update && m.currentPluginPlan != nil)
        let moved = try Fixtures.moved("market-list-plugin-update.json")
        market.refreshResult = .success(moved)
        market.planResult = .success(try Fixtures.plan("market-plan-installed.json", alignedTo: moved.report))
        await m.refreshRepository(repo)
        #expect(m.pluginPlan == nil && m.currentPluginPlan == nil && m.pluginPlanLoading)
        await m.runPluginCardAction(.update)
        #expect(installs(market).isEmpty)
        await m.pluginPlanSettled()
        await m.runPluginCardAction(.update)
        #expect(installs(market) == [.update([writing], false)])
    }

    @Test func the_action_refuses_a_plan_that_differs_from_the_catalog_and_reads_it_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(market, folder, cache: "market-add.json")
        market.planResult = .success(try Fixtures.plan("market-plan.json", alignedTo: "market-add.json"))
        m.showCatalogDetail(writing)
        await m.pluginPlanSettled()
        // The catalog changes underneath without going through a refresh.
        m.applyMarket(try Fixtures.moved("market-add.json").report)
        #expect(m.currentPluginPlan == nil)
        let plans = market.calls.filter { $0 == .plan(writing) }.count
        await m.runPluginCardAction(.install)
        #expect(installs(market).isEmpty)
        await m.pluginPlanSettled()
        #expect(market.calls.filter { $0 == .plan(writing) }.count == plans + 1, "it read the plan again")
    }

    @Test func a_plan_read_for_another_copy_of_the_repository_is_not_shown() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()   // the recorded plan is not the catalog's commit
        let m = try await model(market, folder, cache: "market-list-plugin-update.json",
                                inventory: "inventory-market-plugin.json")
        market.planResult = .success(try Fixtures.plan("market-plan.json", alignedTo: "market-add.json"))
        m.showCatalogDetail(writing)
        await m.pluginPlanSettled()
        #expect(m.currentPluginPlan == nil && m.pluginPlan == nil)
        #expect(m.pluginPlanError == Copy.text(.pluginPlanStale))
    }

    // MARK: C2 the Update card

    private func plan(_ clients: [ClientPlan]) throws -> PluginPlan {
        let p = try #require(try Fixtures.market("market-plan.json").report.plan)
        return PluginPlan(itemId: p.itemId, name: p.name, version: p.version, repo: p.repo, commit: p.commit,
                          contentHash: p.contentHash, check: p.check, clients: clients)
    }

    @Test func the_update_card_says_what_each_client_gets_and_leaves_missing_ones_out() throws {
        let hooks = [HookPart(event: "PreToolUse", commands: ["echo checking"])]
        let claude = ClientPlan(client: .claudeCode, present: true, delivery: "native", summary: .installed,
                                parts: [], runsHooks: hooks, startsMcp: [McpPart(name: "tidy", command: "npx -y tidy")],
                                blocked: nil, installed: true)
        let cursor = ClientPlan(client: .cursor, present: true, delivery: "skills_only", summary: .skillsOnly,
                                parts: [PartPlan(kind: "skill", name: "s", delivery: "shared_folder", reason: nil, note: nil),
                                        PartPlan(kind: "hook", name: "h", delivery: "skipped", reason: "not_yet", note: nil)],
                                runsHooks: [], startsMcp: [], blocked: nil, installed: false)
        let p = try plan([claude, cursor])
        let lines = PluginCardPresenter.planLines(p, action: .update, missing: [.cursor])
        let c = try #require(lines.first { $0.id == .claudeCode })
        #expect(c.status == Copy.text(.planGetsNewVersion) && c.status != Copy.text(.planInstalled))
        #expect(c.discloses == ["Runs hooks on 1 event", "PreToolUse runs: echo checking", "Starts 1 MCP server", "tidy: npx -y tidy"])
        let k = try #require(lines.first { $0.id == .cursor })
        #expect(k.status == Copy.text(.planNotPartOfUpdate) && k.muted && k.detail.isEmpty && k.disclosures.isEmpty)
        #expect(Copy.text(.planNotPartOfUpdate).contains("Finish install"))
        // The same plan on the Install or Finish card keeps its own wording.
        let finish = PluginCardPresenter.planLines(p, action: .finishInstall, missing: [.cursor])
        #expect(finish.first { $0.id == .claudeCode }?.status == Copy.text(.planInstalled))
        #expect(finish.first { $0.id == .cursor }?.status == Copy.text(.planSkillsOnly))
    }

    @Test func the_recorded_installed_plan_reads_as_getting_the_new_version_on_the_update_card() throws {
        let plan = try #require(try Fixtures.market("market-plan-installed.json").report.plan)
        let lines = PluginCardPresenter.planLines(plan, action: .update, missing: [])
        #expect(lines.first { $0.id == .claudeCode }?.status == Copy.text(.planGetsNewVersion))
    }

    // MARK: C3 language servers and what else a plugin runs

    @Test func language_servers_and_other_things_a_plugin_runs_are_decoded_and_shown() throws {
        let plan = try #require(try Fixtures.market("market-plan-hooks.json").report.plan)
        let claude = try #require(plan.clients.first { $0.client == .claudeCode })
        #expect(claude.startsLsp == [McpPart(name: "gopls", command: "gopls serve")])
        #expect(claude.alsoRuns.map(\.kind) == ["bin", "monitor"])
        let line = try #require(PluginCardPresenter.planLines(plan).first { $0.id == .claudeCode })
        #expect(line.discloses.contains("Starts 1 language server"))
        #expect(line.discloses.contains("gopls: gopls serve"))
        #expect(line.discloses.contains("Also runs"))
        #expect(line.discloses.contains("Program added to the command line: bin/tidy-tool"))
        #expect(line.discloses.contains("Background monitor errors: tail -F ./logs/error.log"))
        // Hooks, MCP, language servers, then the rest, in that order, before the button.
        #expect(line.disclosures.map(\.headline) == ["Runs hooks on 1 event", "Starts 1 MCP server",
                                                     "Starts 1 language server", "Also runs"])
        // Other clients show none of it.
        #expect(plan.clients.filter { $0.client != .claudeCode }.allSatisfy { $0.startsLsp.isEmpty && $0.alsoRuns.isEmpty })
    }

    @Test func every_kind_of_extra_has_a_line_and_an_unknown_kind_shows_its_detail() {
        let lines = [("frontmatter_hook", "skill s, Stop: echo hi", "Hook written in skill s, Stop: echo hi"),
                     ("bin", "bin/t", "Program added to the command line: bin/t"),
                     ("monitor", "m: tail", "Background monitor m: tail"),
                     ("workflow", "workflows/a.js", "Workflow script workflows/a.js"),
                     ("output_style", "output-styles/t.md", "Output style output-styles/t.md"),
                     ("hook_module", "./m.js", "Hook module ./m.js"),
                     ("mcp_bundle", "s/db.mcpb", "Packaged MCP server s/db.mcpb"),
                     ("something_new", "Does a new thing", "Does a new thing")]
        for (kind, detail, want) in lines {
            #expect(PluginCardPresenter.alsoLine(AlsoRuns(kind: kind, detail: detail)) == want, "\(kind)")
        }
    }

    @Test func the_new_fields_decode_as_empty_when_the_runner_does_not_send_them() throws {
        let p = try #require(try Fixtures.market("market-plan.json").report.plan)
        let json = """
        {"client":"codex","present":true,"delivery":"skills_only","summary":"skills_only","parts":[],
         "runs_hooks":[],"starts_mcp":[],"blocked":null,"installed":false}
        """
        let c = try RunnerJSON.decoder().decode(ClientPlan.self, from: Data(json.utf8))
        #expect(c.startsLsp.isEmpty && c.alsoRuns.isEmpty)
        #expect(!p.version.isEmpty, "a plan always carries its version and check (the runner's type has no optional)")
    }

    @Test func language_servers_are_counted_on_both_pages_when_there_are_any() throws {
        let source = try #require(try Fixtures.market("market-plan-hooks.json").report.sources.first)
        let d = try #require(CatalogPresenter.detail(hooky, in: source))
        #expect(d.contents.map(\.label) == ["Commands", "Agents", "Skills", "Hooks", "MCP servers", "Language servers"])
        #expect(d.contents.last?.count == 1)
        let none = try #require(try Fixtures.market("market-plan.json").report.sources.first)
        #expect(try #require(CatalogPresenter.detail(writing, in: none)).contents.count == 5)
        let inv = try Fixtures.inventory("inventory-market-plugin.json")
        let item = try #require(inv.items.first { $0.kind == .plugin })
        let withLsp = InventoryItem.withParts(item, PluginParts(skills: ["a"], commands: [], agents: [], hooks: 0,
                                                                mcpServers: [], lspServers: ["gopls"]))
        let page = try #require(DetailPresenter.make(copies: [withLsp], managementAllowed: true))
        #expect(page.parts.map(\.label) == ["Commands", "Agents", "Skills", "Hooks", "MCP servers", "Language servers"])
        // The two pages list the shared kinds in the same order.
        #expect(Array(page.parts.map(\.label).prefix(5)) == Array(d.contents.map(\.label).prefix(5)))
    }

    // MARK: C4, C6, C7, C9

    @Test func a_failed_result_without_a_message_never_reads_failed_colon() {
        let none = PluginCardPresenter.resultLines(
            [ClientResult(client: .codex, result: "failed", reason: nil, message: "  ", skipped: [])])[0]
        #expect(none.status == Copy.text(.pluginResultFailedNoReason) && !none.status.hasSuffix(": "))
        let some = PluginCardPresenter.resultLines(
            [ClientResult(client: .codex, result: "failed", reason: nil, message: "Disk full", skipped: [])])[0]
        #expect(some.status == "Failed: Disk full")
    }

    @Test func two_unknown_clients_get_two_distinct_lines() throws {
        let json = """
        {"client":"zed","present":true,"delivery":"skills_only","summary":"skills_only","parts":[],
         "runs_hooks":[],"starts_mcp":[],"blocked":null,"installed":false}
        """
        let one = try RunnerJSON.decoder().decode(ClientPlan.self, from: Data(json.utf8))
        let other = try RunnerJSON.decoder().decode(ClientPlan.self, from: Data(json.replacingOccurrences(of: "zed", with: "helix").utf8))
        #expect(one.client == .unknown && other.client == .unknown)
        let lines = PluginCardPresenter.planLines(try plan([one, other]))
        #expect(lines.count == 2 && Set(lines.map(\.key)).count == 2)
        let results = PluginCardPresenter.resultLines([
            ClientResult(client: .unknown, result: "installed", reason: nil, message: "", skipped: []),
            ClientResult(client: .unknown, result: "installed", reason: nil, message: "", skipped: [])])
        #expect(Set(results.map(\.key)).count == 2)
    }

    @Test func the_client_symbol_is_a_real_name() {
        #expect(!PluginCardPresenter.clientSymbol.isEmpty)
    }

    @Test func a_turned_off_client_and_the_state_text_use_the_same_word() {
        #expect(Copy.text(.pluginClientOff).lowercased() == Copy.text(.stateOff).lowercased())
    }

    @Test func back_from_a_card_the_installed_page_opened_returns_to_that_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(market, folder, cache: "market-list-plugin-update.json",
                                inventory: "inventory-market-plugin.json")
        market.planResult = .success(try Fixtures.plan("market-plan-installed.json", alignedTo: "market-list-plugin-update.json"))
        // The installed page's Update opens the card ...
        m.showRepository(repo)
        m.marketSourceID = nil
        m.showDetail(writingRow)
        _ = await m.perform(.update, on: [writingRow])
        await m.pluginPlanSettled()
        #expect(m.catalogDetailItemID == writing)
        // ... and Back goes to the installed page, with no repository open behind it.
        m.closeDetail()
        #expect(m.detailItemID == writingRow && m.catalogDetailItemID == nil && m.marketSourceID == nil)
        #expect(m.detailPageShowing)
        // A card opened from the catalog itself goes back to the catalog.
        m.closeDetail()
        m.showRepository(repo)
        m.showCatalogDetail(writing)
        m.closeDetail()
        #expect(m.catalogDetailItemID == nil && m.marketSourceID == repo && m.detailItemID == nil)
    }
}

extension InventoryItem {
    /// `item` with other parts (the inventory has no language servers in its recorded fixtures).
    static func withParts(_ item: InventoryItem, _ parts: PluginParts) -> InventoryItem {
        var object = (try? JSONSerialization.jsonObject(with: JSONEncoder().encode(item))) as? [String: Any] ?? [:]
        object["parts"] = (try? JSONSerialization.jsonObject(with: JSONEncoder().encode(parts))) ?? [:]
        let data = (try? JSONSerialization.data(withJSONObject: object)) ?? Data()
        return (try? RunnerJSON.decoder().decode(InventoryItem.self, from: data)) ?? item
    }
}
