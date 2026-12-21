import Foundation
import Testing
@testable import SceneryKit

struct RunnerRecoveryTests {
    private let t0 = Date(timeIntervalSince1970: 1_000_000)
    private func at(_ s: TimeInterval) -> Date { t0.addingTimeInterval(s) }

    @Test func runningNeverStartsAndNeverShowsBanner() {
        var r = RunnerRecovery()
        #expect(r.observe(now: t0, running: true, eligible: true) == .none)
        #expect(r.phase == .running)
        #expect(!r.bannerVisible(running: true, eligible: true))
        #expect(r.nextCheck(now: t0) == 30)
    }

    @Test func downStartsAfterFiveSecondsAndHidesBannerMeanwhile() {
        var r = RunnerRecovery()
        #expect(r.observe(now: t0, running: false, eligible: true) == .none)
        #expect(r.phase == .starting(attempt: 1))
        #expect(!r.bannerVisible(running: false, eligible: true))
        #expect(r.nextCheck(now: t0) == 5)
        #expect(r.observe(now: at(4), running: false, eligible: true) == .none)
        #expect(r.observe(now: at(5), running: false, eligible: true) == .start(attempt: 1))
        // No second start while one is in flight.
        #expect(r.observe(now: at(6), running: false, eligible: true) == .none)
    }

    @Test func threeAttemptsThenGivesUpAndShowsBanner() {
        var r = RunnerRecovery()
        _ = r.observe(now: t0, running: false, eligible: true)
        #expect(r.observe(now: at(5), running: false, eligible: true) == .start(attempt: 1))
        r.attemptFinished(now: at(6), running: false)
        #expect(r.phase == .starting(attempt: 2))
        #expect(r.nextCheck(now: at(6)) == 30)
        #expect(r.observe(now: at(35), running: false, eligible: true) == .none)
        #expect(r.observe(now: at(36), running: false, eligible: true) == .start(attempt: 2))
        r.attemptFinished(now: at(37), running: false)
        #expect(r.nextCheck(now: at(37)) == 120)
        #expect(!r.bannerVisible(running: false, eligible: true))
        #expect(r.observe(now: at(156), running: false, eligible: true) == .none)
        #expect(r.observe(now: at(157), running: false, eligible: true) == .start(attempt: 3))
        r.attemptFinished(now: at(158), running: false)
        #expect(r.phase == .gaveUp)
        #expect(r.bannerVisible(running: false, eligible: true))
        // Never again, however long it stays down.
        #expect(r.observe(now: at(100_000), running: false, eligible: true) == .none)
        #expect(r.nextCheck(now: at(100_000)) == 30)
    }

    @Test func runningAgainResetsTheCycle() {
        var r = RunnerRecovery()
        _ = r.observe(now: t0, running: false, eligible: true)
        _ = r.observe(now: at(5), running: false, eligible: true)
        r.attemptFinished(now: at(6), running: true)
        #expect(r.phase == .running)
        #expect(!r.bannerVisible(running: false, eligible: true) || r.phase == .gaveUp)
        _ = r.observe(now: at(7), running: false, eligible: true)
        #expect(r.phase == .starting(attempt: 1))
    }

    @Test func notEligibleNeverStartsAndShowsBannerAtOnce() {
        var r = RunnerRecovery()
        #expect(r.observe(now: t0, running: false, eligible: false) == .none)
        #expect(r.observe(now: at(1000), running: false, eligible: false) == .none)
        #expect(r.phase == .running)
        #expect(r.bannerVisible(running: false, eligible: false))
    }

    @Test func aRefusedStartGivesUpAtOnce() {
        var r = RunnerRecovery()
        _ = r.observe(now: t0, running: false, eligible: true)
        #expect(r.observe(now: at(5), running: false, eligible: true) == .start(attempt: 1))
        r.attemptFinished(now: at(6), running: false, retryable: false)
        #expect(r.phase == .gaveUp)
    }

    @Test func userActionStartsANewCycle() {
        var r = RunnerRecovery()
        _ = r.observe(now: t0, running: false, eligible: true)
        _ = r.observe(now: at(5), running: false, eligible: true)
        r.attemptFinished(now: at(6), running: false, retryable: false)
        r.reset()
        #expect(r.phase == .running)
        #expect(r.observe(now: at(10), running: false, eligible: true) == .none)
        #expect(r.phase == .starting(attempt: 1))
    }
}

struct RunnerCheckGateTests {
    private let t0 = Date(timeIntervalSince1970: 5_000_000)

    @Test func oneAtATimeButAHungCheckNeverBlocksForever() {
        var g = RunnerCheckGate()
        let a = g.begin(now: t0)
        #expect(a != nil)
        #expect(g.begin(now: t0.addingTimeInterval(10)) == nil)
        // The first never returns: after the limit a new one starts, and the old one's end is ignored.
        let b = g.begin(now: t0.addingTimeInterval(61))
        #expect(b != nil && b != a)
        #expect(g.end(a!) == false)
        #expect(g.end(b!) == true)
        #expect(g.begin(now: t0.addingTimeInterval(62)) != nil)
    }
}
