import Foundation
import Testing
@testable import SceneryKit

struct PluginPlanTests {
    /// The structured lines as the older flat text: "Title: path", then each loss indented.
    private func flat(_ parts: [DeliveredPart]) -> [String] {
        parts.flatMap { [$0.text] + $0.losses.map { "  " + $0 } }
    }

    private func plan() throws -> PluginPlan {
        try #require(try Fixtures.market("market-plan.json").report.plan)
    }

    @Test func plan_fixture_decodes() throws {
        let p = try plan()
        #expect(p.itemId == "market:scenery-fixtures/market-demo:plugin:writing")
        #expect(p.name == "writing" && p.version == "1.0.0")
        #expect(p.clients.map(\.client) == [.claudeCode, .codex, .cursor, .geminiCli, .antigravity, .vsCode, .windsurf, .pi])
        #expect(p.clients[0].summary == .everything && p.clients[0].present && p.clients[0].delivery == "native")
        #expect(p.clients[1].summary == .someParts && p.clients[1].present && p.clients[1].delivery == "parts")
        #expect(p.clients[2].summary == .notOnThisMac && !p.clients[2].present)
        #expect(p.clients[0].startsMcp == [McpPart(name: "lint", command: "npx -y lint-mcp")])
        #expect(p.clients[1].parts.map(\.reason) == ["installed_alone", nil, nil])
        #expect(p.clients[1].parts[1].delivery == "translated" && p.clients[1].parts[1].path == "~/.agents/skills/writing-edit")
        #expect(p.clients[1].parts[1].losses == [Loss(code: "slash_name", detail: "$writing-edit"), Loss(code: "shared_skill_visible")])
        #expect(p.check.status == .noKnownIndicators)
    }

