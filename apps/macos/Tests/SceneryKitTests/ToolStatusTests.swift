import Foundation
import Testing
@testable import SceneryKit

/// The typed Status word of a row, in free mode and in Teams mode, and the tools All tools lists.
struct ToolStatusTests {
    private func word(_ w: String, _ tone: StatusTone) -> StatusWord { StatusWord(word: w, tone: tone) }

    // MARK: Free

    private func free(_ item: InventoryItem, notAdded: Bool = false, differ: Bool = false,
                      removed: Bool = false) -> StatusWord {
        ToolStatus.free(item, notAddedYet: notAdded, copiesDiffer: differ, removedPendingUndo: removed)
    }

    @Test func freeRemovedWinsOverEverything() {
        let item = makeItem(kind: .mcp, state: .disabled)
        #expect(free(item, notAdded: true, differ: true, removed: true) == word("Removed", .idle))
    }

    @Test func freeMcpIsListedOnly() {
        #expect(free(makeItem(kind: .mcp, name: "github")) == word("Listed only", .idle))
        // Before "turned off": an MCP server is never run by free.
        #expect(free(makeItem(kind: .mcp, state: .disabled)) == word("Listed only", .idle))
    }

    @Test func freeTurnedOffEarlier() {
        #expect(free(makeItem(state: .disabled)) == word("Turned off", .idle))
    }

    @Test func freePluginSwitchedOffInAnyClient() {
        #expect(free(makeItem(kind: .plugin, client: "claude-code", enabled: false)) == word("Turned off", .idle))
        #expect(free(makeItem(kind: .plugin, client: "codex", enabled: false)) == word("Turned off", .idle))
        #expect(free(makeItem(kind: .plugin, client: "claude-code", enabled: true)) == word("Installed", .ok))
    }

    @Test func freeHeldWhenNotAddedAndCopiesDiffer() {
        #expect(free(makeItem(state: .unmanaged), notAdded: true, differ: true) == word("Held", .cue))
    }

    @Test func freeNotAdded() {
        #expect(free(makeItem(state: .unmanaged), notAdded: true) == word("Not added", .cue))
    }

    @Test func freeInstalled() {
        #expect(free(makeItem(state: .managed)) == word("Installed", .ok))
        #expect(free(makeItem(kind: .plugin, client: "claude-code")) == word("Installed", .ok))
        #expect(free(makeItem(state: .unmanaged, isProtected: true)) == word("Installed", .ok))
        // Unmanaged but not something Scenery can add (copies agree with a managed one): nothing to say.
        #expect(free(makeItem(state: .unmanaged)) == word("Installed", .ok))
    }

    // MARK: Teams

    private func teams(_ state: SyncState, reason: String? = nil, item: InventoryItem = makeItem(),
                       removed: Bool = false) -> StatusWord {
        ToolStatus.teams(ItemSync(state: state, reason: reason, own: false), item: item, removedPendingUndo: removed)
    }

    @Test func teamsSyncedAndApprovedAreInstalled() {
        #expect(teams(.synced) == word("Installed", .ok))
        #expect(teams(.approved) == word("Installed", .ok))
    }

