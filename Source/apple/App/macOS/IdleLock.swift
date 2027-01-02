import AppKit
import GrinSightKit

/// Locks the window when nobody has used it for a while (ADR-083).
@MainActor
final class IdleLock {
    private let model: AppModel
    private var idle = IdleTime(now: .now)
    /// The same for the money alone (ADR-098), whatever the window does.
    private var money = IdleTime(now: .now)
    private var moneyTried = ContinuousClock.Instant.now
    private static let moneyMinutes = 5
    private var pointer = NSEvent.mouseLocation
    private var monitor: Any?
    private var clock: Task<Void, Never>?

    init(model: AppModel) { self.model = model }

    func start() {
        guard monitor == nil else { return }
        let presses: NSEvent.EventTypeMask = [
            .keyDown, .flagsChanged, .leftMouseDown, .rightMouseDown, .otherMouseDown,
            .leftMouseDragged, .scrollWheel, .magnify, .swipe,
        ]
        monitor = NSEvent.addLocalMonitorForEvents(matching: presses) { [weak self] event in
            // a press that comes too late does not reach the window
            let inTime = MainActor.assumeIsolated { self?.used() ?? true }
            return inTime ? event : nil
        }
        clock = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(500))
                guard let self else { return }
                await self.look()
            }
        }
    }

    /// The time after which the open wallet is locked; `nil`: there is nothing to lock.
    private var limit: Int? {
        guard model.phase == .open, let minutes = model.session?.idleLock, minutes > 0 else { return nil }
        return minutes
    }

    private func used() -> Bool {
        let inTime = idle.used(limit, now: .now)
        if inTime { money.restart(now: .now) }
        return inTime
    }

    private func lookAtMoney() async {
        guard model.phase == .open, let session = model.session, session.locksMoney, !session.moneyLocked else {
            money.restart(now: .now)
            if model.moneyOwed, due() { await model.lockOwedMoney() }
            return
        }
        if money.isOver(Self.moneyMinutes, now: .now), due() { await session.lockMoney(byHand: false) }
    }

    /// One that was refused, for a payment under way, is tried again in a while.
    private func due() -> Bool {
        guard ContinuousClock.now - moneyTried >= .seconds(30) else { return false }
        moneyTried = .now
        return true
    }

    private func look() async {
        await lookAtMoney()
        // the pointer moved over this program, with no button pressed
        let place = NSEvent.mouseLocation
        let moved = NSApplication.shared.isActive && place != pointer
        pointer = place
        if moved { money.restart(now: .now) }
        guard let limit else { return idle.restart(now: .now) }
        if idle.isOver(limit, now: .now) {
            idle.restart(now: .now)
            return await model.lock(unused: limit)
        }
        if moved { idle.restart(now: .now) }
    }
}