    @Test func install_fixture_has_client_results() throws {
        let r = try #require(try Fixtures.market("market-install-plugin.json").report.results.first)
        #expect(r.result == .installed)
        #expect(r.clients.count == 8)
        #expect(r.clients[0].client == .claudeCode && r.clients[0].result == "installed")
        #expect(r.clients[1].result == "partial" && r.clients[1].skipped.count == 1 && r.clients[1].delivered.count == 2)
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
        #expect(p.clients?.map(\.client) == [.claudeCode, .codex] && p.clients?[0].enabled == true)
        #expect(p.clients?[1].path == "~/.codex" && p.clients?[1].delivered.count == 2)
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
        #expect(codex.status == "Commands, MCP servers" && !codex.muted)
        #expect(flat(codex.delivered) == ["Command edit: ~/.agents/skills/writing-edit", "  Run it as $writing-edit", "  Other clients that read the shared skills folder will also list it as a skill", "MCP server writing-lint: ~/.codex/config.toml"])
        #expect(codex.detail.contains("proofread: you already have this skill; Scenery leaves it as it is"))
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
        #expect(codex.status == Copy.text(.pluginResultPartial) && !codex.muted)
        #expect(flat(codex.delivered) == ["MCP server writing-lint: ~/.codex/config.toml", "Command edit: ~/.agents/skills/writing-edit", "  Run it as $writing-edit", "  Other clients that read the shared skills folder will also list it as a skill"])
        #expect(lines.first { $0.id == .cursor }?.status == Copy.text(.planNotOnThisMac))
        let failed = ClientResult(client: .codex, result: "failed", reason: nil, message: "Disk full", skipped: [])
        let partial = ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: [
            PartPlan(kind: "skill", name: "s", delivery: "shared_folder", reason: nil, note: "unconfirmed"),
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
        #expect(lines.count == 2 && lines[0].status == Copy.text(.planInstalled) && !lines[0].muted)
        #expect(lines[1].status == Copy.text(.pluginResultPartial) && flat(lines[1].delivered) == ["MCP server writing-lint: ~/.codex/config.toml", "Command edit: ~/.agents/skills/writing-edit", "  Run it as $writing-edit", "  Other clients that read the shared skills folder will also list it as a skill"])
        let off = InventoryClient(client: .codex, result: "installed", enabled: false, path: nil, skipped: [])
        #expect(PluginCardPresenter.installedLines([off])[0].status == Copy.text(.pluginClientOff))
    }

    @Test func new_copy_keys_have_the_brief_text() {
        // The plugin page's section (Task 9): the title is the portal's, its meta says where it installs.
        #expect(Copy.text(.pluginCardTitle) == "What each client gets")
        #expect(Copy.text(.pluginCardIntro) == "Installs to every AI client on this Mac")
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
        // Everything Codex can take is delivered: no longer partial.
        #expect(lines[1].status == Copy.text(.pluginResultInstalled))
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
        #expect(claude.discloses.first == "Runs hooks on 2 events")
        #expect(claude.discloses.contains("Starts 1 MCP server") && claude.discloses.contains("tidy: npx -y tidy-mcp"))
        #expect(claude.discloses.contains("PreToolUse runs: echo checking"))
        let cursor = try #require(lines.first { $0.id == .cursor })
        #expect(cursor.status == "Skills, MCP servers")
        #expect(!cursor.detail.contains(Copy.text(.partUnconfirmed)))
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

    // MARK: Parts (commands and agents translated for Codex, Cursor and Gemini CLI)

    private func parts() throws -> PluginPlan {
        try #require(try Fixtures.market("market-plan-parts.json").report.plan)
    }

    @Test func parts_plan_fixture_decodes() throws {
        let p = try parts()
        let codex = try #require(p.clients.first { $0.client == .codex })
        #expect(codex.summary == .everything && codex.delivery == "parts")
        #expect(codex.parts.first { $0.kind == "command" }?.losses.first?.code == "slash_name")
        let cursor = try #require(p.clients.first { $0.client == .cursor })
        #expect(cursor.parts.first { $0.kind == "agent" }?.reason == "name_taken")
        #expect(cursor.parts.first { $0.kind == "agent" }?.path == "~/.cursor/agents/reviewer.md")
        // A part with no losses key decodes with none.
        let gemini = try #require(p.clients.first { $0.client == .geminiCli })
        #expect(gemini.parts.first { $0.kind == "command" }?.losses == [])
    }

    @Test func old_fixtures_still_decode_without_losses() throws {
        let hooks = try #require(try Fixtures.market("market-plan-hooks.json").report.plan)
        #expect(hooks.clients.flatMap(\.parts).allSatisfy { $0.losses.isEmpty })
        let json = #"{"kind":"command","name":"x","delivery":"native","reason":null,"note":null}"#
        let part = try RunnerJSON.decoder().decode(PartPlan.self, from: Data(json.utf8))
        #expect(part.losses.isEmpty && part.path == nil)
        let res = try RunnerJSON.decoder().decode(
            ClientResult.self, from: Data(#"{"client":"codex","result":"installed","reason":null,"message":"m","skipped":[]}"#.utf8))
        #expect(res.delivered.isEmpty)
        let inv = try RunnerJSON.decoder().decode(
            InventoryClient.self, from: Data(#"{"client":"codex","result":"installed","enabled":true,"path":null,"skipped":[]}"#.utf8))
        #expect(inv.delivered.isEmpty)
    }

    @Test func delivered_lines_name_path_and_losses() throws {
        let p = try parts()
        let cursor = try #require(p.clients.first { $0.client == .cursor })
        #expect(flat(PluginCardPresenter.deliveredLines(cursor.parts)) == [
            "Command edit: ~/.cursor/commands/edit.md",
            "  Run it as /edit",
            "  Text typed after its name: this client does not document it, so it is left as text",
            "  Settings this client has no place for: description",
            "MCP server writing-lint: ~/.cursor/mcp.json",
        ])
        let codex = try #require(p.clients.first { $0.client == .codex })
        let lines = flat(PluginCardPresenter.deliveredLines(codex.parts))
        #expect(lines.contains("Agent reviewer: ~/.codex/agents/reviewer.toml"))
        #expect(lines.contains("  Its tool list is not kept: it runs without the shell"))
        // Shared-folder skills and skipped parts give no delivered line.
        #expect(!lines.contains { $0.contains("proofread") })
        let gemini = try #require(p.clients.first { $0.client == .geminiCli })
        #expect(flat(PluginCardPresenter.deliveredLines(gemini.parts)).contains("  Tools this client does not have were dropped: Task"))
    }

    private func text(_ code: String, _ detail: String? = nil) -> [String] {
        PluginCardPresenter.lossTexts(Loss(code: code, detail: detail))
    }

    @Test func tool_list_pieces_are_each_mapped_and_unknown_ones_kept() {
        #expect(text("tool_list", "read-only; can use every tool; a ban could not be read; odd")
                == ["Its tool list is not kept: it runs read-only; it can use every tool; a tool ban could not be read; odd"])
        #expect(text("gemini_syntax", "{{args}}") == ["Text that means something special in Gemini CLI is left as it is: {{args}}"])
        #expect(text("arguments", "positional") == [Copy.text(.lossArgumentsPositional)])
        #expect(text("plugin_root_space") == [Copy.text(.lossPluginRootSpace)])
    }

    @Test func tool_patterns_split_into_a_limit_line_and_a_ban_line() {
        #expect(text("tool_patterns", "Bash; not enforced: Bash(rm:*)")
                == ["Tool limits are not kept: Bash", "A ban is not enforced: Bash(rm:*)"])
        #expect(text("tool_patterns", "Bash, Read") == ["Tool limits are not kept: Bash, Read"])
        #expect(text("tool_patterns", "not enforced: Bash(rm:*)") == ["A ban is not enforced: Bash(rm:*)"])
        #expect(text("tool_patterns") == ["Tool limits are not kept"])
    }

    @Test func tools_dropped_special_details_get_their_own_lines() {
        #expect(text("tools_dropped", "Task, Edit (same tool as a banned one), (unreadable entry)") == [
            "Tools this client does not have were dropped: Task",
            "Removed with a banned tool it shares: Edit",
            "A tool entry could not be read"])
        #expect(text("tools_dropped", "(unreadable entry)") == ["A tool entry could not be read"])
    }

