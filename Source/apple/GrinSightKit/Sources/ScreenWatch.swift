/// The window of a phone and the screen. The system tells of the program and
/// of its scene one after the other, in an order of its own: only a real way
/// into the background shuts the window out, and only the first look at the
/// screen after it brings the network back. A window of the system over the
/// program does neither.
public struct ScreenWatch: Sendable {
    public enum Change: Equatable, Sendable { case nothing, left, returned }

    private var isAway = false

    public init() {}

    public mutating func wentToBackground() -> Change {
        guard !isAway else { return .nothing }
        isAway = true
        return .left
    }

    public mutating func becameActive() -> Change {
        guard isAway else { return .nothing }
        isAway = false
        return .returned
    }
}
