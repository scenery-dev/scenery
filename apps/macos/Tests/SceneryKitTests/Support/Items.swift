import Foundation
@testable import SceneryKit

/// Builds an item through the public initializers.
func makeItem(
    id: String? = nil, kind: ItemKind = .skill, client: String = "claude-code", name: String = "thing",
    state: ItemState = .unmanaged, enabled: Bool? = nil, isProtected: Bool = false, paidOnly: Bool = false,
    status: CheckStatus = .noKnownIndicators, worst: Severity? = nil, findings: [Finding] = [],
    hash: String? = nil, removable: Bool? = nil
) -> InventoryItem {
    InventoryItem(
        id: id ?? "\(kind.rawValue):\(client):\(name)", kind: kind, client: client, name: name,
        path: "~/x/\(name)", contentHash: hash, state: state, enabled: enabled, marketplace: nil,
        protected: isProtected, paidOnly: paidOnly,
        check: CheckResult(
            rulesetVersion: "1", status: status, worst: worst, findings: findings,
            filesChecked: 1, filesSkipped: 0),
        // A Claude Code plugin the runner would remove, unless the test says otherwise.
        removable: removable ?? (kind == .plugin && client == "claude-code" && !isProtected ? true : nil))
}

func makeFinding(_ message: String, severity: Severity = .critical) -> Finding {
    Finding(ruleId: "r", severity: severity, message: message, location: "SKILL.md:1")
}

func tempFolder() -> AppFolder {
    AppFolder(url: FileManager.default.temporaryDirectory
        .appendingPathComponent("scenery-tests-\(UUID().uuidString)")
        .appendingPathComponent("dev.scenery.mac"))
}

func cleanUp(_ folder: AppFolder) {
    try? FileManager.default.removeItem(at: folder.url.deletingLastPathComponent())
}
