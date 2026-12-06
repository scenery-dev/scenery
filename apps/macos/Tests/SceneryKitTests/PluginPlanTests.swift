import Foundation
import Testing
@testable import SceneryKit

struct PluginPlanTests {
    private func plan() throws -> PluginPlan {
        try #require(try Fixtures.market("market-plan.json").report.plan)
    }

    @Test func plan_fixture_decodes() throws {
        let p = try plan()
        #expect(p.itemId == "market:scenery-fixtures/market-demo:plugin:writing")
        #expect(p.name == "writing" && p.version == "1.0.0")
        #expect(p.clients.map(\.client) == [.claudeCode, .codex, .cursor, .geminiCli, .antigravity, .vsCode, .windsurf, .pi])
        #expect(p.clients[0].summary == .everything && p.clients[0].present && p.clients[0].delivery == "native")
        #expect(p.clients[1].summary == .nothingYet && p.clients[1].present)
        #expect(p.clients[2].summary == .notOnThisMac && !p.clients[2].present)
        #expect(p.clients[0].startsMcp == [McpPart(name: "lint", command: "npx -y lint-mcp")])
        #expect(p.clients[1].parts.map(\.reason) == ["installed_alone", "not_yet", "not_yet"])
        #expect(p.check.status == .noKnownIndicators)
    }

    @Test func install_fixture_has_client_results() throws {
        let r = try #require(try Fixtures.market("market-install-plugin.json").report.results.first)
        #expect(r.result == .installed)
        #expect(r.clients.count == 8)
        #expect(r.clients[0].client == .claudeCode && r.clients[0].result == "installed")
        #expect(r.clients[1].result == "skipped" && r.clients[1].reason == "nothing_yet" && r.clients[1].skipped.count == 3)
        #expect(r.clients[2].reason == "client_absent")
        // A skill result has no clients.
        #expect(try Fixtures.market("market-install.json").report.results.allSatisfy { $0.clients.isEmpty })
    }

    @Test func inventory_market_plugin_is_one_shared_item() throws {
        let inv = try Fixtures.inventory("inventory-market-plugin.json")
        let plugins = inv.items.filter { $0.kind == .plugin }
        #expect(plugins.count == 1)
        let p = try #require(plugins.first)
        #expect(p.client == "shared" && p.id == "plugin:shared:writing@scn-scenery-fixtures-market-demo")
        #expect(p.clients?.count == 1 && p.clients?[0].client == .claudeCode && p.clients?[0].enabled == true)
        #expect(p.parts == PluginParts(skills: ["proofread"], commands: ["edit"], agents: [], hooks: 0, mcpServers: ["lint"]))
        // Items that are not plugins carry neither.
        #expect(inv.items.filter { $0.kind == .skill }.allSatisfy { $0.clients == nil && $0.parts == nil })
    }

    @Test func plan_lines_name_disclosures_and_skips() throws {
        let lines = PluginCardPresenter.planLines(try plan())
        let claude = try #require(lines.first { $0.id == .claudeCode })
        #expect(claude.title == "Claude Code" && claude.status == Copy.text(.planEverything) && !claude.muted)
        #expect(claude.discloses == ["Starts 1 MCP server", "lint: npx -y lint-mcp"])
        #expect(claude.detail.isEmpty)
        let codex = try #require(lines.first { $0.id == .codex })
        #expect(codex.status == Copy.text(.planNothingYet) && codex.muted)
        #expect(codex.detail.contains("proofread: you already have this skill; Scenery leaves it as it is"))
        #expect(codex.detail.contains("Commands: not yet in this client"))
        #expect(codex.detail.contains("MCP servers: not yet in this client"))
    }

    @Test func absent_client_line_is_muted() throws {
        let lines = PluginCardPresenter.planLines(try plan())
        let cursor = try #require(lines.first { $0.id == .cursor })
        #expect(cursor.status == Copy.text(.planNotOnThisMac) && cursor.muted && cursor.detail.isEmpty)
        #expect(lines.count == 8)
    }

    @Test func unknown_summary_and_client_decode_as_unknown() throws {
        let json = """
        {"schema":1,"command":"plan","presence":"free_mode","sources":[],"results":[],
         "plan":{"item_id":"i","name":"n","version":"1","repo":"r","commit":"c","content_hash":"h",
          "check":{"ruleset_version":"1","status":"no_known_indicators","worst":null,"findings":[],"files_checked":0,"files_skipped":0},
          "clients":[{"client":"zed","present":true,"delivery":"weird","summary":"brand_new","parts":
            [{"kind":"widget","name":"w","delivery":"skipped","reason":"brand_new_reason","note":null}],
            "runs_hooks":[],"starts_mcp":[],"blocked":null,"installed":false}]}}
        """
        let report = try RunnerJSON.decoder().decode(MarketReport.self, from: Data(json.utf8))
        let c = try #require(report.plan?.clients.first)
        #expect(c.client == .unknown && c.summary == .unknown && c.parts[0].reason == "brand_new_reason")
        // An unknown summary is shown quietly, never as an error.
        let decoded = try #require(report.plan)
        let line = try #require(PluginCardPresenter.planLines(decoded).first)
        #expect(line.muted)
    }

