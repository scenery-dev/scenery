import Foundation
import Testing
@testable import SceneryKit

/// A protected item (Anthropic's official marketplace, Codex `openai-*`, Scenery's own entries) is hidden only while
/// its check has nothing to say. One with findings, or whose check was cut short, is listed read-only everywhere.
struct ProtectedFindingsTests {
    static let file = "inventory-protected.json"
    /// (a) protected, critical finding.
    static let flagged = "plugin:codex:fetch-helper@openai-curated"
    /// (b) protected, checked, no findings.
    static let clean = "plugin:codex:calendar@openai-curated"
    /// Protected, check incomplete (a file was skipped), no findings.
    static let partial = "plugin:codex:big-docs@openai-curated"
    /// (c) protected, not checked by design (Anthropic's official marketplace).
    static let official = "plugin:claude-code:github@claude-plugins-official"

    func inventory() throws -> Inventory { try Fixtures.appInventory(Self.file) }

    @Test func the_one_predicate() throws {
        let inv = try inventory()
        func item(_ id: String) throws -> InventoryItem { try #require(inv.items.first { $0.id == id }) }
        #expect(ResultsSections.isListed(try item(Self.flagged)))
        #expect(ResultsSections.isListed(try item(Self.partial)))
        #expect(!ResultsSections.isListed(try item(Self.clean)))
        #expect(!ResultsSections.isListed(try item(Self.official)))
        #expect(ResultsSections.isListed(try item("skill:claude-code:notes")))
        // A finding the status string does not admit to still counts.
        let odd = makeItem(kind: .plugin, isProtected: true, status: .notChecked, findings: [makeFinding("x")])
        #expect(ResultsSections.isListed(odd))
        #expect(!ResultsSections.isListed(makeItem(kind: .plugin, isProtected: true, status: .unknown)))
    }

    @Test func table_lists_flagged_and_incomplete_only() throws {
        let inv = try inventory()
        for teams in [false, true] {
            let ids = ResultsSections.rows(inv, category: .all, managementAllowed: !teams, teamsMode: teams)
                .flatMap(\.ids)
            #expect(Set(ids) == [Self.flagged, Self.partial, "skill:claude-code:notes"])
        }
        #expect(Set(ResultsSections.listed(inv).items.map(\.id)) == [Self.flagged, Self.partial, "skill:claude-code:notes"])
    }

    @Test func counts_include_flagged_protected() throws {
        let c = ResultsSections.displayCounts(try inventory())
        #expect(c.plugins == 2)
        #expect(c.skills == 1)
    }

    @Test func row_is_read_only_with_the_alert_mark() throws {
        let inv = try inventory()
        for teams in [false, true] {
            let rows = ResultsSections.rows(inv, category: .all, managementAllowed: !teams, teamsMode: teams)
            let flagged = try #require(rows.first { $0.id == Self.flagged })
            #expect(flagged.actions.isEmpty)
            #expect(flagged.moreActions == [.details])
            #expect(flagged.verdict == .fail(.critical))
            #expect(flagged.mark == .critical)
            #expect(flagged.stateText == Copy.text(.stateProtected))
            let partial = try #require(rows.first { $0.id == Self.partial })
            #expect(partial.actions.isEmpty)
            #expect(partial.checkText == Copy.text(.checkIncomplete))
            #expect(partial.mark == .none)
        }
        // Hidden ones keep no mark and no actions (as before).
        let clean = RowPresenter.make(try #require(inv.items.first { $0.id == Self.clean }), managementAllowed: true)
        #expect(clean.actions.isEmpty)
        #expect(clean.mark == .none)
    }

    @Test func detail_page_has_the_findings_and_no_actions() throws {
        let inv = try inventory()
        let copies = ResultsSections.copies(of: Self.flagged, in: inv)
        #expect(copies.map(\.id) == [Self.flagged])
        let detail = try #require(DetailPresenter.make(copies: copies, managementAllowed: true))
        #expect(detail.actions.isEmpty)
        #expect(detail.findings.map(\.message) == ["downloads content and pipes it to a shell or interpreter"])
        #expect(!ResultsSections.copies(of: Self.partial, in: inv).isEmpty)
        #expect(ResultsSections.copies(of: Self.clean, in: inv).isEmpty)
        #expect(ResultsSections.copies(of: Self.official, in: inv).isEmpty)
    }

    @Test func action_needed_free_lists_the_finding() throws {
        let rows = ActionNeeded.rows(try inventory(), teamsMode: false, managementAllowed: true)
        let flagged = try #require(rows.first { $0.id == Self.flagged })
        #expect(flagged.button == .reviewFinding)
        #expect(flagged.why.tone == .bad)
        // Not fully checked, no finding: listed, but nothing waits (as for any tool).
        #expect(!rows.contains { $0.id == Self.partial || $0.id == Self.clean || $0.id == Self.official })
    }

    @Test func action_needed_teams_counts_attention_on_a_flagged_protected_item() throws {
        let inv = try inventory()
        let attention = [
            SyncAttentionItem(id: Self.flagged, kind: .plugin, name: "fetch-helper", state: .held, reason: "scan_rejected"),
            SyncAttentionItem(id: Self.clean, kind: .plugin, name: "calendar", state: .held, reason: "scan_rejected"),
        ]
        #expect(NeedsYou.count(attention, in: inv) == 1)
        let rows = ActionNeeded.rows(inv, teamsMode: true, managementAllowed: false, attention: attention)
        #expect(rows.map(\.id) == [Self.flagged])
    }

    @Test func report_lists_flagged_and_incomplete_only() throws {
        let html = ReportBuilder.html(inventory: try inventory(), generatedAt: Date(timeIntervalSince1970: 0),
                                      machineName: nil)
        #expect(html.contains("fetch-helper"))
        #expect(html.contains("downloads content and pipes it to a shell or interpreter"))
        #expect(html.contains("big-docs"))
        #expect(!html.contains("calendar"))
        #expect(!html.contains("claude-plugins-official"))
    }
}
