import Foundation
import Testing
@testable import SceneryKit

private func teamsItem(_ name: String, _ state: SyncState, reason: String? = nil, kind: ItemKind = .skill,
                       client: String = "shared") -> InventoryItem {
    let b = makeItem(kind: kind, client: client, name: name, state: .managed)
    return InventoryItem(id: b.id, kind: b.kind, client: b.client, name: b.name, path: b.path, contentHash: nil,
                         state: b.state, enabled: nil, marketplace: nil, protected: false, paidOnly: false,
                         check: b.check, sync: ItemSync(state: state, reason: reason, skillId: "sk-\(name)", own: true))
}

/// The detail page's header: the kind and the state in a few words, the notes that explain the state or a
/// missing action, and each finding's severity and place in words.
struct DetailHeaderTests {
    @Test func free_mode_headline_is_a_few_words() {
        let on = makeItem(client: "shared", name: "a", state: .managed)
        let page = DetailPresenter.make(on, managementAllowed: true)
        #expect(page.headline == "On")
        #expect(page.subtitle == "Skill · On")
        #expect(page.notes.isEmpty)

        let off = makeItem(client: "shared", name: "b", state: .disabled)
        #expect(DetailPresenter.make(off, managementAllowed: true).headline == "Turned off earlier")

        let found = makeItem(name: "c", state: .unmanaged)
        let foundPage = DetailPresenter.make(found, managementAllowed: true)
        #expect(foundPage.headline == "Not added yet")
        // The explanation is a note beside the state, not a value in a form row.
        #expect(foundPage.notes == [Copy.text(.detailNoteNeedsChoice)])
    }

    @Test func a_failing_tool_says_so_under_its_name() {
        let bad = makeItem(client: "shared", name: "f", state: .managed, status: .findings, worst: .critical,
                           findings: [makeFinding("pipes a download to a shell")])
        let page = DetailPresenter.make(bad, managementAllowed: true)
        #expect(page.subtitle == "Skill · On · Failed the basic check")
        // No findings never reads as safe or clean.
        let ok = DetailPresenter.make(makeItem(client: "shared", name: "g", state: .managed), managementAllowed: true)
        for word in ["safe", "clean", "fine"] { #expect(!ok.subtitle.lowercased().contains(word)) }
    }

    @Test func the_mcp_lock_and_claude_codes_own_plugin_explain_themselves() {
        let mcp = DetailPresenter.make(makeItem(kind: .mcp, name: "gh"), managementAllowed: true)
        #expect(mcp.subtitle == "MCP server · Teams feature")
        #expect(mcp.notes == [Copy.text(.detailTeamsFeatureNote)])
        let plugin = makeItem(id: "plugin:claude-code:p@m", kind: .plugin, name: "p@m", enabled: true)
        // Free mode: Remove, and one sentence that Claude Code notices it after a restart.
        let page = DetailPresenter.make(plugin, managementAllowed: true)
        #expect(page.notes == [Copy.text(.detailClaudePluginRestart)])
        #expect(page.actions.contains(.remove))
        // Teams mode: Scenery did not install it, so no Remove, and the page says why.
        let teams = DetailPresenter.make(plugin, managementAllowed: false, teamsMode: true)
        #expect(teams.notes == [Copy.text(.detailNotRemovableClaudePlugin)])
        #expect(!teams.actions.contains(.remove))
    }

    @Test func teams_headline_is_the_reason_or_the_marks_word() {
        let synced = DetailPresenter.make(teamsItem("a", .synced), managementAllowed: false, teamsMode: true)
        #expect(synced.headline == "Online")
        let review = DetailPresenter.make(teamsItem("b", .inReview), managementAllowed: false, teamsMode: true)
        #expect(review.subtitle == "Skill · Waiting for IT review")
        let held = DetailPresenter.make(teamsItem("c", .held, reason: "secrets_detected"), managementAllowed: false,
                                        teamsMode: true)
        #expect(held.headline == "Contains a secret")
        let blocked = DetailPresenter.make(teamsItem("d", .blocked), managementAllowed: false, teamsMode: true)
        #expect(blocked.headline == "Blocked by your company")
        #expect(blocked.notes == ["It is not in your AI clients."])
    }

    @Test func findings_name_their_severity_and_place() {
        let critical = DetailPresenter.detailFindings(CheckResult(
            rulesetVersion: "1", status: .findings, worst: .critical,
            findings: [Finding(ruleId: "skill.x", severity: .critical, message: "m", location: "SKILL.md:5"),
                       Finding(ruleId: "skill.y", severity: .high, message: "n", location: ""),
                       Finding(ruleId: "skill.z", severity: .unknown, message: "o", location: "a.sh:2")],
            filesChecked: 1, filesSkipped: 0))
        #expect(critical.map(\.severityTitle) == ["Critical", "High", "Finding"])
        #expect(critical.map(\.whereLine) == ["SKILL.md:5 · skill.x", "skill.y", "a.sh:2 · skill.z"])
    }

    @Test func header_strings_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.detailHeadBlocked, "Blocked by your company"), (.detailHeadDuplicate, "Duplicate"),
            (.detailHeadNotAdded, "Not added yet"), (.detailHeadCopiesDiffer, "Copies differ"),
            (.detailSectionDetails, "Details"), (.detailMcpServers, "MCP servers"),
            (.detailShowInFinderFor, "Show the %@ copy in Finder"), (.catalogStateUpdate, "Update available"),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
    }
}
