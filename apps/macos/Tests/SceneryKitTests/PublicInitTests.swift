import Foundation
import SceneryKit  // deliberately not @testable: only public API is visible here
import Testing

/// The app module builds these types for previews and tests, so every model
/// struct needs a public initializer.
struct PublicInitTests {
    @Test func model_structs_can_be_built_from_outside_the_module() {
        let check = CheckResult(
            rulesetVersion: "1", status: .findings, worst: .high,
            findings: [Finding(ruleId: "r", severity: .high, message: "m", location: "SKILL.md:1")],
            filesChecked: 1, filesSkipped: 0)
        let item = InventoryItem(
            id: "skill:claude-code:a", kind: .skill, client: "claude-code", name: "a", path: "~/a",
            contentHash: nil, state: .unmanaged, enabled: nil, marketplace: nil, protected: false,
            paidOnly: false, check: check)
        let inventory = Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-02T14:02:00Z", items: [item])
        #expect(inventory.items.count == 1)
        #expect(inventory.scannedDate != nil)
        let report = LocalReport(
            schema: 1, command: "manage", presence: .none,
            results: [LocalItemResult(id: "a", result: .managed, message: "", candidates: [])], setAside: nil)
        #expect(report.results.first?.result == .managed)
    }
}
