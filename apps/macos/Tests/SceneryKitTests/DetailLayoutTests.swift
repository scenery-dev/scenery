import Foundation
import Testing
@testable import SceneryKit

private func finding() -> Finding {
    Finding(ruleId: "skill.download_and_execute", severity: .critical,
            message: "Downloads content and pipes it to a shell or interpreter", location: "SKILL.md:5",
            remediation: "remove the command that downloads and runs a script")
}

private func item(_ name: String, client: String = "shared", kind: ItemKind = .skill, state: ItemState = .managed,
                  path: String? = nil, flagged: Bool = false, sync: ItemSync? = nil) -> InventoryItem {
    let base = makeItem(kind: kind, client: client, name: name, state: state,
                        status: flagged ? .findings : .noKnownIndicators, worst: flagged ? .critical : nil,
                        findings: flagged ? [finding()] : [])
    return InventoryItem(id: base.id, kind: base.kind, client: base.client, name: base.name,
                         path: path ?? "~/.agents/skills/\(name)", contentHash: nil, state: base.state,
                         enabled: base.enabled, marketplace: nil, protected: false, paidOnly: false,
                         check: base.check, sync: sync)
}

private func scanDate() -> Date {
    Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 2, hour: 12))!
}

private func titles(_ actions: [DetailAction]) -> [String] { actions.map(\.title) }