    @Test func some_parts_blocked_installed_and_hooks_lines() throws {
        let hooks = [HookPart(event: "PreToolUse", commands: ["a", "b"]), HookPart(event: "Stop", commands: ["c"])]
        func client(_ c: ClientID, _ s: PlanSummary, parts: [PartPlan] = [], hooks: [HookPart] = [],
                    blocked: Blocked? = nil) -> ClientPlan {
            ClientPlan(client: c, present: true, delivery: "native", summary: s, parts: parts, runsHooks: hooks,
                       startsMcp: [], blocked: blocked, installed: false)
        }
        let part = { (k: String, d: String) in PartPlan(kind: k, name: "x", delivery: d, reason: nil, note: nil) }
        let p = try plan()
        let custom = PluginPlan(
            itemId: p.itemId, name: p.name, version: p.version, repo: p.repo, commit: p.commit, contentHash: p.contentHash,
            check: p.check, clients: [
                client(.claudeCode, .someParts, parts: [part("skill", "native"), part("command", "native"), part("hook", "skipped")], hooks: hooks),
                client(.codex, .blocked, blocked: Blocked(reason: "r", message: "Claude Code is open.")),
                client(.cursor, .installed),
            ])
        let lines = PluginCardPresenter.planLines(custom)
        #expect(lines[0].status == "Skills, Commands")
        #expect(lines[0].discloses == ["Runs hooks on 2 events", "PreToolUse runs: a", "PreToolUse runs: b", "Stop runs: c"])
        #expect(lines[0].disclosures.map(\.headline) == ["Runs hooks on 2 events"])
        #expect(lines[0].disclosures[0].lines == ["PreToolUse runs: a", "PreToolUse runs: b", "Stop runs: c"])
        #expect(lines[1].status == "Claude Code is open." && !lines[1].muted)
        #expect(lines[2].status == Copy.text(.planInstalled))
    }

