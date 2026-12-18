import Foundation
import Testing
@testable import SceneryKit

/// Action needed per the portal's ruling: only what waits on this person, Why typed, the button is the fix itself.
struct ActionNeededRulingTests {
    /// `inventory-teams.json` plus one skill in every sync state (what the snapshot renderer's teams-marks does).
    private func teamsMarksInventory() throws -> Inventory {
        var object = try JSONSerialization.jsonObject(with: Fixtures.data("inventory-teams.json")) as? [String: Any] ?? [:]
        var items = object["items"] as? [[String: Any]] ?? []
        guard let template = items.first(where: { $0["id"] as? String == "skill:shared:mine" }) else {
            throw CocoaError(.fileReadCorruptFile)
        }
        func skill(_ name: String, _ state: String, reason: String? = nil, itemState: String = "managed") -> [String: Any] {
            var copy = template
            copy["id"] = "skill:shared:\(name)"
            copy["name"] = name
            copy["path"] = "~/.agents/skills/\(name)"
            copy["state"] = itemState
            var sync: [String: Any] = ["state": state, "own": state == "synced", "skill_id": "sk-\(name)"]
            if let reason { sync["reason"] = reason }
            copy["sync"] = sync
            return copy
        }
        items += [skill("release-notes", "not_sent", itemState: "unmanaged"),
                  skill("db-admin", "failed", reason: "scan_rejected"),
                  skill("fetcher", "rejected"),
                  skill("old-deploy", "blocked", reason: "revoked")]
        object["items"] = items
        return try RunnerJSON.decoder().decode(Inventory.self, from: JSONSerialization.data(withJSONObject: object))
    }

    private func freeRows() throws -> [ActionNeededRow] {
        ActionNeeded.rows(try ToolStatusTests.freeNeeded(), teamsMode: false, managementAllowed: true)
    }

    private func teamsRows() throws -> [ActionNeededRow] {
        ActionNeeded.rows(try teamsMarksInventory(), teamsMode: true, managementAllowed: false)
    }

    @Test func freeNeeded() throws {
        let rows = try freeRows()
        #expect(rows.map(\.name) == ["fetcher", "notes"])
        #expect(rows.map(\.button) == [.reviewFinding, .chooseCopy])
        #expect(rows.count == 2)
        #expect(rows[0].why.word.hasPrefix("Critical finding: ") && rows[0].why.tone == .bad)
        #expect(rows[1].why == StatusWord(word: "Copies differ", tone: .cue))
        #expect(!rows.contains { $0.name == "pdf-tools" })
    }

    @Test func teamsMarks() throws {
        let rows = try teamsRows()
        #expect(Set(rows.map(\.name)) == ["db-admin", "notes"])
        #expect(rows.count == 2)
        for gone in ["fetcher", "old-deploy", "parked"] { #expect(!rows.contains { $0.name == gone }) }
        let byName = Dictionary(uniqueKeysWithValues: rows.map { ($0.name, $0) })
        #expect(byName["db-admin"]?.why == StatusWord(word: "Refused by the check", tone: .cue))
        // A hold with no fix on this Mac: its page in the portal is the way on (Details only without a portal page).
        #expect(byName["db-admin"]?.button == .openInPortal)
        #expect(byName["notes"]?.why == StatusWord(word: "Copies differ", tone: .cue))
        #expect(byName["notes"]?.button == .chooseCopy)
    }

    @Test func whyMatchesButton() throws {
        for row in try freeRows() + teamsRows() where row.button == .chooseCopy {
            #expect(row.why.word == "Copies differ", "\(row.name)")
        }
        // A found, not-yet-added skill says so, with the button that adds it.
        let found = makeItem(id: "skill:claude-code:fresh", name: "fresh", state: .unmanaged)
        let inv = Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-14T10:00:00Z", items: [found])
        let row = ActionNeeded.rows(inv, teamsMode: false, managementAllowed: true).first
        #expect(row?.button == .addToScenery && row?.why == StatusWord(word: "Not added", tone: .cue))
        #expect(ActionNeededButton.addToScenery.title == "Add to Scenery\u{2026}")
        #expect(ActionNeededButton.reviewFinding.title == "Review finding")
    }

    @Test func noTrailingPeriods() throws {
        for row in try freeRows() + teamsRows() {
            #expect(!row.why.word.hasSuffix("."), "\(row.name)")
        }
        for button in [ActionNeededButton.details, .addToScenery, .chooseCopy, .compare, .reviewFinding, .openInPortal] {
            #expect(!button.title.hasSuffix("."))
        }
    }

    /// Delete on Action needed removes only a selected row that offers Remove, and does nothing for one that does not.
    @MainActor
    @Test func deleteOnlyRemovesWhatCanBeRemoved() async throws {
        // Free: fetcher (added, failing) can be removed.
        let folder = tempFolder(); defer { cleanUp(folder) }
        let free = AppModel(runner: try FakeRunnerClient(inventory: "inventory-managed.json"),
                            scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                            presentations: steadyCoordinator())
        await free.start()
        await free.scan()
        free.selectSidebar(.category(.needsYou))
        let fetcher = try #require(free.actionNeededRows.first { $0.name == "fetcher" })
        #expect(free.menuEntries(for: [fetcher.id]).contains { $0.action == .row(.remove) && $0.enabled })
        free.selection = [fetcher.id]
        #expect(await free.removeSelected())

        // Teams: a Held tool offers no Remove, so Delete does nothing (the caller beeps).
        let teamsFolder = tempFolder(); defer { cleanUp(teamsFolder) }
        _ = try ScanStore(folder: teamsFolder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let handover = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let teams = AppModel(runner: try FakeRunnerClient(inventory: "inventory-teams.json"),
                             scans: ScanStore(folder: teamsFolder), appState: AppStateStore(folder: teamsFolder),
                             handover: handover, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                             home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await teams.start()
        teams.selectSidebar(.category(.needsYou))
        let notes = try #require(teams.actionNeededRows.first { $0.name == "notes" })
        #expect(!teams.menuEntries(for: [notes.id]).contains { $0.action == .row(.remove) && $0.enabled })
        teams.selection = [notes.id]
        #expect(await teams.removeSelected() == false)
        #expect(teams.selection == [notes.id], "nothing was removed")
    }

    /// Teams: one cue Why per hold reason, no periods.
    @Test func teamsWhyPerReason() {
        let table: [(String?, String)] = [
            ("slug_collision", "Copies differ"), ("duplicate_slug", "Same name as another skill"),
            ("secrets_detected", "Contains a secret"), ("contains_symlink", "Links to a file elsewhere"),
            ("pack_refused", "Links to a file elsewhere"), ("suspicious", "Flagged by the check"),
            ("suspicious_content", "Flagged by the check"), ("unreadable", "Can't be read"),
            ("scan_rejected", "Refused by the check"), ("other", "Held by Scenery"), (nil, "Held by Scenery"),
        ]
        for (reason, word) in table {
            #expect(ActionNeeded.teamsWhy(ItemSync(state: .held, reason: reason, own: false))
                    == StatusWord(word: word, tone: .cue), "\(reason ?? "nil")")
        }
    }

    /// Review finding opens the tool's page and asks it to scroll to the basic check.
    @MainActor
    @Test func reviewFindingScrollsToTheCheck() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fake = try FakeRunnerClient(inventory: "inventory-managed.json")
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        let row = try #require(m.actionNeededRows.first { $0.button == .reviewFinding })
        await m.performActionNeeded(row)
        #expect(m.detailItemID == row.ids.first && m.detailScrollsToCheck)
        m.closeDetail()
        #expect(!m.detailScrollsToCheck)
    }
}
