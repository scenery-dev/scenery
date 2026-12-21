import Foundation

/// The decisions for a runner that is not running: when to ask launchd to start it, how often, and when the
/// "not running" banner may show. Pure and clock-injected (every call takes `now`); it starts nothing and sets
/// no timer. `AppModel.runnerCheck(now:)` feeds it and does the one thin side effect (`scenery daemon restart`).
///
/// - running: nothing to do (also the start of every cycle).
/// - starting(n): attempt n is waiting for its time or is in flight. The banner stays hidden.
/// - gaveUp: three attempts failed (or a start cannot work here). The banner shows. No more attempts until a
///   new app launch (a fresh value) or an explicit user action (`reset()`).
///
/// Eligible means the user turned the runner on and a start can work: Teams mode, signed in, a pkg or per-user
/// agent. A Mac that is not eligible never gets an attempt and shows the banner at once.
public struct RunnerRecovery: Equatable {
    public enum Phase: Equatable {
        case running
        case starting(attempt: Int)
        case gaveUp
    }

    public enum Action: Equatable {
        case none
        /// Ask launchd to start the runner now (attempt n of `maxAttempts`).
        case start(attempt: Int)
    }

    /// Wait before attempt 1, 2, 3 (each counted from the previous attempt's end, attempt 1 from first noticing).
    public static let delays: [TimeInterval] = [5, 30, 120]
    public static var maxAttempts: Int { delays.count }
    /// How often the window re-reads the runner while nothing is wrong. Never faster.
    public static let pollInterval: TimeInterval = 30

    public private(set) var phase: Phase = .running
    private var dueAt: Date?
    private var inFlight = false

    public init() {}

    /// The runner was read. Returns the start to make now, if one is due.
    public mutating func observe(now: Date, running: Bool, eligible: Bool) -> Action {
        if running {
            reset()
            return .none
        }
        guard eligible else { return .none }
        switch phase {
        case .running:
            phase = .starting(attempt: 1)
            dueAt = now.addingTimeInterval(Self.delays[0])
            return .none
        case .starting(let n):
            guard !inFlight, let due = dueAt, now >= due else { return .none }
            inFlight = true
            return .start(attempt: n)
        case .gaveUp:
            return .none
        }
    }

    /// The start that `observe` returned has ended. `retryable` is false when a start cannot work (not installed,
    /// a Homebrew service): no more attempts.
    public mutating func attemptFinished(now: Date, running: Bool, retryable: Bool = true) {
        guard case .starting(let n) = phase, inFlight else { return }
        inFlight = false
        if running {
            reset()
            return
        }
        if !retryable || n >= Self.maxAttempts {
            phase = .gaveUp
            dueAt = nil
        } else {
            phase = .starting(attempt: n + 1)
            dueAt = now.addingTimeInterval(Self.delays[n])
        }
    }

    /// An explicit user action (Restart, Refresh): a new cycle.
    public mutating func reset() {
        phase = .running
        dueAt = nil
        inFlight = false
    }

    /// The banner shows when the runner is not running and no attempt is under way: the agent is not on, or
    /// every attempt failed.
    public func bannerVisible(running: Bool, eligible: Bool) -> Bool {
        guard !running else { return false }
        return !eligible || phase == .gaveUp
    }

    /// Seconds until the next read is needed: the next attempt's time while attempts are pending, otherwise the
    /// slow poll.
    public func nextCheck(now: Date) -> TimeInterval {
        if case .starting = phase, let due = dueAt, !inFlight { return max(1, due.timeIntervalSince(now)) }
        return Self.pollInterval
    }
}

/// Lets one runner check run at a time, but never lets a check that hung (its read never returned) block every
/// later one: after `stuckAfter` seconds a new check may begin and the old one is forgotten.
public struct RunnerCheckGate: Equatable {
    public static let stuckAfter: TimeInterval = 60
    private var since: Date?
    public private(set) var generation = 0

    public init() {}

    /// Returns the check's id when it may run, nil when another is still running.
    public mutating func begin(now: Date) -> Int? {
        if let since, now.timeIntervalSince(since) < Self.stuckAfter { return nil }
        since = now
        generation += 1
        return generation
    }

    /// True when `id` is still the current check (it was not replaced); clears the gate then.
    public mutating func end(_ id: Int) -> Bool {
        guard id == generation else { return false }
        since = nil
        return true
    }
}
