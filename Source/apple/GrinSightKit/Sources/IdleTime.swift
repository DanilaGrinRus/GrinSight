/// How long nobody has used the window, and whether it is time to lock it
/// (ADR-083). The clock goes on while the computer sleeps: a sleep counts.
public struct IdleTime: Sendable {
    private var last: ContinuousClock.Instant

    public init(now: ContinuousClock.Instant) { last = now }

    /// `minutes` nil: there is nothing to lock.
    public func isOver(_ minutes: Int?, now: ContinuousClock.Instant) -> Bool {
        guard let minutes, minutes > 0 else { return false }
        return now - last >= .seconds(minutes * 60)
    }

    /// Somebody pressed something. `false`: too late, the press must not reach
    /// the window, and the time is not started anew.
    public mutating func used(_ minutes: Int?, now: ContinuousClock.Instant) -> Bool {
        if isOver(minutes, now: now) { return false }
        last = now
        return true
    }

    public mutating func restart(now: ContinuousClock.Instant) { last = now }
}
