import Foundation
import Testing
@testable import SceneryKit

/// The toolbar bell and its popover: the badge, the up-to-5 rows, "Show all N" and the empty line.
@MainActor
struct ActionNeededBellTests {
    private func row(_ name: String, _ button: ActionNeededButton? = .chooseCopy) -> ActionNeededRow {
        ActionNeededRow(id: "skill:shared:\(name)", ids: ["skill:shared:\(name)"], name: name, kindLabel: "Skill",
                        button: button, why: StatusWord(word: "Copies differ", tone: .cue),
                        status: StatusWord(word: "Held", tone: .cue), check: CheckWord.make(.none))
    }

    private func rows(_ n: Int) -> [ActionNeededRow] { (0..<n).map { row("tool-\($0)") } }

    @Test func badgeIsTheCountAndHiddenAtZero() {
        #expect(ActionNeededBell(rows(0), teamsMode: false).badgeCount == nil)
        #expect(ActionNeededBell(rows(1), teamsMode: false).badgeCount == 1)
        #expect(ActionNeededBell(rows(7), teamsMode: true).badgeCount == 7)
    }

    @Test func atMostFiveRowsAndShowAllOnlyWhenMore() {
        for n in 1...5 {
            let bell = ActionNeededBell(rows(n), teamsMode: false)
            #expect(bell.rows.count == n && bell.showAllTitle == nil && bell.emptyLine == nil, "\(n)")
        }
        let six = ActionNeededBell(rows(6), teamsMode: false)
        #expect(six.rows.count == 5 && six.showAllTitle == "Show all 6" && six.emptyLine == nil)
        #expect(ActionNeededBell(rows(12), teamsMode: true).showAllTitle == "Show all 12", "N is the total, not 5")
    }

    @Test func nothingWaitingIsTheOneExistingLine() {
        let bell = ActionNeededBell([], teamsMode: false)
        #expect(bell.rows.isEmpty && bell.showAllTitle == nil)
        #expect(bell.emptyLine == Copy.text(.menuBarNothingNeedsYou) && bell.emptyLine == "No action needed")
    }

    @Test func rowsKeepTheirOwnButtonAndFollowThePagesNameOrder() {
        let list = [row("zeta", .openInPortal), row("Alpha", .compare), row("beta", nil), row("alpha-2", .reviewFinding)]
        let bell = ActionNeededBell(list, teamsMode: false)
        #expect(bell.rows.map(\.name) == ["Alpha", "alpha-2", "beta", "zeta"])
        #expect(bell.rows.map(\.button) == [.compare, .reviewFinding, nil, .openInPortal])
        #expect(bell.rows.map(\.row) == [list[1], list[3], list[2], list[0]], "the page's rows, untouched")
    }

    @Test func bellRowsAreThePagesFirstFiveInThePagesOrder() {
        let names = ["pear", "Apple", "fig", "apple-2", "kiwi", "date", "plum", "Banana", "10-ten", "9-nine"]
        let list = names.map { row($0) }
        let page = ActionNeeded.pageOrder(list)
        let bell = ActionNeededBell(list, teamsMode: true)
        #expect(bell.rows.map(\.row) == Array(page.prefix(5)))
        #expect(page.map(\.name) == ["9-nine", "10-ten", "Apple", "apple-2", "Banana", "date", "fig", "kiwi", "pear", "plum"])
    }

    @Test func buttonsThatOnlyOpenAPageWorkWhileBusy() {
        let open: [ActionNeededButton] = [.details, .reviewFinding, .openInPortal]
        let acts: [ActionNeededButton] = [.addToScenery, .chooseCopy, .compare]
        #expect(open.allSatisfy { $0.worksWhileBusy })
        #expect(acts.allSatisfy { !$0.worksWhileBusy })
    }

    @Test func dotOnlyInFreeMode() {
        #expect(ActionNeededBell(rows(2), teamsMode: false).rows.allSatisfy { $0.showsDot })
        #expect(ActionNeededBell(rows(2), teamsMode: true).rows.allSatisfy { !$0.showsDot })
    }

    @Test func accessibilityValue() {
        #expect(ActionNeededBell(rows(0), teamsMode: false).accessibilityValue == "No action needed")
        #expect(ActionNeededBell(rows(1), teamsMode: false).accessibilityValue == "1 waiting")
        #expect(ActionNeededBell(rows(3), teamsMode: false).accessibilityValue == "3 waiting")
        #expect(ActionNeededBell.label == "Action needed")
    }

    @Test func newStringsAvoidBannedWords() {
        for key in [CopyKey.bellLabel, .bellWaitingOne, .bellWaitingMany, .bellShowAll] {
            let text = Copy.text(key).lowercased()
            for banned in ["manage", "enable", "disable", "passed", "safe"] { #expect(!text.contains(banned), "\(key)") }
            #expect(!text.hasSuffix("."))
        }
    }

    @Test func modelBellCountIsTheOneCount() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(try TeamsMarks.snapshot())
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder), handover: h, presentations: steadyCoordinator())
        await m.start()
        #expect(m.needsYouCount == 2)
        #expect(m.actionNeededBell.badgeCount == m.needsYouCount)
        #expect(m.actionNeededBell.rows.map(\.id).sorted() == m.actionNeededRows.map(\.id).sorted())
        // Reaching the page from "Show all N" or the menu bar leaves no sidebar row highlighted.
        m.selectSidebar(.category(.needsYou))
        #expect(SidebarItems.item(for: m.sidebarTarget) == nil)
        #expect(m.toolbarActions.last == .actionNeededBell)
        // Fixed elsewhere: the bell follows.
        let done = tempFolder(); defer { cleanUp(done) }
        _ = try ScanStore(folder: done).save(try TeamsMarks.snapshot(dropping: ["db-admin", "notes"]))
        let n = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: done),
                         appState: AppStateStore(folder: done), handover: h, presentations: steadyCoordinator())
        await n.start()
        #expect(n.actionNeededBell.badgeCount == nil && n.actionNeededBell.emptyLine == "No action needed")
    }
}
