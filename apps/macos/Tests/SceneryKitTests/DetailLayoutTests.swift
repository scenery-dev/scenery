import AppKit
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

@MainActor
struct DetailFixTests {
    /// F2: the Why fact of a held page is the word the Action needed table shows for the same tool.
    @Test func heldWhyFactEqualsActionNeededWhy() throws {
        let held = ItemSync(state: .held, reason: "slug_collision", skillId: "sk-notes", own: false)
        func copy(_ client: String, _ path: String) -> InventoryItem {
            let b = makeItem(kind: .skill, client: client, name: "notes", state: .unmanaged)
            return InventoryItem(id: b.id, kind: .skill, client: client, name: "notes", path: path, contentHash: nil,
                                 state: .unmanaged, enabled: nil, marketplace: nil, protected: false,
                                 paidOnly: false, check: b.check, sync: held)
        }
        let items = [copy("claude-code", "~/.claude/skills/notes"), copy("shared", "~/.agents/skills/notes")]
        let page = try #require(DetailPresenter.make(copies: items, managementAllowed: false, teamsMode: true))
        let inventory = Inventory(schema: 1, runnerVersion: "", scannedAt: "", items: items)
        let rows = ActionNeeded.rows(inventory, teamsMode: true, managementAllowed: false)
        let why = try #require(rows.first { $0.name == "notes" }).why.word
        let fact = try #require(page.factGroups.flatMap(\.facts).first { $0.label == "Why" })
        #expect(why == "Copies differ")
        #expect(fact.value == why)
    }

    /// F7: a held tool with no hold line still says why, from the status table's word.
    @Test func heldWithoutALineStillHasAReason() throws {
        let held = ItemSync(state: .held, reason: nil, skillId: "sk", own: false)
        let b = makeItem(kind: .skill, client: "shared", name: "x", state: .unmanaged)
        let item = InventoryItem(id: b.id, kind: .skill, client: "shared", name: "x", path: "~/.agents/skills/x",
                                 contentHash: nil, state: .unmanaged, enabled: nil, marketplace: nil,
                                 protected: false, paidOnly: false, check: b.check, sync: held)
        let page = try #require(DetailPresenter.make(copies: [item], managementAllowed: false, teamsMode: true))
        #expect(page.heldReason?.isEmpty == false)
        #expect(page.headerActions.first { $0.role == .more }?.action == nil)
    }

    /// F6: every free path fact carries its own Show in Finder.
    @Test func freePathFactsCanBeRevealed() throws {
        let page = try #require(DetailPresenter.make(
            copies: [makeItem(client: "shared", name: "a", state: .managed)], managementAllowed: true))
        let path = try #require(page.factGroups.flatMap(\.facts).first { $0.mono })
        #expect(path.revealLabel == "Shared")
    }

    /// F3: the real fixture's scan date reaches the page through the model.
    @Test func scannedDateShowsFromTheRealFixture() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let file = "inventory-managed.json"
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file)))
        let m = AppModel(runner: ScriptedRunner([try Fixtures.inventory(file)]),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: nil, home: folder.url, presentations: steadyCoordinator())
        await m.start()
        m.showDetail("skill:shared:fetcher")
        let detail = try #require(m.detail)
        #expect(try #require(Fixtures.inventory(file).scannedDate) != nil as Date?)
        let scanned = detail.factGroups.flatMap(\.facts).first { $0.label == "Scanned" }
        #expect(scanned?.value == "Dec 2, 2026")
    }
}

/// F8: the facts column's label width fits every label of the page.
struct DetailFactsMetricTests {
    @Test func labelWidthFitsTheWidestLabel() {
        let font = NSFont.systemFont(ofSize: 13, weight: .regular)
        func width(_ s: String) -> CGFloat { (s as NSString).size(withAttributes: [.font: font]).width }
        for label in ["Claude Code", "Revoked by"] {
            let groups = [DetailFactGroup(title: "t", facts: [DetailFact(label: label, value: "x"),
                                                              DetailFact(label: "Path", value: "y")])]
            #expect(DetailFactsMetric.labelWidth(groups) >= width(label) + 12 - 1)
        }
        let long = [DetailFactGroup(title: "t", facts: [DetailFact(label: String(repeating: "W", count: 40), value: "x")])]
        #expect(DetailFactsMetric.labelWidth(long) == DetailFactsMetric.labelCap)
    }
}
