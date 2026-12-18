import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct TurnCoalescerTests {
    private func nextTurn() async {
        await withCheckedContinuation { c in DispatchQueue.main.async { c.resume() } }
    }

    @Test func many_requests_in_one_turn_run_once_in_the_next() async {
        var runs = 0
        let c = TurnCoalescer { runs += 1 }
        c.request(); c.request(); c.request()
        #expect(runs == 0, "never inside the turn that asked")
        await nextTurn()
        #expect(runs == 1)
        c.request()
        await nextTurn()
        #expect(runs == 2, "a later turn runs again")
    }

    /// Not dropped as "already pending": it runs, in a later turn than the one that made it.
    @Test func a_request_made_by_the_work_is_not_dropped() async {
        var runs = 0
        var again: TurnCoalescer?
        let c = TurnCoalescer { runs += 1; if runs == 1 { again?.request() } }
        again = c
        c.request()
        await nextTurn()
        await nextTurn()
        #expect(runs == 2)
    }
}
