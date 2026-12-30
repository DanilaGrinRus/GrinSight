import AppKit

/// Locks the window when nobody has used it for a while (ADR-083).
@MainActor
final class IdleLock {
    private let model: AppModel
    /// Goes on while the computer sleeps: a sleep counts.
    private var last = ContinuousClock.now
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

    private var isOver: Bool {
        guard let limit else { return false }
        return ContinuousClock.now - last >= .seconds(limit * 60)
    }

    private func used() -> Bool {
        if isOver { return false }
        last = .now
        return true
    }

    private func look() async {
        guard let limit else { return last = .now }
        if isOver {
            last = .now
            return await model.lock(unused: limit)
        }
        // the pointer moved over this program, with no button pressed
        let place = NSEvent.mouseLocation
        if NSApplication.shared.isActive, place != pointer { last = .now }
        pointer = place
    }
}
