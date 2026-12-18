import Foundation
@testable import SceneryKit

/// `inventory-teams.json` plus one skill in every sync state (what the snapshot renderer's teams-marks does), as a
/// saved-scan snapshot (the raw JSON is what `ScanStore` reads back at launch).
enum TeamsMarks {
    static func snapshot(dropping names: Set<String> = []) throws -> InventorySnapshot {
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
        object["items"] = items.filter { !names.contains($0["name"] as? String ?? "") }
        let raw = try JSONSerialization.data(withJSONObject: object)
        return InventorySnapshot(inventory: try RunnerJSON.decoder().decode(Inventory.self, from: raw), raw: raw)
    }
}
