import Foundation
import Testing
@testable import SceneryKit

private let parked = "~/Library/Application Support/Scenery/disabled/quick-setup"

private func skill(state: ItemState, stored: String?) -> InventoryItem {
    let base = makeItem(client: "shared", name: "quick-setup", state: state)
    return InventoryItem(id: base.id, kind: .skill, client: "shared", name: "quick-setup",
                         path: "~/.agents/skills/quick-setup", contentHash: nil, state: state, enabled: nil,
                         marketplace: nil, protected: false, paidOnly: false, check: base.check, storedPath: stored)
}

/// A skill Scenery turned off lives in its data folder; Show in Finder must open that copy.
struct StoredPathRevealTests {
    @Test func decodes_stored_path_from_the_runner_fixture() throws {
        let inv = try Fixtures.inventory("inventory-disabled.json")
        let pdf = try #require(inv.items.first { $0.id == "skill:shared:pdf-tools" })
        #expect(pdf.storedPath == "~/Library/Application Support/Scenery/disabled/pdf-tools")
        #expect(pdf.path == "~/.agents/skills/pdf-tools")
        #expect(pdf.revealPath == pdf.storedPath)
        let plugin = try #require(inv.items.first { $0.id == "plugin:claude-code:acme-toolkit@acme" })
        #expect(plugin.storedPath == nil && plugin.revealPath == plugin.path)
    }

    @Test func turned_off_skill_reveals_the_stored_copy() throws {
        let page = try #require(DetailPresenter.make(
            copies: [skill(state: .disabled, stored: parked)], managementAllowed: true, scannedAt: nil))
        #expect(page.paths == [parked])
        let path = try #require(page.factGroups[0].facts.first { $0.label == "Path" })
        #expect(path.value == "~/.agents/skills/quick-setup", "the Path row still says where it goes back to")
        #expect(path.revealPath == parked)
        #expect(page.installedIn.first?.revealPath == parked)
        #expect(RowPresenter.make(skill(state: .disabled, stored: parked), managementAllowed: true).path == parked)
    }

    @Test func turned_on_skill_is_unchanged() throws {
        let page = try #require(DetailPresenter.make(
            copies: [skill(state: .managed, stored: nil)], managementAllowed: true, scannedAt: nil))
        #expect(page.paths == ["~/.agents/skills/quick-setup"])
        let path = try #require(page.factGroups[0].facts.first { $0.label == "Path" })
        #expect(path.revealPath == nil)
        #expect(RowPresenter.make(skill(state: .managed, stored: nil), managementAllowed: true).path
            == "~/.agents/skills/quick-setup")
    }
}
