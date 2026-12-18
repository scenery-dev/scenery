import Foundation
import Testing
@testable import SceneryKit

private func mk(_ id: String, kind: ItemKind = .skill, actions: [RowAction], path: String = "/p/x") -> RowPresentation {
    var r = RowPresentation(
        id: id, ids: [id], name: id, kindLabel: "Skill", path: path, checkText: "", checkTone: .neutral, stateText: "",
        actions: actions, verdict: .none, moreActions: [.details] + actions)
    r.kind = kind
    return r
}

private func titles(_ e: [RowMenuEntry]) -> [String] { e.map { $0.action == .separator ? "-" : $0.title } }

struct RowMenuTests {
    @Test func freeManagedSkill() {
        let e = RowMenu.entries(for: [mk("a", actions: [.remove, .shareWithTeam])], teamsMode: false)
        #expect(titles(e) == ["Open", "Show in Finder", "-", "Remove"])
        #expect(e.last?.destructive == true && e.last?.enabled == true)
    }

    @Test func claudeCodePlugin() {
        let e = RowMenu.entries(for: [mk("p", kind: .plugin, actions: [])], teamsMode: false)
        let remove = e.last
        #expect(remove?.title == "Remove" && remove?.enabled == false)
        #expect(remove?.disabledReason == Copy.text(.detailNotRemovableClaudePlugin))
    }

    @Test func turnedOff() {
        let e = RowMenu.entries(for: [mk("s", actions: [.turnOn, .remove])], teamsMode: false)
        #expect(titles(e).contains("Turn on…"))
    }

    @Test func teamsHeld() {
        let e = RowMenu.entries(for: [mk("s", actions: [.chooseCopy, .openInPortal])], teamsMode: true)
        #expect(titles(e).contains("Choose a copy…"))
        #expect(titles(e).contains { $0.hasPrefix("Open in portal") })
        let removable = RowMenu.entries(for: [mk("s", actions: [.remove, .openInPortal])], teamsMode: true)
        #expect(removable.last?.title == "Remove…")
    }

    @Test func selectionOfThree() {
        let rows = [mk("a", actions: [.remove, .turnOn]), mk("b", actions: [.remove, .turnOn]),
                    mk("c", kind: .plugin, actions: [.turnOn])]
        let e = RowMenu.entries(for: rows, teamsMode: false)
        #expect(titles(e) == ["Open", "Show in Finder", "-", "Turn on…", "-", "Remove 2 tools"])
        let teams = RowMenu.entries(for: rows, teamsMode: true)
        #expect(teams.last?.title == "Remove 2 tools…")
        let none = RowMenu.entries(for: [mk("a", actions: []), mk("b", actions: [])], teamsMode: false)
        #expect(!titles(none).contains { $0.hasPrefix("Remove") })
    }

    @Test func deleteSkipsNonRemovable() {
        let plugin = mk("p", kind: .plugin, actions: [])
        let skill = mk("s", actions: [.remove])
        #expect(RowMenu.deleteKeyAction(for: [plugin], teamsMode: false) == nil)
        let d = RowMenu.deleteKeyAction(for: [skill, plugin], teamsMode: false)
        #expect(d?.ids == ["s"] && d?.count == 1)
    }
}
