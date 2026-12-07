import Foundation
import Testing
@testable import SceneryKit

struct PluginCardStateTests {
    private let writing = "market:scenery-fixtures/market-demo:plugin:writing"

    // I1: findings are always visible; the page's own card yields only when the install card shows them.
    @Test func findings_show_on_the_card_only_when_the_card_renders_them() {
        // plan loaded
        #expect(PluginCardPresenter.showsFindings(planLoaded: true, resultsShowing: false, findings: 2))
        // plan loading or failed: no plan, so the page keeps its own findings card
        #expect(!PluginCardPresenter.showsFindings(planLoaded: false, resultsShowing: false, findings: 2))
        // results showing instead of the plan lines
        #expect(!PluginCardPresenter.showsFindings(planLoaded: true, resultsShowing: true, findings: 2))
        // installed (plan loaded, nothing to do): the card still lists them
        #expect(PluginCardPresenter.showsFindings(planLoaded: true, resultsShowing: false, findings: 1))
        // nothing to show
        #expect(!PluginCardPresenter.showsFindings(planLoaded: true, resultsShowing: false, findings: 0))
    }

    // I3: one button.
    @Test func one_primary_action_by_state_and_intent() {
        typealias P = PluginCardPresenter
        #expect(P.primaryAction([.install], intent: nil) == .install)
        #expect(P.primaryAction([.update, .finishInstall], intent: nil) == .update)
        #expect(P.primaryAction([.update, .finishInstall], intent: .update) == .update)
        // The runner refuses a finish while an update is waiting, so Update is the button.
        #expect(P.primaryAction([.update, .finishInstall], intent: .finishInstall) == .update)
        #expect(P.primaryAction([.finishInstall], intent: .finishInstall) == .finishInstall)
        #expect(P.primaryAction([.finishInstall], intent: nil) == .finishInstall)
        #expect(P.primaryAction([], intent: .install) == nil)
    }

    // M2: title and intro follow the state.
    @Test func the_heading_follows_the_state() {
        typealias P = PluginCardPresenter
        #expect(P.heading(action: .install, resultsShowing: false).title == Copy.text(.pluginCardTitle))
        #expect(P.heading(action: .install, resultsShowing: false).intro == Copy.text(.pluginCardIntro))
        #expect(P.heading(action: .update, resultsShowing: false).title == Copy.text(.pluginUpdateTitle))
        #expect(P.heading(action: .update, resultsShowing: false).intro == Copy.text(.pluginUpdateIntro))
        #expect(P.heading(action: .finishInstall, resultsShowing: false).title == Copy.text(.pluginFinishTitle))
        #expect(P.heading(action: .finishInstall, resultsShowing: false).intro == Copy.text(.pluginFinishIntro))
        let done = P.heading(action: nil, resultsShowing: false)
        #expect(done.title == Copy.text(.pluginInstalledTitle) && done.intro == nil)
        let results = P.heading(action: .finishInstall, resultsShowing: true)
        #expect(results.title == Copy.text(.pluginResultsTitle) && results.intro == nil)
        #expect(!Copy.text(.pluginUpdateIntro).contains("Installs the whole plugin"))
    }

    // M1: a client that gets nothing is one quiet line.
    @Test func a_client_that_gets_nothing_is_one_muted_line() throws {
        let plan = try #require(try Fixtures.market("market-plan.json").report.plan)
        let codex = try #require(PluginCardPresenter.planLines(plan).first { $0.id == .antigravity })
        #expect(codex.status == Copy.text(.planNotOnThisMac) && codex.muted && codex.detail.isEmpty && codex.disclosures.isEmpty)
        let r = try #require(try Fixtures.market("market-install-plugin.json").report.results.first)
        let line = try #require(PluginCardPresenter.resultLines(r.clients).first { $0.id == .antigravity })
        #expect(line.muted && line.detail.isEmpty && line.delivered.isEmpty)
        // A client that gets something keeps its skipped-part lines.
        let hooks = try #require(try Fixtures.market("market-plan-hooks.json").report.plan)
        let cursor = try #require(PluginCardPresenter.planLines(hooks).first { $0.id == .cursor })
        #expect(!cursor.detail.isEmpty)
    }

    // M4
    @Test func an_unknown_result_without_a_message_never_reads_empty_or_raw() {
        let line = PluginCardPresenter.resultLines(
            [ClientResult(client: .codex, result: "half_done", reason: nil, message: "", skipped: [])])[0]
        #expect(line.status == Copy.text(.planBlockedFallback) && !line.status.contains("_"))
        let kept = PluginCardPresenter.resultLines(
            [ClientResult(client: .codex, result: "half_done", reason: nil, message: "Said so.", skipped: [])])[0]
        #expect(kept.status == "Said so.")
    }

    // M3 / C5: a member skill that was installed with the plugin (`installed.part_of`) is a plain line, not a
    // button; one installed alone keeps its own state and buttons.
    @Test func member_skills_of_an_installed_plugin_have_no_button() throws {
        let update = try #require(try Fixtures.market("market-list-plugin-update.json").report.sources.first)
        let with = try #require(CatalogPresenter.detail(writing, in: update))
        #expect(with.memberSkills.map(\.button) == [.withPlugin])
        #expect(with.partOf == nil)
        // The skill's own page and its table row say so too, and offer nothing of their own.
        let proofread = "market:scenery-fixtures/market-demo:skill:plugins/writing/skills/proofread"
        let own = try #require(CatalogPresenter.detail(proofread, in: update))
        #expect(own.partOf == PartOfPlugin(id: writing, name: "writing"))
        #expect(CatalogPresenter.rows(update).first { $0.id == proofread }?.button == .withPlugin)
        #expect(CatalogPresenter.rows(update).first { $0.id == proofread }?.selectable == false)
        // A skill installed alone (no `part_of`): its normal state, even inside an installed plugin.
        let plan = try #require(try Fixtures.market("market-plan.json").report.sources.first)
        let alone = try #require(CatalogPresenter.detail(writing, in: plan))
        #expect(alone.memberSkills.map(\.button) == [.installed])
        let aloneOwn = try #require(CatalogPresenter.detail(proofread, in: plan))
        #expect(aloneOwn.partOf == nil)
        #expect(Copy.text(.catalogWithPlugin) == "Installed with the plugin")
    }

    // I2: the installed page lists the MCP servers by name.
    @Test func the_installed_plugin_page_lists_mcp_server_names() throws {
        let p = try #require(try Fixtures.inventory("inventory-market-plugin.json").items.first { $0.kind == .plugin })
        let d = try #require(DetailPresenter.make(copies: [p], managementAllowed: true))
        #expect(d.mcpServers == ["lint"])
        #expect(d.parts.map(\.count) == [1, 0, 1, 0, 1])
        let skill = DetailPresenter.make(makeItem(name: "s"), managementAllowed: true)
        #expect(skill.mcpServers.isEmpty)
    }
}