    @Test func result_lines_show_installed_nothing_yet_and_absent_quietly() throws {
        let r = try #require(try Fixtures.market("market-install-plugin.json").report.results.first)
        let lines = PluginCardPresenter.resultLines(r.clients)
        #expect(lines[0].status == Copy.text(.pluginResultInstalled) && !lines[0].muted)
        let codex = try #require(lines.first { $0.id == .codex })
        #expect(codex.status == Copy.text(.planNothingYet) && codex.muted)
        #expect(codex.detail.contains("Commands: not yet in this client"))
        #expect(lines.first { $0.id == .cursor }?.status == Copy.text(.planNotOnThisMac))
        let failed = ClientResult(client: .codex, result: "failed", reason: nil, message: "Disk full", skipped: [])
        let partial = ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: [
            PartPlan(kind: "skill", name: "s", delivery: "delivered", reason: nil, note: "unconfirmed"),
            PartPlan(kind: "agent", name: "a", delivery: "skipped", reason: "no_client_support", note: nil)])
        let more = PluginCardPresenter.resultLines([failed, partial])
        #expect(more[0].status == "Failed: Disk full" && !more[0].muted)
        #expect(more[1].status == Copy.text(.pluginResultPartial))
        #expect(more[1].detail.contains("Agents: this client has no such feature"))
        #expect(more[1].detail.contains(Copy.text(.partUnconfirmed)))
    }

    @Test func installed_lines_come_from_the_inventory_clients() throws {
        let inv = try Fixtures.inventory("inventory-market-plugin.json")
        let p = try #require(inv.items.first { $0.kind == .plugin })
        let lines = PluginCardPresenter.installedLines(try #require(p.clients))
        #expect(lines.count == 1 && lines[0].status == Copy.text(.planInstalled) && !lines[0].muted)
        let off = InventoryClient(client: .codex, result: "installed", enabled: false, path: nil, skipped: [])
        #expect(PluginCardPresenter.installedLines([off])[0].status == Copy.text(.pluginClientOff))
    }

    @Test func new_copy_keys_have_the_brief_text() {
        #expect(Copy.text(.pluginCardTitle) == "Install for every client")
        #expect(Copy.text(.partNotYet) == "%@: not yet in this client")
        #expect(Copy.text(.planRunsHooks) == "Runs hooks on %d events")
        #expect(Copy.text(.planRunsOneHook) == "Runs hooks on 1 event")
        #expect(Copy.text(.pluginFinishInstall) == "Finish install")
        #expect(Copy.text(.pluginUpdate) == "Update")
        #expect(Copy.text(.pluginPartKindMcp) == "MCP servers")
        for (client, name) in [(ClientID.claudeCode, "Claude Code"), (.codex, "Codex"), (.cursor, "Cursor"),
                               (.geminiCli, "Gemini CLI"), (.antigravity, "Antigravity"), (.vsCode, "VS Code"),
                               (.windsurf, "Windsurf"), (.pi, "pi")] {
            #expect(client.title == name)
        }
    }

    @Test func kept_plugin_copies_and_plugin_ids_read_plainly() {
        #expect(ActionSummarizer.displayName("market:plugin-copy:writing") == "writing")
        #expect(ActionSummarizer.displayName("plugin:shared:writing@scn-o-r") == "writing")
        #expect(ActionSummarizer.displayName("skill:shared:a") == "a")
    }

    @Test func result_lines_map_up_to_date_and_set_results_to_copy() throws {
        let finish = try #require(try Fixtures.market("market-install-plugin-finish.json").report.results.first)
        let lines = PluginCardPresenter.resultLines(finish.clients)
        #expect(lines[0].id == .claudeCode && lines[0].status == Copy.text(.pluginResultUpToDate) && lines[0].muted)
        #expect(lines[0].status != finish.clients[0].message, "not the runner's raw text")
        #expect(lines[1].status == Copy.text(.pluginResultPartial))
        func line(_ result: String) -> ClientLine {
            PluginCardPresenter.resultLines([ClientResult(client: .codex, result: result, reason: nil, message: "raw", skipped: [])])[0]
        }
        #expect(line("off").status == Copy.text(.pluginResultOff))
        #expect(line("on").status == Copy.text(.pluginResultOn))
        #expect(line("removed").status == Copy.text(.pluginResultRemoved))
        #expect(line("up_to_date").status == Copy.text(.pluginResultUpToDate))
    }

    @Test func recorded_plans_with_hooks_unconfirmed_cursor_and_a_blocked_client() throws {
        let hooks = try #require(try Fixtures.market("market-plan-hooks.json").report.plan)
        let lines = PluginCardPresenter.planLines(hooks)
        let claude = try #require(lines.first { $0.id == .claudeCode })
        #expect(claude.discloses.first == Copy.text(.planRunsOneHook))
        #expect(claude.discloses.contains("Starts 1 MCP server") && claude.discloses.contains("tidy: npx -y tidy-mcp"))
        #expect(claude.discloses.contains("PreToolUse runs: echo checking"))
        let cursor = try #require(lines.first { $0.id == .cursor })
        #expect(cursor.status == Copy.text(.planSkillsOnly))
        #expect(cursor.detail.contains(Copy.text(.partUnconfirmed)))
        let codex = try #require(lines.first { $0.id == .codex })
        #expect(!codex.detail.contains(Copy.text(.partUnconfirmed)))
        // One number: the card's hook count is the count the catalog and the installed page show.
        let source = try #require(try Fixtures.market("market-plan-hooks.json").report.sources.first)
        let contents = try #require(source.items.first { $0.id == hooks.itemId }?.contents)
        #expect(contents.hooks == hooks.clients[0].runsHooks.count)
        #expect(Copy.format(.planRunsHooks, 2) == "Runs hooks on 2 events")
        let blocked = try #require(try Fixtures.market("market-plan-blocked.json").report.plan)
        let b = try #require(PluginCardPresenter.planLines(blocked).first { $0.id == .claudeCode })
        #expect(b.status == blocked.clients[0].blocked?.message && !b.muted && b.discloses.isEmpty)
    }

    @Test func an_event_without_command_text_has_no_dangling_line_and_servers_are_counted() throws {
        let p = try plan()
        let blank = ClientPlan(
            client: .claudeCode, present: true, delivery: "native", summary: .everything, parts: [],
            runsHooks: [HookPart(event: "Stop", commands: []), HookPart(event: "PreToolUse", commands: ["  ", "echo hi"])],
            startsMcp: [McpPart(name: "a", command: "npx a"), McpPart(name: "b", command: "npx b")],
            blocked: nil, installed: false)
        let custom = PluginPlan(itemId: p.itemId, name: p.name, version: p.version, repo: p.repo, commit: p.commit,
                                contentHash: p.contentHash, check: p.check, clients: [blank])
        let d = PluginCardPresenter.planLines(custom)[0].discloses
        #expect(d == ["Runs hooks on 2 events", "PreToolUse runs: echo hi", "Starts 2 MCP servers", "a: npx a", "b: npx b"])
        #expect(!d.contains { $0.hasSuffix("runs: ") || $0.hasSuffix("runs:") })
    }

    @Test func the_plan_of_an_installed_plugin_reads_installed() throws {
        let plan = try #require(try Fixtures.market("market-plan-installed.json").report.plan)
        let lines = PluginCardPresenter.planLines(plan)
        #expect(lines.first { $0.id == .claudeCode }?.status == Copy.text(.planInstalled))
    }
}
