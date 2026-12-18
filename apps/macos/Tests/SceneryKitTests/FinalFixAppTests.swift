import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"
private let pluginID = "market:\(repo):plugin:writing"

@MainActor
struct FinalFixAppTests {
    private func pluginItem(state: ItemState = .managed, clientsEnabled: [Bool]? = nil) throws -> InventoryItem {
        let p = try #require(try Fixtures.inventory("inventory-market-plugin.json").items.first { $0.kind == .plugin })
        var clients = p.clients
        if let flags = clientsEnabled, let existing = p.clients {
            clients = zip(existing, flags).map {
                InventoryClient(client: $0.client, result: $0.result, enabled: $1, path: $0.path,
                                skipped: $0.skipped, delivered: $0.delivered)
            }
        }
        return InventoryItem(id: p.id, kind: p.kind, client: p.client, name: p.name, path: p.path, contentHash: p.contentHash,
                             state: state, enabled: state != .disabled, marketplace: p.marketplace, protected: false,
                             paidOnly: false, check: p.check, source: p.source, clients: clients, parts: p.parts)
    }

    private var both: [String: PluginMarketState] { [pluginID: PluginMarketState(updateAvailable: true, missingClients: [.cursor])] }

    // I1

    @Test func a_plugin_turned_off_anywhere_offers_neither_update_nor_finish_install() throws {
        let off = RowPresenter.make(try pluginItem(state: .disabled), managementAllowed: true, market: both)
        #expect(off.actions == [.turnOn, .remove])
        // Partly off (one client's enabled flag is false) while the item itself reads managed.
        let partly = RowPresenter.make(try pluginItem(clientsEnabled: [true, false]), managementAllowed: true, market: both)
        #expect(!partly.actions.contains(.update) && !partly.actions.contains(.finishInstall))
        let on = RowPresenter.make(try pluginItem(), managementAllowed: true, market: both)
        #expect(on.actions == [.remove, .update, .finishInstall])
    }

    @Test func detail_of_a_turned_off_plugin_says_to_turn_it_on() throws {
        let off = try #require(DetailPresenter.make(copies: [try pluginItem(state: .disabled)], managementAllowed: true, market: both))
        #expect(off.notes.contains("Turn it on to update."))
        #expect(!off.actions.contains(.update))
        let on = try #require(DetailPresenter.make(copies: [try pluginItem()], managementAllowed: true, market: both))
        #expect(!on.notes.contains("Turn it on to update."))
    }