/// The detail page's meta row, header actions, facts and sections.
struct DetailLayoutTests {
    @Test func freeFlaggedManaged() throws {
        let page = try #require(DetailPresenter.make(
            copies: [item("fetcher", flagged: true)], managementAllowed: true, scannedAt: scanDate()))
        #expect(page.meta.map(\.word) == ["Skill", "Installed", "Critical"])
        #expect(page.meta.first?.tone == StatusTone.none)
        #expect(titles(page.headerActions) == ["Show in Finder", "Remove"])
        #expect(page.headerActions.map(\.role) == [.secondary, .secondary])
        #expect(!titles(page.headerActions).contains("Share with your team"))
        let groups = page.factGroups
        #expect(groups.map(\.title) == ["This Mac", "Scenery"])
        #expect(groups[0].facts.map(\.label) == ["Where", "Path", "Scanned"])
        #expect(groups[0].facts.map(\.value) == ["Shared", "~/.agents/skills/fetcher", "Dec 2, 2026"])
        #expect(groups[0].facts.map(\.mono) == [false, true, false])
        #expect(groups[1].facts.map(\.label) == ["Status", "Original", "Check"])
        #expect(groups[1].facts.map(\.value) == ["Installed", "Backed up", "Critical"])
        #expect(groups[1].facts[0].status?.tone == .ok)
        #expect(groups[1].facts[2].status?.tone == .bad)
        #expect(page.checkNote == "The basic check looks for dangerous commands and data sent off this Mac. It can miss things. After you fix the file, Refresh checks it again.")
        #expect(page.findings.count == 1)
    }

    @Test func freeMcp() throws {
        let page = try #require(DetailPresenter.make(
            copies: [item("github", client: "claude-code", kind: .mcp, state: .unmanaged)], managementAllowed: true))
        #expect(titles(page.headerActions) == ["Show in Finder"])
        let scenery = try #require(page.factGroups.first { $0.title == "Scenery" })
        #expect(scenery.facts.first { $0.label == "Status" }?.value == "Listed only")
        #expect(page.meta.map(\.word).prefix(2) == ["MCP server", "Listed only"])
    }

    @Test func freeVariants() throws {
        let notAdded = try #require(DetailPresenter.make(
            copies: [item("a", client: "claude-code", state: .unmanaged)], managementAllowed: true))
        #expect(titles(notAdded.headerActions) == ["Show in Finder", "Add to Scenery\u{2026}"])
        #expect(notAdded.headerActions.last?.role == .primary)
        let off = try #require(DetailPresenter.make(copies: [item("b", state: .disabled)], managementAllowed: true))
        #expect(titles(off.headerActions) == ["Show in Finder", "Remove", "Turn on\u{2026}"])
        // Claude Code installed this plugin itself: no Remove, and the page says why in a fact.
        let plugin = makeItem(id: "plugin:claude-code:p@m", kind: .plugin, name: "p@m", enabled: true,
                              removable: false)
        let page = try #require(DetailPresenter.make(copies: [plugin], managementAllowed: true))
        #expect(!titles(page.headerActions).contains("Remove"))
        let remove = page.factGroups.flatMap(\.facts).first { $0.label == "Remove" }
        #expect(remove?.value == Copy.text(.detailNotRemovableClaudePlugin))
    }

    @Test func freeCopiesDifferListsEachPath() throws {
        let a = item("notes", client: "claude-code", state: .unmanaged, path: "~/.claude/skills/notes")
        let b = InventoryItem(id: "skill:shared:notes", kind: .skill, client: "shared", name: "notes",
                              path: "~/.agents/skills/notes", contentHash: "x", state: .managed, enabled: nil,
                              marketplace: nil, protected: false, paidOnly: false, check: a.check)
        let c = InventoryItem(id: a.id, kind: .skill, client: "claude-code", name: "notes", path: a.path,
                              contentHash: "y", state: .unmanaged, enabled: nil, marketplace: nil,
                              protected: false, paidOnly: false, check: a.check)
        let page = try #require(DetailPresenter.make(copies: [b, c], managementAllowed: true))
        #expect(page.headerActions.last?.title == "Choose a copy\u{2026}")
        let paths = page.factGroups[0].facts.filter(\.mono).map(\.value)
        #expect(paths == ["~/.claude/skills/notes", "~/.agents/skills/notes"])
    }

    private func heldPair() -> [InventoryItem] {
        let held = ItemSync(state: .held, reason: "slug_collision", skillId: "sk-notes", own: false)
        return [item("notes", client: "claude-code", state: .unmanaged, path: "~/.claude/skills/notes", sync: held),
                item("notes", client: "shared", state: .unmanaged, path: "~/.agents/skills/notes", sync: held)]
    }

    @Test func teamsHeld() throws {
        let page = try #require(DetailPresenter.make(copies: heldPair(), managementAllowed: false, teamsMode: true))
        #expect(page.headerActions.map(\.role) == [.link, .more, .primary])
        #expect(page.headerActions.first?.title == "Open in portal")
        #expect(page.headerActions.last?.title == "Choose a copy\u{2026}")
        #expect(page.moreEntries.map(\.title) == ["Compare\u{2026}"])
        #expect(page.meta.map(\.word) == ["Skill", "Held"])
        #expect(page.heldReason == Copy.text(.detailHeldCopiesDiffer))
        #expect(page.copiesTable.count == 2)
        let all = page.factGroups.flatMap(\.facts)
        #expect(!all.contains { $0.label == "Last changed" })
    }

    @Test func teamsRevoked() throws {
        let blocked = ItemSync(state: .blocked, reason: "revoked", skillId: "sk-old", own: false)
        let page = try #require(DetailPresenter.make(
            copies: [item("old-deploy", sync: blocked)], managementAllowed: false, teamsMode: true))
        #expect(page.meta.map(\.word) == ["Skill", "Revoked"])
        #expect(page.revokedLine == "Your company revoked this skill. It was removed from your AI clients.")
        #expect(titles(page.headerActions) == ["Open in portal"])
        #expect(page.copiesTable.isEmpty)
        #expect(!page.factGroups.contains { $0.title == "Installed in" })
        #expect(page.findings.isEmpty && page.checkNote == nil)
        #expect(page.heldReason == nil)
    }

    @Test func teamsOthersKeepRemoveInTheMenuAndNoBannedWords() throws {
        let synced = ItemSync(state: .synced, reason: nil, skillId: "sk-n", own: true)
        let page = try #require(DetailPresenter.make(
            copies: [item("mine", sync: synced)], managementAllowed: false, teamsMode: true))
        #expect(page.headerActions.map(\.role) == [.link, .more])
        #expect(page.moreEntries.map(\.title) == ["Remove\u{2026}"])
        #expect(page.moreEntries.first?.destructive == true)
    }
}
