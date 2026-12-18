import Foundation
import Testing
@testable import SceneryKit

struct ToolColumnsTests {
    private func pairs(_ cols: [ColumnSpec]) -> [String] {
        cols.map { "\($0.id):" + ($0.width.map { String(Int($0)) } ?? "flex") }
    }

    @Test func freeAllTools() {
        #expect(pairs(ToolColumns.allTools(teamsMode: false, minimum: false, anyRemovedRow: false))
            == ["name:flex", "kind:130", "where:140", "status:150", "check:130", "actions:36"])
        #expect(pairs(ToolColumns.allTools(teamsMode: false, minimum: true, anyRemovedRow: false))
            == ["name:flex", "kind:104", "where:100", "status:118", "check:100", "actions:36"])
        #expect(pairs(ToolColumns.allTools(teamsMode: false, minimum: false, anyRemovedRow: true)).last == "actions:76")
        let cols = ToolColumns.allTools(teamsMode: false, minimum: false, anyRemovedRow: false)
        #expect(cols.first?.sortable == true && cols.last?.title == "" && cols.last?.sortable == false)
    }

    @Test func teamsAllTools() {
        #expect(pairs(ToolColumns.allTools(teamsMode: true, minimum: false, anyRemovedRow: false))
            == ["name:flex", "kind:140", "status:180", "actions:36"])
    }

    @Test func otherLists() {
        #expect(pairs(ToolColumns.actionNeeded(teamsMode: false)) == ["name:200", "kind:110", "why:flex", "actions:170"])
        #expect(pairs(ToolColumns.actionNeeded(teamsMode: true))
            == ["name:flex", "kind:96", "status:80", "why:170", "actions:144"])
        #expect(pairs(ToolColumns.archive()) == ["name:flex", "kind:130", "removed:160", "actions:112"])
        #expect(pairs(ToolColumns.catalog(minimum: false))
            == ["name:170", "kind:130", "description:flex", "check:120", "status:130", "actions:104"])
        #expect(pairs(ToolColumns.catalog(minimum: true))
            == ["name:150", "kind:104", "description:flex", "check:108", "status:120", "actions:104"])
    }

    /// Name keeps at least 160 pt in Action needed at the 900 pt minimum window (Teams: the flexible column; free: its
    /// fixed 200 pt, with 160 pt left for Why).
    @Test func actionNeededMinimumWidthFits() {
        let content: CGFloat = 900 - 210 - 16
        let teams = ToolColumns.actionNeeded(teamsMode: true)
        #expect(content - teams.compactMap(\.width).reduce(0, +) >= 160)
        let free = ToolColumns.actionNeeded(teamsMode: false)
        #expect((free.first?.width ?? 0) >= 160)
        #expect(content - free.compactMap(\.width).reduce(0, +) >= 160)
    }

    @Test func minimumWidthFits() {
        let content: CGFloat = 900 - 210 - 16
        for teams in [false, true] {
            for removed in [false, true] {
                let fixed = ToolColumns.allTools(teamsMode: teams, minimum: true, anyRemovedRow: removed)
                    .compactMap(\.width).reduce(0, +)
                #expect(content - fixed >= 160)
            }
        }
    }
}
