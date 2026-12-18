import Foundation
import Testing
@testable import SceneryKit

/// What shows above a table: one system notice and one action result at most, in a fixed priority, and a notice
/// that loses its slot shows when the winner clears.
struct NoticePresenterTests {
    private func slots(_ results: [ActionResult: Int] = [:], page: NoticePage = .toolList,
                       system: Set<SystemNotice> = []) -> NoticeSlots {
        NoticePresenter.slots(page: page, facts: NoticeFacts(system: system, results: results))
    }

    @Test func nothing_showing_shows_nothing() {
        #expect(slots().count == 0)
    }

    @Test func system_priority_is_error_then_sign_in_then_runner_then_sync_then_launch() {
        var all = Set(SystemNotice.allCases)
        var order: [SystemNotice] = []
        while let top = slots(system: all).system {
            order.append(top)
            all.remove(top)
        }
        #expect(order == [.error, .signIn, .runner, .sync, .launch])
    }

    @Test func the_newest_action_result_wins() {
        let results: [ActionResult: Int] = [.actionSummary: 3, .useCopy: 5, .removed: 4, .syncUnavailable: 0,
                                            .adoptionReport: 2]
        #expect(slots(results).action == .useCopy)
        #expect(slots([.actionSummary: 9, .useCopy: 5]).action == .actionSummary)
        #expect(slots([.removed: 4, .syncUnavailable: 0]).action == .removed, "an event beats a standing condition")
    }

    @Test func a_page_note_shows_only_when_nothing_else_does() {
        #expect(slots([.pageNote: 0], page: .archive).action == .pageNote)
        #expect(slots([.pageNote: 99, .addedBack: 1], page: .archive).action == .addedBack)
    }

    @Test func two_blocks_at_most_whatever_is_showing() {
        let everything = NoticeFacts(system: Set(SystemNotice.allCases),
                                     results: Dictionary(uniqueKeysWithValues: ActionResult.allCases.enumerated().map { ($1, $0) }))
        for page in [NoticePage.toolList, .actionNeeded, .archive, .catalog] {
            let result = NoticePresenter.slots(page: page, facts: everything)
            #expect(result.count == 2, "\(page)")
            #expect(result.system == .error, "\(page)")
        }
    }

    @Test func a_page_shows_only_its_own_results() {
        let all: [ActionResult: Int] = Dictionary(uniqueKeysWithValues: ActionResult.allCases.enumerated().map { ($1, $0 + 1) })
        // Highest stamp is the page note (lowest priority), then adoption: the tool list takes the newest of its own.
        #expect(slots(all, page: .toolList).action == .adoptionReport)
        #expect(slots(all, page: .actionNeeded).action == .removed)
        #expect(slots(all, page: .archive).action == .addedBack)
        #expect(slots(all, page: .catalog).action == .actionSummary)
        #expect(slots([.syncUnavailable: 1, .adoptionReport: 2], page: .actionNeeded).action == nil)
    }

    /// A notice that lost is still in the facts: it shows when the winner clears.
    @Test func the_loser_shows_when_the_winner_clears() {
        var facts = NoticeFacts(system: [.signIn, .runner, .launch], results: [.removed: 2, .useCopy: 1, .syncUnavailable: 0])
        #expect(NoticePresenter.slots(page: .toolList, facts: facts) == NoticeSlots(system: .signIn, action: .removed))
        facts.system.remove(.signIn)
        facts.results[.removed] = nil
        #expect(NoticePresenter.slots(page: .toolList, facts: facts) == NoticeSlots(system: .runner, action: .useCopy))
        facts.system.remove(.runner)
        facts.results[.useCopy] = nil
        #expect(NoticePresenter.slots(page: .toolList, facts: facts) == NoticeSlots(system: .launch, action: .syncUnavailable))
        facts.system.remove(.launch)
        facts.results[.syncUnavailable] = nil
        #expect(NoticePresenter.slots(page: .toolList, facts: facts).count == 0)
    }
}

/// The model's side: what counts as showing, which one is newest, and that Dismiss clears only the notice it is on.
@MainActor
struct NoticeModelTests {
    private func model(_ folder: AppFolder) async throws -> AppModel {
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return m
    }

    @Test func the_newest_result_takes_the_slot_and_the_older_one_waits() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder)
        #expect(m.noticeSlots(page: .archive).count == 0)
        m.actionMessage = "The runner said no."
        #expect(m.noticeSlots(page: .archive).action == .actionSummary)
        m.addBackNotice = "Added 3 back. They are in All tools again."
        #expect(m.noticeSlots(page: .archive).action == .addedBack, "the newest wins")
        // Dismiss on it clears only it: the older notice was not lost.
        m.dismissNotice(.addedBack)
        #expect(m.addBackNotice == nil && m.actionMessage != nil)
        #expect(m.noticeSlots(page: .archive).action == .actionSummary)
        m.dismissNotice(.actionSummary)
        #expect(m.noticeSlots(page: .archive).count == 0)
    }

    @Test func a_new_message_after_an_older_notice_is_the_newest_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder)
        m.actionMessage = "first"
        m.addBackNotice = "second"
        m.actionMessage = "third"
        #expect(m.noticeSlots(page: .archive).action == .actionSummary)
    }

    @Test func one_system_notice_at_a_time_and_the_next_shows_when_it_clears() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder)
        m.launchNotice = "Scenery could not read something at launch."
        #expect(m.noticeSlots(page: .toolList).system == .launch)
        m.error = .launchFailed("boom")
        #expect(m.noticeSlots(page: .toolList).system == .error, "an error outranks the launch notice")
        m.error = nil
        #expect(m.noticeSlots(page: .toolList).system == .launch)
        m.dismissLaunchNotice()
        #expect(m.noticeSlots(page: .toolList).count == 0)
    }

    @Test func a_page_note_never_pushes_out_a_result() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder)
        #expect(m.noticeSlots(page: .archive, pageNote: true).action == .pageNote)
        m.addBackNotice = "Added 1 back."
        #expect(m.noticeSlots(page: .archive, pageNote: true).action == .addedBack)
        m.dismissNotice(.addedBack)
        #expect(m.noticeSlots(page: .archive, pageNote: true).action == .pageNote)
    }
}