    @Test func a_known_code_without_its_detail_never_shows_the_raw_code() {
        for code in ["slash_name", "claude_variables", "other_settings", "tool_list", "tools_dropped", "gemini_syntax"] {
            let t = text(code)
            #expect(t.count == 1 && !t[0].contains(code) && !t[0].contains("%@") && !t[0].contains("_"), "\(code): \(t)")
        }
        #expect(text("tool_list") == ["Its tool list is not kept"])
    }

    @Test func no_path_has_no_trailing_colon_and_unknown_delivery_is_listed() {
        let bare = PartPlan(kind: "command", name: "edit", delivery: "translated", reason: nil, note: nil)
        #expect(flat(PluginCardPresenter.deliveredLines([bare])) == ["Command edit"])
        let odd = PartPlan(kind: "agent", name: "r", delivery: "brand_new", reason: nil, note: nil)
        #expect(flat(PluginCardPresenter.deliveredLines([odd])) == ["Agent r: brand_new"])
        let shared = PartPlan(kind: "skill", name: "s", delivery: "shared_folder", reason: nil, note: nil)
        #expect(PluginCardPresenter.deliveredLines([shared]).isEmpty)
    }

    @Test func gemini_syntax_skip_line_carries_the_note() {
        let part = PartPlan(kind: "command", name: "c", delivery: "skipped", reason: "gemini_syntax",
                            note: "the command contains !{ and @{")
        let line = PluginCardPresenter.resultLines(
            [ClientResult(client: .geminiCli, result: "partial", reason: nil, message: "", skipped: [part])])[0]
        #expect(line.detail == ["Command c: it contains text Gemini CLI would run or read as a file, so it is not added (the command contains !{ and @{)"])
    }

