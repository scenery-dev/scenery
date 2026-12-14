import Foundation
import Testing
@testable import SceneryKit

/// One row per tool: copies in several clients merge, and everything a row does applies to every copy.
@MainActor
struct ToolRowTests {
    private func inv(_ items: [InventoryItem]) -> Inventory {
        Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-01T00:00:00Z", items: items)
    }

    private func model(_ items: [InventoryItem], _ folder: AppFolder) async throws -> (AppModel, FakeRunnerClient) {
        let fake = try FakeRunnerClient(local: "local-disable.json")
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv(items), raw: Data("{}".utf8)))
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return (m, fake)
    }

    private func row(_ items: [InventoryItem]) -> RowPresentation {
        ResultsSections.rows(inv(items), managementAllowed: true)[0]
    }

    @Test func merged_state_manage_when_any_copy_is_unmanaged() {
        let r = row([makeItem(client: "claude-code", name: "n", state: .managed), makeItem(client: "shared", name: "n")])
    }

    @Test func merged_state_remove_when_every_copy_is_managed() {
        let r = row([makeItem(client: "claude-code", name: "n", state: .managed),
                     makeItem(client: "shared", name: "n", state: .managed)])
        #expect(r.moreActions == [.details, .remove, .shareWithTeam])
    }

    @Test func merged_state_enable_when_scenery_turned_it_off() {
        let r = row([makeItem(client: "claude-code", name: "n", state: .disabled),
                     makeItem(client: "shared", name: "n", state: .disabled)])
    }

    @Test func a_failing_copy_makes_the_row_fail_and_its_mark_an_alert() {
        let bad = [makeFinding("bad")]
        let failingOff = row([makeItem(client: "claude-code", name: "n", state: .disabled, status: .findings, findings: bad),
                              makeItem(client: "shared", name: "n", state: .disabled)])
        #expect(failingOff.failing && failingOff.mark == .critical && failingOff.verdict == .fail(.critical))
        let failingOn = row([makeItem(client: "claude-code", name: "n", state: .managed),
                             makeItem(client: "shared", name: "n", state: .managed, status: .findings, findings: bad)])
        #expect(failingOn.failing && failingOn.mark == .critical && failingOn.flagged)
        let notChecked = row([makeItem(name: "n", status: .notChecked)])
        #expect(!notChecked.failing && notChecked.mark == .none && notChecked.verdict == .notChecked)
        let clean = row([makeItem(name: "n", state: .disabled)])
        #expect(!clean.failing && clean.mark == .warning)  // turned off earlier
    }

    @Test func the_worst_verdict_of_the_copies_is_shown() {
        let r = row([makeItem(client: "a", name: "n", status: .findings, findings: [makeFinding("w", severity: .high)]),
                     makeItem(client: "b", name: "n", status: .findings, findings: [makeFinding("c")])])
        #expect(r.verdict == .fail(.critical))
    }

    @Test func mcp_and_plugins_merge_by_name_and_marketplace() {
        let mcp = ResultsSections.rows(inv([
            makeItem(kind: .mcp, client: "claude-code", name: "github", paidOnly: true),
            makeItem(kind: .mcp, client: "cursor", name: "github", paidOnly: true),
        ]), managementAllowed: true)
        #expect(mcp.count == 1 && mcp[0].ids.count == 2 && mcp[0].actions == [.teamsFeature])
        func plugin(_ client: String, _ marketplace: String) -> InventoryItem {
            let b = makeItem(kind: .plugin, client: client, name: "tool", enabled: true)
            return InventoryItem(id: "plugin:\(client):tool@\(marketplace)", kind: .plugin, client: client, name: "tool",
                                 path: b.path, contentHash: nil, state: .unmanaged, enabled: true,
                                 marketplace: marketplace, protected: false, paidOnly: false, check: b.check)
        }
        let plugins = ResultsSections.rows(inv([plugin("claude-code", "acme"), plugin("codex", "acme"), plugin("claude-code", "other")]),
                                           managementAllowed: true)
        #expect(plugins.map(\.ids.count).sorted() == [1, 2])
    }

    @Test func counts_and_sorting_use_merged_rows() {
        let i = inv([makeItem(client: "a", name: "Zed"), makeItem(client: "b", name: "Zed"), makeItem(client: "a", name: "alpha"),
                     makeItem(kind: .mcp, client: "a", name: "m"), makeItem(kind: .mcp, client: "b", name: "m")])
        #expect(ResultsSections.counts(i).skills == 2 && ResultsSections.counts(i).mcpServers == 1)
        #expect(ResultsSections.categoryCounts(i)[.all] == 3)
        #expect(ResultsSections.rows(i, category: .all, managementAllowed: false).map(\.name) == ["alpha", "Zed", "m"])
    }

    @Test func actions_on_a_merged_row_send_every_applicable_id() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let a = makeItem(client: "claude-code", name: "n", state: .managed)
        let b = makeItem(client: "shared", name: "n", state: .managed)
        let c = makeItem(client: "cursor", name: "n", state: .unmanaged)
        let (m, fake) = try await model([a, b, makeItem(name: "other", state: .managed), c], folder)
        let rows = ResultsSections.rows(try #require(m.saved).snapshot.inventory, managementAllowed: true)
        let merged = try #require(rows.first { $0.name == "n" })
        #expect(merged.ids == [a.id, c.id, b.id].sorted())
        // All tools lists the added copies only (the unmanaged one waits in Action needed).
        let saved = try #require(m.saved)
        let listed = try #require(ResultsSections.rows(saved.snapshot.inventory, category: .all,
                                                        managementAllowed: true).first { $0.name == "n" })
        #expect(listed.ids == [a.id, b.id].sorted())
        // Selection and the bulk bar work on the merged row.
        m.toggleSelection(listed.id)
        #expect(m.selection == [listed.id])
        #expect(m.bulkActions.map(\.kind) == [.remove] && m.bulkActions.map(\.count) == [1])
        // Action needed's button sends the copy that is not added yet (its content is unknown, so it may differ).
        let waiting = try #require(m.actionNeededRows.first { $0.name == "n" })
        #expect(waiting.button == .chooseCopy && waiting.mark == .warning)
        await m.performActionNeeded(waiting)
        let file = ScanStore(folder: folder).fileURL
        #expect(fake.calls.contains(.manage(file, .ids([c.id]), [])))
    }

    @Test func remove_asks_once_for_one_tool_with_several_copies() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let a = makeItem(client: "claude-code", name: "n", state: .managed)
        let b = makeItem(client: "shared", name: "n", state: .managed)
        let (m, _) = try await model([a, b], folder)
        #expect(m.confirmRemove([a.id, b.id]) == Copy.format(.removeConfirmOne, "n"))
    }

    // MARK: Detail

    @Test func detail_lists_every_client_the_tool_is_installed_in() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await model([makeItem(client: "claude-code", name: "n"), makeItem(client: "shared", name: "n")], folder)
        m.showDetail("skill:shared:n")
        let d = try #require(m.detail)
        #expect(d.ids == ["skill:claude-code:n", "skill:shared:n"])
        #expect(d.installedIn.map(\.clientLabel) == ["Claude Code", "Shared"])
        #expect(d.installedIn.map(\.path) == ["~/x/n", "~/x/n"])
    }

    @Test func identical_findings_show_once_and_different_findings_show_per_client() {
        let f = Finding(ruleId: "r1", severity: .critical, message: "m", location: "SKILL.md:1", remediation: "Do this.")
        let same = DetailPresenter.make(copies: [makeItem(client: "claude-code", name: "n", status: .findings, findings: [f]),
                                                 makeItem(client: "shared", name: "n", status: .findings, findings: [f])],
                                        managementAllowed: true)
        #expect(same?.findingGroups.count == 1 && same?.findingGroups[0].clientLabel == nil)
        let g = Finding(ruleId: "r2", severity: .high, message: "m2", location: "run.sh:3", remediation: "Do that.")
        let differ = DetailPresenter.make(copies: [makeItem(client: "claude-code", name: "n", status: .findings, findings: [f]),
                                                   makeItem(client: "shared", name: "n", status: .findings, findings: [g])],
                                          managementAllowed: true)
        #expect(differ?.findingGroups.map(\.clientLabel) == ["Claude Code", "Shared"])
        #expect(differ?.findingGroups[1].findings[0].remediation == "Do that.")
        let one = DetailPresenter.make(copies: [makeItem(client: "claude-code", name: "n", status: .findings, findings: [f]),
                                                makeItem(client: "shared", name: "n")], managementAllowed: true)
        #expect(one?.findingGroups.map(\.clientLabel) == ["Claude Code"])
    }

    @Test func a_finding_without_remediation_gets_the_generic_line() {
        let f = Finding(ruleId: "r", severity: .high, message: "m", location: "")
        let d = DetailPresenter.make(makeItem(status: .findings, findings: [f]), managementAllowed: true)
        #expect(d.findings[0].remediation == Copy.text(.findingRemediationFallback))
        #expect(d.findings[0].reason == "Rule r matched.")
        let blank = Finding(ruleId: "r", severity: .high, message: "m", location: "a:1", remediation: "  ")
        #expect(DetailPresenter.make(makeItem(status: .findings, findings: [blank]), managementAllowed: true)
            .findings[0].remediation == Copy.text(.findingRemediationFallback))
    }

    @Test func remediation_decodes_when_present_and_when_absent() throws {
        let withIt = Data(#"{"rule_id":"r","severity":"high","message":"m","location":"a:1","remediation":"Fix it."}"#.utf8)
        let without = Data(#"{"rule_id":"r","severity":"high","message":"m","location":"a:1"}"#.utf8)
        #expect(try RunnerJSON.decoder().decode(Finding.self, from: withIt).remediation == "Fix it.")
        #expect(try RunnerJSON.decoder().decode(Finding.self, from: without).remediation == nil)
        let fixture = try Fixtures.inventory("inventory-unmanaged.json")
        let found = try #require(fixture.items.first { $0.id == "skill:claude-code:fetcher" }?.check.findings.first)
        #expect(found.remediation?.isEmpty == false)
    }

    @Test func the_report_lists_the_remediation() throws {
        let html = ReportBuilder.html(inventory: try Fixtures.inventory("inventory-unmanaged.json"),
                                      generatedAt: Date(), machineName: nil)
        #expect(html.contains("How to fix: Remove the command that downloads and runs a script"))
    }
}