    @Test func the_catalog_card_of_a_turned_off_plugin_has_no_update_or_finish_install() throws {
        var object = try #require(try JSONSerialization.jsonObject(
            with: Fixtures.data("market-list-plugin-update.json")) as? [String: Any])
        var sources = try #require(object["sources"] as? [[String: Any]])
        var items = try #require(sources[0]["items"] as? [[String: Any]])
        let i = try #require(items.firstIndex { $0["kind"] as? String == "plugin" && $0["installed"] != nil })
        var installed = try #require(items[i]["installed"] as? [String: Any])
        installed["state"] = "disabled"
        installed["missing_clients"] = ["cursor"]
        items[i]["installed"] = installed
        sources[0]["items"] = items
        object["sources"] = sources
        let report = try RunnerJSON.decoder().decode(
            MarketReport.self, from: JSONSerialization.data(withJSONObject: object))
        let id = try #require(items[i]["id"] as? String)
        let detail = try #require(CatalogPresenter.detail(id, in: report.sources[0]))
        #expect(detail.pluginActions.isEmpty)
        #expect(detail.note == "Turn it on from the installed list to update.")
        // The list row shows the Installed status and no Update button that leads nowhere.
        let row = try #require(CatalogPresenter.rows(report.sources[0]).first { $0.id == id })
        #expect(row.status?.word == "Installed" && row.button == nil)
    }

    // I2

    @Test func the_update_card_updates_the_skills_of_an_old_skills_only_client() throws {
        let plan = try #require(try Fixtures.market("market-plan-installed.json").report.plan)
        let codex = try #require(plan.clients.first { $0.client == .codex })
        #expect(codex.installed || codex.summary == .installed)
        let line = try #require(PluginCardPresenter.planLines(plan, action: .update, missing: [.codex]).first { $0.id == .codex })
        #expect(line.status == Copy.text(.planGetsNewVersion) && !line.muted)
        #expect(line.detail == ["Finish install adds its commands and agents afterwards."])
        #expect(line.delivered.isEmpty)
        // A client with no copy at all is still not part of the update.
        let fresh = try #require(try Fixtures.market("market-plan.json").report.plan)
        let cursor = try #require(PluginCardPresenter.planLines(fresh, action: .update, missing: [.cursor]).first { $0.id == .cursor })
        #expect(cursor.status == Copy.text(.planNotPartOfUpdate) && cursor.muted)
    }

    // M1, M2

    @Test func a_partial_result_after_an_update_reads_updated() {
        let part = ClientResult(client: .codex, result: "partial", reason: nil, message: "", skipped: [])
        #expect(PluginCardPresenter.resultLines([part])[0].status == "Installed; some parts were not added")
        #expect(PluginCardPresenter.resultLines([part], afterUpdate: true)[0].status == "Updated; some parts were not added")
    }

    @Test func a_client_put_back_after_a_group_failure_shows_the_runner_message_alone_muted() {
        let msg = "Not updated: Cursor could not be updated (disk full), so Codex was put back as it was."
        let back = ClientResult(client: .codex, result: "failed", reason: nil, message: msg, skipped: [])
        let line = PluginCardPresenter.resultLines([back], afterUpdate: true)[0]
        #expect(line.status == msg && line.muted)
        // A stuck rollback starts the same way but is not put back: it keeps the failed presentation.
        let stuck = ClientResult(client: .codex, result: "failed", reason: nil, message:
            "Not updated: Cursor could not be updated (x), and these files could not be put back: ~/a. The next update takes it out of Codex.",
            skipped: [])
        let sl = PluginCardPresenter.resultLines([stuck], afterUpdate: true)[0]
        #expect(sl.status.hasPrefix("Failed: Not updated:") && !sl.muted)
        let real = ClientResult(client: .cursor, result: "failed", reason: nil, message: "disk full", skipped: [])
        let l2 = PluginCardPresenter.resultLines([real], afterUpdate: true)[0]
        #expect(l2.status == "Failed: disk full" && !l2.muted)
    }

    // M3

    @Test func delivered_parts_are_structured_with_a_path_of_their_own() throws {
        let p = PartPlan(kind: "command", name: "edit", delivery: "translated", reason: nil, note: nil,
                         losses: [Loss(code: "slash_name", detail: "/edit")], path: "~/.cursor/commands/edit.md")
        let d = PluginCardPresenter.deliveredLines([p])
        #expect(d == [DeliveredPart(kind: "Command", name: "edit", path: "~/.cursor/commands/edit.md", losses: ["Run it as /edit"])])
        #expect(d[0].text == "Command edit: ~/.cursor/commands/edit.md")
    }

    // M5

    @Test func every_part_kind_is_named_through_copy() {
        let names = ["skill", "command", "agent", "hook", "mcp_server", "lsp_server", "widget"].map {
            PluginCardPresenter.deliveredLines([PartPlan(kind: $0, name: "x", delivery: "weird", reason: nil, note: nil)])[0].title
        }
        let odd = PluginCardPresenter.deliveredLines([PartPlan(kind: "agent", name: "r", delivery: "brand_new", reason: nil, note: nil)])[0]
        #expect(odd.headline == "Agent r: brand_new" && odd.kind == "Agent" && odd.name == "r")
        #expect(names == ["Skill x", "Command x", "Agent x", "Hook x", "MCP server x", "Language server x", "Part x"])
        #expect(PluginCardPresenter.kindTitle("widget") == "Other parts")
    }

    // M7

    @Test func an_odd_loss_never_fails_the_whole_decode() throws {
        let json = #"""
        {"kind":"command","name":"x","delivery":"translated","reason":null,"note":null,"path":"~/p",
         "losses":[{"code":"tool_list","detail":["a","b"]},{"detail":"no code"},{"code":"model","detail":5},"bare",{"code":"x"}]}
        """#
        let part = try RunnerJSON.decoder().decode(PartPlan.self, from: Data(json.utf8))
        #expect(part.losses == [Loss(code: "tool_list", detail: "a, b"), Loss(code: "unknown", detail: "no code"),
                                Loss(code: "model", detail: "5"), Loss(code: "bare"), Loss(code: "x")])
    }

    // New loss codes and notes on skipped parts

    @Test func the_new_loss_codes_have_their_own_texts() {
        func t(_ code: String, _ d: String? = nil) -> [String] { PluginCardPresenter.lossTexts(Loss(code: code, detail: d)) }
        #expect(t("settings_loose") == ["Its settings were written in a way that had to be read loosely; check them"])
        #expect(t("settings_unreadable") == ["Its settings could not be read and were left out"])
        #expect(t("shared_skill_visible") == ["Other clients that read the shared skills folder also list it as a skill"])
        #expect(t("shell_runs") == ["Its shell lines run in this client after it asks, whatever tool limits it had"])
        #expect(t("tool_list", "only its built-in tools") == ["Its tool list is not kept: it can use only this client's built-in tools"])
    }

    @Test func a_note_on_a_skipped_part_follows_its_line_for_every_reason() {
        func detail(_ reason: String, _ note: String) -> [String] {
            let part = PartPlan(kind: "command", name: "c", delivery: "skipped", reason: reason, note: note)
            return PluginCardPresenter.resultLines(
                [ClientResult(client: .cursor, result: "partial", reason: nil, message: "", skipped: [part])])[0].detail
        }
        #expect(detail("name_taken", "another file in this plugin has the same name")
                == ["Command c: a file with this name is already there; Scenery leaves it as it is (another file in this plugin has the same name)"])
        #expect(detail("unreadable", "its settings could not be read") == ["Command c: could not be read (its settings could not be read)"])
        #expect(detail("not_yet", "later") == ["Commands: not yet in this client (later)"])
    }

    // M8: a refused Update reaches the card page's message

    @Test func a_refused_update_message_reaches_the_action_message() async throws {
        let msg = "The plugin is turned off for Codex. Turn it on first, then update."
        let report = MarketReport(
            schema: 1, command: "update", presence: .freeMode, sources: [],
            results: [MarketResult(id: pluginID, result: .failed, message: msg, inventoryId: nil, contentHash: nil, findings: [])])
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        market.updateResult = .success(MarketCommandResult(report: report, exitCode: 1))
        let m = try await model(market, folder)
        await m.updatePlugin(pluginID)
        #expect(m.actionMessage == msg)
    }

    @Test func after_an_update_the_partial_result_is_marked_as_an_update() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(update: "market-update-plugin.json")
        let m = try await model(market, folder)
        await m.updatePlugin(pluginID)
        #expect(m.pluginResultsAfterUpdate[pluginID] == true)
    }

    static var plainReport: MarketReport {
        let json = #"""
        {"schema":1,"command":"update","presence":"free_mode","sources":[],
         "results":[{"id":"market:scenery-fixtures/market-demo:plugin:writing","result":"updated","message":"Updated writing.","findings":[],
           "clients":[{"client":"codex","result":"installed","reason":null,"message":"Updated in Codex.","skipped":[]}]}]}
        """#
        return try! RunnerJSON.decoder().decode(MarketReport.self, from: Data(json.utf8))
    }

    private func model(_ market: MarketClient, _ folder: AppFolder) async throws -> AppModel {
        let inv = try Fixtures.inventory("inventory-market-plugin.json")
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inv, raw: try Fixtures.data("inventory-market-plugin.json")))
        try MarketStore(folder: folder).save(try Fixtures.market("market-list-plugin-update.json").report)
        let runner = ScriptedRunner([inv])
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: nil, presentations: steadyCoordinator(), market: market,
                         marketStore: MarketStore(folder: folder))
        await m.start()
        m.showRepository(repo)
        return m
    }
}

struct TurnOnPartialTests {
    @Test func a_turn_on_that_left_a_part_out_shows_the_runner_message() throws {
        let json = #"""
        {"schema":1,"command":"enable","presence":"free_mode","set_aside":null,
         "results":[{"id":"plugin:shared:writing@scn-o-r","result":"on","candidates":[],
         "message":"Turned writing on, except: Cursor left out command:edit (~/.cursor/commands/edit.md): something of yours is already there. Move it, then turn the plugin off and on again."}]}
        """#
        let report = try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8))
        let summary = ActionSummarizer.summarize(LocalCommandResult(report: report, exitCode: 0))
        #expect(summary.succeeded == ["plugin:shared:writing@scn-o-r"])
        #expect(summary.notices.map(\.text) == [report.results[0].message])
        // A plain confirmation adds no notice.
        let plain = try RunnerJSON.decoder().decode(LocalReport.self, from: Data(
            #"{"schema":1,"command":"enable","presence":"free_mode","results":[{"id":"a","result":"on","candidates":[],"message":"Turned writing on in every client."}]}"#.utf8))
        #expect(ActionSummarizer.summarize(LocalCommandResult(report: plain, exitCode: 0)).notices.isEmpty)
    }

    @Test func the_update_refusal_and_group_rollback_are_shown_as_the_runner_wrote_them() {
        let refusal = "Some translated files are still set aside because something of yours is in their place. Move it, then try again."
        let failed = PluginCardPresenter.resultLines(
            [ClientResult(client: .codex, result: "failed", reason: nil, message: refusal, skipped: [])])[0]
        #expect(failed.status == "Failed: " + refusal)
        let back = "Not updated: Cursor could not be updated (disk full), so Codex was put back as it was."
        let line = PluginCardPresenter.resultLines(
            [ClientResult(client: .codex, result: "failed", reason: nil, message: back, skipped: [])])[0]
        #expect(line.status == back && line.muted)
    }
}

struct OneSentenceRuleTests {
    @Test func one_sentence_confirmations_are_plain_and_longer_text_says_more() {
        for plain in ["Turned writing on in every client.", "Installed in Codex.", "  Turned writing off. ", ""] {
            #expect(!RunnerMessage.saysMore(plain), "\(plain)")
        }
        #expect(RunnerMessage.saysMore("Turned writing on, except: Cursor left out command:edit (~/x): something of yours is already there. Move it, then turn the plugin off and on again."))
        #expect(RunnerMessage.saysMore("Turned writing off. While finishing an earlier interrupted command: Your changes were kept at ~/Scenery-restored/x."))
    }

    private func enable(_ command: String, _ result: String, _ message: String, id: String = "plugin:shared:writing@scn-o-r") throws -> ActionSummary {
        let json = #"{"schema":1,"command":"\#(command)","presence":"free_mode","results":[{"id":"\#(id)","result":"\#(result)","candidates":[],"message":"\#(message)"}]}"#
        let report = try RunnerJSON.decoder().decode(LocalReport.self, from: Data(json.utf8))
        return ActionSummarizer.summarize(LocalCommandResult(report: report, exitCode: 0))
    }

    @Test func plugin_turn_on_and_off_show_recovery_notes_and_plain_ones_stay_quiet() throws {
        let recovery = "Turned writing on in every client. While finishing an earlier interrupted command: Your changes were kept at ~/Scenery-restored/x."
        #expect(try enable("enable", "on", recovery).notices.map(\.text) == [recovery])
        let off = "Turned writing off. Nothing was deleted. While finishing an earlier interrupted command: Your changes were kept at ~/Scenery-restored/x."
        #expect(try enable("disable", "off", off).notices.map(\.text) == [off])
        #expect(try enable("enable", "on", "Turned writing on in every client.").notices.isEmpty)
        // A skill's own two-sentence confirmation is not a plugin note.
        #expect(try enable("enable", "on", "Turned on. The shared copy is back.", id: "skill:shared:x").notices.isEmpty)
    }

    @MainActor @Test func a_successful_update_shows_a_set_aside_note_from_a_client_message() async throws {
        let note = "Updated in Codex. Your changes were kept at ~/Scenery-restored/writing-codex-edit."
        let json = #"""
        {"schema":1,"command":"update","presence":"free_mode","sources":[],
         "results":[{"id":"market:scenery-fixtures/market-demo:plugin:writing","result":"updated","message":"Updated writing.","findings":[],
           "clients":[{"client":"codex","result":"installed","reason":null,"message":"\#(note)","skipped":[]},
                      {"client":"cursor","result":"installed","reason":null,"message":"Updated in Cursor.","skipped":[]}]}]}
        """#
        let report = try RunnerJSON.decoder().decode(MarketReport.self, from: Data(json.utf8))
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        market.updateResult = .success(MarketCommandResult(report: report, exitCode: 0))
        let inv = try Fixtures.inventory("inventory-market-plugin.json")
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inv, raw: try Fixtures.data("inventory-market-plugin.json")))
        try MarketStore(folder: folder).save(try Fixtures.market("market-list-plugin-update.json").report)
        let m = AppModel(runner: ScriptedRunner([inv]), scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: nil, presentations: steadyCoordinator(), market: market, marketStore: MarketStore(folder: folder))
        await m.start()
        m.showRepository("scenery-fixtures/market-demo")
        await m.updatePlugin("market:scenery-fixtures/market-demo:plugin:writing")
        #expect(m.actionMessage == note)
        // A plain update leaves no message.
        let plain = FinalFixAppTests.plainReport
        market.updateResult = .success(MarketCommandResult(report: plain, exitCode: 0))
        await m.updatePlugin("market:scenery-fixtures/market-demo:plugin:writing")
        #expect(m.actionMessage == nil)
    }
}