    @Test func a_turned_off_client_reads_off_even_when_partial() {
        let c = InventoryClient(client: .codex, result: "partial", enabled: false, path: nil, skipped: [])
        #expect(PluginCardPresenter.installedLines([c])[0].status == Copy.text(.pluginClientOff))
        let on = InventoryClient(client: .codex, result: "partial", enabled: true, path: nil, skipped: [])
        #expect(PluginCardPresenter.installedLines([on])[0].status == "Installed; some parts were not added")
    }

    @Test func unknown_loss_code_is_shown_not_hidden() {
        let part = PartPlan(kind: "command", name: "c", delivery: "translated", reason: nil, note: nil,
                            losses: [Loss(code: "brand_new", detail: "x y"), Loss(code: "other_new")], path: "~/.x/c.md")
        #expect(flat(PluginCardPresenter.deliveredLines([part])) == [
            "Command c: ~/.x/c.md", "  Something is not carried over: x y", "  Something is not carried over: other_new"])
    }

    @Test func name_taken_is_a_skip_line_naming_the_part() throws {
        let p = try parts()
        let line = try #require(PluginCardPresenter.planLines(p).first { $0.id == .cursor })
        #expect(line.detail.contains("Agent reviewer: a file with this name is already there; Scenery leaves it as it is"))
        func skip(_ reason: String) -> [String] {
            let part = PartPlan(kind: "agent", name: "a", delivery: "skipped", reason: reason, note: nil)
            return PluginCardPresenter.resultLines([ClientResult(client: .geminiCli, result: "partial", reason: nil, message: "", skipped: [part])])[0].detail
        }
        #expect(skip("invalid_name") == ["Agent a: its name does not fit this client"])
        #expect(skip("no_mapped_tools") == ["Agent a: none of its tools exist in this client, so it is not added"])
        #expect(skip("unreadable") == ["Agent a: could not be read"])
        #expect(skip("gemini_syntax") == ["Agent a: it contains text Gemini CLI would run or read as a file, so it is not added"])
    }

    @Test func result_lines_carry_delivered_parts() throws {
        let r = try #require(try Fixtures.market("market-install-plugin-parts.json").report.results.first)
        let lines = PluginCardPresenter.resultLines(r.clients)
        let gemini = try #require(lines.first { $0.id == .geminiCli })
        #expect(flat(gemini.delivered).prefix(2) == ["MCP server writing-lint: ~/.gemini/settings.json",
                                                     "Command edit: ~/.gemini/commands/writing/edit.toml"])
        #expect(gemini.detail.isEmpty)
        let cursor = try #require(lines.first { $0.id == .cursor })
        #expect(cursor.detail.contains("Agent reviewer: a file with this name is already there; Scenery leaves it as it is"))
    }

    @Test func installed_page_lists_delivered_parts() throws {
        let inv = try Fixtures.inventory("inventory-market-plugin-parts.json")
        let plugin = try #require(inv.items.first { $0.kind == .plugin })
        let clients = try #require(plugin.clients)
        #expect(clients.map(\.client) == [.claudeCode, .codex, .cursor, .geminiCli])
        #expect(clients[2].path == "~/.cursor" && clients[2].skipped.map(\.reason) == ["name_taken"])
        let lines = PluginCardPresenter.installedLines(clients)
        #expect(lines[0].delivered.isEmpty)
        #expect(flat(lines[1].delivered).contains("Agent reviewer: ~/.codex/agents/reviewer.toml"))
        #expect(lines[2].detail.contains("Agent reviewer: a file with this name is already there; Scenery leaves it as it is"))
        #expect(flat(lines[3].delivered).prefix(2) == ["MCP server writing-lint: ~/.gemini/settings.json",
                                                      "Command edit: ~/.gemini/commands/writing/edit.toml"])
    }

    // MARK: MCP servers and hooks written into client config files

    private func configPlan() throws -> PluginPlan {
        try #require(try Fixtures.market("market-plan-config.json").report.plan)
    }

    @Test func config_plan_fixture_decodes() throws {
        let p = try configPlan()
        let codex = try #require(p.clients.first { $0.client == .codex })
        let mcp = try #require(codex.parts.first { $0.kind == "mcp_server" })
        #expect(mcp.delivery == "config" && mcp.key == "hooky-tidy" && mcp.name == "tidy" && mcp.path == "~/.codex/config.toml")
        let line = try #require(PluginCardPresenter.planLines(p).first { $0.id == .codex })
        #expect(line.discloses.contains("Starts 1 MCP server"))
        #expect(line.discloses.contains("hooky-tidy: npx -y tidy-mcp"))
        // Gemini starts the same server; Cursor does not (the name is taken).
        let gemini = try #require(PluginCardPresenter.planLines(p).first { $0.id == .geminiCli })
        #expect(gemini.discloses == ["Starts 1 MCP server", "hooky-tidy: npx -y tidy-mcp"])
        let cursor = try #require(PluginCardPresenter.planLines(p).first { $0.id == .cursor })
        #expect(cursor.disclosures.isEmpty)
    }

    @Test func codex_hooks_add_the_review_line() throws {
        let lines = PluginCardPresenter.planLines(try configPlan())
        let codex = try #require(lines.first { $0.id == .codex })
        #expect(codex.disclosures.contains { $0.headline == "Codex asks you to review new hooks before they run" })
        #expect(codex.discloses.contains("PreToolUse runs: echo checking"))
        // Only Codex asks, and only when it gets hooks.
        for other in lines where other.id != .codex {
            #expect(!other.discloses.contains("Codex asks you to review new hooks before they run"))
        }
        let noHooks = ClientPlan(client: .codex, present: true, delivery: "parts", summary: .someParts, parts: [],
                                 runsHooks: [], startsMcp: [McpPart(name: "k", command: "c")], blocked: nil, installed: false)
        let plan = PluginPlan(itemId: "i", name: "n", version: "1", repo: "r", commit: "c", contentHash: "h",
                              check: try configPlan().check, clients: [noHooks])
        #expect(!PluginCardPresenter.planLines(plan)[0].discloses.contains(Copy.text(.planCodexHookReview)))
    }

    @Test func config_delivered_lines_name_key_and_file() throws {
        let codex = try #require(try configPlan().clients.first { $0.client == .codex })
        #expect(flat(PluginCardPresenter.deliveredLines(codex.parts)) == [
            "Hook PreToolUse: ~/.codex/hooks.json",
            "MCP server hooky-tidy: ~/.codex/config.toml",
        ])
        let r = try #require(try Fixtures.market("market-install-plugin-config.json").report.results.first)
        let lines = PluginCardPresenter.resultLines(r.clients)
        let codexLine = try #require(lines.first { $0.id == .codex })
        #expect(codexLine.status == Copy.text(.pluginResultPartial))
        #expect(flat(codexLine.delivered).contains("MCP server hooky-tidy: ~/.codex/config.toml"))
        let gemini = try #require(lines.first { $0.id == .geminiCli })
        #expect(flat(gemini.delivered) == ["MCP server hooky-tidy: ~/.gemini/settings.json"])
        // The fixture's skipped Notification hook for Codex says what it is.
        #expect(codexLine.detail.contains { $0.hasPrefix("Hooks: this client has no such feature") })
    }

    @Test func mcp_name_taken_with_a_note_shows_the_note_not_you_already_have_one() {
        let part = PartPlan(kind: "mcp_server", name: "supermemory", delivery: "skipped", reason: "name_taken",
                            note: "another plugin installed by Scenery uses this name", key: "supermemory-x")
        let line = PluginCardPresenter.resultLines(
            [ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: [part])])[0]
        #expect(line.detail == ["supermemory-x: not installed in this client (another plugin installed by Scenery uses this name)"])
    }

    @Test func mcp_name_taken_names_the_key() throws {
        let plan = PluginCardPresenter.planLines(try configPlan())
        let cursor = try #require(plan.first { $0.id == .cursor })
        #expect(cursor.detail.contains("hooky-tidy: you already have one with this name; Scenery leaves it as it is"))
        let part = PartPlan(kind: "mcp_server", name: "supermemory", delivery: "skipped", reason: "name_taken", note: nil, key: "supermemory")
        let line = PluginCardPresenter.resultLines(
            [ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: [part])])[0]
        #expect(line.detail == ["supermemory: you already have one with this name; Scenery leaves it as it is"])
        // A file part keeps its own wording.
        let agent = PartPlan(kind: "agent", name: "a", delivery: "skipped", reason: "name_taken", note: nil)
        #expect(PluginCardPresenter.resultLines(
            [ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: [agent])])[0].detail
            == ["Agent a: a file with this name is already there; Scenery leaves it as it is"])
    }

    @Test func no_hook_file_and_not_yet_hooks_are_quiet_skip_lines() throws {
        let lines = PluginCardPresenter.planLines(try configPlan())
        let cursor = try #require(lines.first { $0.id == .cursor })
        // Two hook events, one line.
        #expect(cursor.detail.filter { $0.hasPrefix("Hooks:") } == ["Hooks: the plugin has no hook file for this client"])
        let gemini = try #require(lines.first { $0.id == .geminiCli })
        #expect(gemini.detail.filter { $0.hasPrefix("Hooks:") }.count == 1)
        #expect(gemini.detail.contains { $0.hasPrefix("Hooks: not yet in this client") })
        #expect(gemini.disclosures.allSatisfy { !$0.headline.contains("hook") })
    }

    @Test func new_config_skip_reasons_read_plainly() {
        func detail(_ kind: String, _ name: String, _ reason: String, key: String? = nil, path: String? = nil,
                    note: String? = nil) -> [String] {
            let part = PartPlan(kind: kind, name: name, delivery: "skipped", reason: reason, note: note, path: path, key: key)
            return PluginCardPresenter.resultLines(
                [ClientResult(client: .codex, result: "partial", reason: nil, message: "", skipped: [part])])[0].detail
        }
        #expect(detail("mcp_server", "s", "config_unusable", key: "p-s", path: "~/.codex/config.toml")
                == ["MCP server p-s: Scenery cannot change ~/.codex/config.toml without rewriting it, so it is not added"])
        #expect(detail("mcp_server", "s", "client_settings", key: "p-s")
                == ["MCP server p-s: your settings for this client keep it from running, so it is not added"])
        #expect(detail("hook", "Stop", "variables", note: "uses ${CLAUDE_PLUGIN_DATA}")
                == ["Hook Stop: it uses settings this client cannot fill in, so it is not added (uses ${CLAUDE_PLUGIN_DATA})"])
        #expect(detail("hook", "Stop", "not_for_this_client") == ["Hooks: the plugin leaves it out for this client"])
        #expect(detail("hook", "Stop", "relative_path")
                == ["Hook Stop: its command uses a path inside the plugin that this client cannot find"])
    }

    @Test func hook_matcher_loss_names_the_tools() {
        #expect(PluginCardPresenter.lossTexts(Loss(code: "hook_matcher", detail: "Task, WebFetch"))
                == ["It never runs for these tools, which this client does not have: Task, WebFetch"])
        #expect(PluginCardPresenter.lossTexts(Loss(code: "other_settings", detail: "async"))
                == ["Settings this client has no place for: async"])
    }

    @Test func installed_page_lists_config_parts() throws {
        let inv = try Fixtures.inventory("inventory-market-plugin-config.json")
        let plugin = try #require(inv.items.first { $0.kind == .plugin })
        let clients = try #require(plugin.clients)
        let lines = PluginCardPresenter.installedLines(clients)
        let codex = try #require(lines.first { $0.id == .codex })
        #expect(flat(codex.delivered) == ["Hook PreToolUse: ~/.codex/hooks.json", "MCP server hooky-tidy: ~/.codex/config.toml"])
        let gemini = try #require(lines.first { $0.id == .geminiCli })
        #expect(flat(gemini.delivered) == ["MCP server hooky-tidy: ~/.gemini/settings.json"])
        let cursor = try #require(lines.first { $0.id == .cursor })
        #expect(cursor.detail.contains("hooky-tidy: you already have one with this name; Scenery leaves it as it is"))
        #expect(cursor.detail.contains("Hooks: the plugin has no hook file for this client"))
    }

    @Test func old_fixtures_still_decode_without_key() throws {
        let hooks = try #require(try Fixtures.market("market-plan-hooks.json").report.plan)
        let part = try RunnerJSON.decoder().decode(
            PartPlan.self, from: Data(#"{"kind":"mcp_server","name":"x","delivery":"config","reason":null,"note":null,"path":"~/a"}"#.utf8))
        #expect(part.key == nil)
        #expect(flat(PluginCardPresenter.deliveredLines([part])) == ["MCP server x: ~/a"])
    }
}

extension PluginPlanTests {
    @Test func not_for_this_client_and_no_hook_file_read_differently_and_once_each() {
        let parts = [
            PartPlan(kind: "hook", name: "A", delivery: "skipped", reason: "no_hook_file", note: nil),
            PartPlan(kind: "hook", name: "B", delivery: "skipped", reason: "no_hook_file", note: nil),
            PartPlan(kind: "hook", name: "C", delivery: "skipped", reason: "not_for_this_client", note: nil),
            PartPlan(kind: "hook", name: "D", delivery: "skipped", reason: "not_for_this_client", note: nil),
        ]
        let line = PluginCardPresenter.resultLines(
            [ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: parts)])[0]
        #expect(line.detail == ["Hooks: the plugin has no hook file for this client",
                                "Hooks: the plugin leaves it out for this client"])
    }

    @Test func a_config_part_without_a_path_shows_no_internal_word() {
        let part = PartPlan(kind: "mcp_server", name: "s", delivery: "config", reason: nil, note: nil, key: "p-s")
        let d = PluginCardPresenter.deliveredLines([part])
        #expect(d.count == 1 && d[0].note == nil && d[0].text == "MCP server p-s")
        #expect(!d[0].headline.contains("config"))
    }

    @Test func installed_page_skip_lines_match_the_card_and_keep_the_notes() throws {
        let inv = try Fixtures.inventory("inventory-market-plugin-config.json")
        let clients = try #require(inv.items.first { $0.kind == .plugin }?.clients)
        let lines = PluginCardPresenter.installedLines(clients)
        let cursor = try #require(lines.first { $0.id == .cursor })
        #expect(cursor.detail.contains("hooky-tidy: you already have one with this name; Scenery leaves it as it is"))
        let codex = try #require(lines.first { $0.id == .codex })
        #expect(codex.detail.contains("Hooks: this client has no such feature (Codex has no Notification event)"))
        let gemini = try #require(lines.first { $0.id == .geminiCli })
        #expect(gemini.detail.contains("Hooks: not yet in this client (Gemini's hook file for extensions is not documented yet)"))
        // The card and the installed page say the same for the same client.
        let plan = PluginCardPresenter.planLines(try #require(try Fixtures.market("market-plan-config.json").report.plan))
        for id in [ClientID.codex, .cursor, .geminiCli] {
            let onCard = try #require(plan.first { $0.id == id }).detail
            let installed = try #require(lines.first { $0.id == id }).detail
            #expect(Set(installed) == Set(onCard), "\(id)")
        }
    }
}