    @Test func teamsTrackedIsLocal() { #expect(teams(.tracked) == word("Local", .idle)) }
    @Test func teamsNotSentIsSyncing() { #expect(teams(.notSent) == word("Syncing", .busy)) }
    @Test func teamsInReviewWaitsForIT() { #expect(teams(.inReview) == word("Waiting for IT", .busy)) }

    @Test func teamsHeldForAnyReason() {
        for reason in [nil, "slug_collision", "secrets_detected", "suspicious", "whatever"] {
            #expect(teams(.held, reason: reason) == word("Held", .cue), "\(reason ?? "nil")")
        }
    }

    @Test func teamsFailedByTheCheckIsHeld() {
        #expect(teams(.failed, reason: "scan_rejected") == word("Held", .cue))
        #expect(teams(.failed, reason: "secrets_detected") == word("Held", .cue))
    }

    @Test func teamsFailedForAnyOtherReasonIsSyncing() {
        #expect(teams(.failed, reason: "network") == word("Syncing", .busy))
        #expect(teams(.failed) == word("Syncing", .busy))
    }

    @Test func teamsRejectedBlockedTurnedOff() {
        #expect(teams(.rejected) == word("Rejected", .bad))
        #expect(teams(.blocked, reason: "revoked") == word("Revoked", .bad))
        #expect(teams(.turnedOff) == word("Turned off", .idle))
    }

    @Test func teamsSceneryPluginSwitchedOffInClaudeCode() {
        let off = makeItem(kind: .plugin, client: "shared", enabled: false)
        #expect(teams(.synced, item: off) == word("Turned off", .idle))
        // Not Scenery's plugin: the user's choice, the sync state speaks.
        let theirs = makeItem(kind: .plugin, client: "claude-code", enabled: false)
        #expect(teams(.synced, item: theirs) == word("Installed", .ok))
    }

    @Test func teamsUnknownOrMissingIsEmpty() {
        #expect(teams(.unknown) == StatusWord(word: "", tone: .none))
        #expect(ToolStatus.teams(nil, item: makeItem(), removedPendingUndo: false) == StatusWord(word: "", tone: .none))
    }

    @Test func teamsRemovedWins() {
        #expect(teams(.synced, removed: true) == word("Removed", .idle))
    }

    // MARK: Where

    @Test func whereText() {
        let shared = makeItem(client: "shared", name: "a")
        let claude = makeItem(client: "claude-code", name: "a")
        #expect(ToolStatus.whereText(copies: [shared]) == "Shared")
        #expect(ToolStatus.whereText(copies: [claude]) == "Claude Code")
        #expect(ToolStatus.whereText(copies: [shared, claude]) == "2 places")
    }

    // MARK: Which tools are listed

    /// `inventory-managed.json` as the snapshot renderer's free-needed scenario changes it: the two notes copies
    /// differ and neither is added, pdf-tools was turned off earlier.
    static func freeNeeded() throws -> Inventory {
        var object = try JSONSerialization.jsonObject(with: Fixtures.data("inventory-managed.json")) as? [String: Any] ?? [:]
        var items = object["items"] as? [[String: Any]] ?? []
        for i in items.indices {
            if items[i]["id"] as? String == "skill:shared:notes" {
                items[i]["state"] = "unmanaged"
                var copy = items[i]
                copy["id"] = "skill:claude-code:notes"
                copy["client"] = "claude-code"
                copy["content_hash"] = "other"
                items.append(copy)
            }
            if items[i]["id"] as? String == "skill:shared:pdf-tools" { items[i]["state"] = "disabled" }
        }
        object["items"] = items
        return try RunnerJSON.decoder().decode(Inventory.self, from: JSONSerialization.data(withJSONObject: object))
    }

    @Test func freeMarksListsSix() throws {
        let inv = try Self.freeNeeded()
        let rows = ResultsSections.rows(inv, category: .all, managementAllowed: true)
        #expect(Set(rows.map(\.name)) == ["fetcher", "notes", "pdf-tools", "acme-toolkit", "user-off", "github"])
        #expect(rows.count == 6)
        // The protected official plugin (github@claude-plugins-official) is not listed; the github MCP server is.
        #expect(rows.filter { $0.name == "github" }.map(\.kindLabel) == ["MCP server"])
        let counts = ResultsSections.displayCounts(inv, managementAllowed: true)
        #expect(counts.skills == 3 && counts.mcpServers == 1 && counts.plugins == 2)
        #expect(ResultsSections.categoryCounts(inv, managementAllowed: true)[.all] == 6)
        let status = Dictionary(uniqueKeysWithValues: rows.map { ($0.name, $0.status) })
        #expect(status["fetcher"] == word("Installed", .ok))
        #expect(status["notes"] == word("Held", .cue))
        #expect(status["pdf-tools"] == word("Turned off", .idle))
        #expect(status["acme-toolkit"] == word("Installed", .ok))
        #expect(status["user-off"] == word("Turned off", .idle))
        #expect(status["github"] == word("Listed only", .idle))
        #expect(rows.first { $0.name == "notes" }?.whereText == "2 places")
        #expect(rows.first { $0.name == "fetcher" }?.whereText == "Shared")
    }

    @Test func freeNotesNotAddedWhenCopiesAgree() throws {
        var inv = try Self.freeNeeded()
        // Both copies the same content, neither added: found since the last Refresh.
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.map { i in
                            guard i.name == "notes" else { return i }
                            return InventoryItem(id: i.id, kind: i.kind, client: i.client, name: i.name, path: i.path,
                                                 contentHash: "same", state: .unmanaged, enabled: i.enabled,
                                                 marketplace: i.marketplace, protected: false, paidOnly: false,
                                                 check: i.check)
                        })
        let rows = ResultsSections.rows(inv, category: .all, managementAllowed: true)
        #expect(rows.first { $0.name == "notes" }?.status == word("Not added", .cue))
    }

    @Test func freeCheckColumnUsesTheCheckWords() throws {
        let inv = try Self.freeNeeded()
        let rows = ResultsSections.rows(inv, category: .all, managementAllowed: true)
        #expect(rows.first { $0.name == "fetcher" }?.check == CheckWord.make(rows.first { $0.name == "fetcher" }!.verdict))
        #expect(rows.first { $0.name == "fetcher" }?.check.word != "No findings")
        #expect(rows.first { $0.name == "pdf-tools" }?.check == word("No findings", .none))
    }

    /// `inventory-teams.json` plus a blocked skill (IT revoked it) and a plugin Scenery installed, off in Claude Code.
    private func teamsInventory() throws -> Inventory {
        var object = try JSONSerialization.jsonObject(with: Fixtures.data("inventory-teams.json")) as? [String: Any] ?? [:]
        var items = object["items"] as? [[String: Any]] ?? []
        guard let template = items.first(where: { $0["id"] as? String == "skill:shared:mine" }) else {
            throw CocoaError(.fileReadCorruptFile)
        }
        var blocked = template
        blocked["id"] = "skill:shared:old-deploy"
        blocked["name"] = "old-deploy"
        blocked["sync"] = ["state": "blocked", "own": false, "reason": "revoked"]
        items.append(blocked)
        object["items"] = items
        return try RunnerJSON.decoder().decode(Inventory.self, from: JSONSerialization.data(withJSONObject: object))
    }

    @Test func teamsListsRevokedAndTurnedOff() throws {
        let inv = try teamsInventory()
        let rows = ResultsSections.rows(inv, category: .all, managementAllowed: false, teamsMode: true)
        let status = Dictionary(uniqueKeysWithValues: rows.map { ($0.name, $0.status) })
        #expect(status["old-deploy"] == word("Revoked", .bad))
        #expect(status["parked"] == word("Turned off", .idle))
        #expect(status["mine"] == word("Installed", .ok))
        #expect(status["linked"] == word("Local", .idle))
        #expect(status["notes"] == word("Held", .cue))
        #expect(ResultsSections.categoryCounts(inv, teamsMode: true)[.all] == rows.count)
    }
}
