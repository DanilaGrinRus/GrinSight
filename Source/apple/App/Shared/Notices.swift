import GrinSightKit
import Observation
import SwiftUI
import UserNotifications

/// What came while this wallet is open, in memory only. A lock forgets it.
struct Notice: Identifiable, Equatable {
    enum Place: Equatable { case home, contact(String), groups, requests, board, connection }

    let id: Int
    let at: Date
    let who: String
    let text: String
    let place: Place
    /// Something waits for a yes or a no: it is shown even with notices off.
    let decides: Bool
    var unread = true
}

@MainActor
@Observable
final class Notices {
    private(set) var list: [Notice] = []
    /// The last one that was not looked at yet, over the page.
    private(set) var shown: Notice?

    @ObservationIgnored private var serial = 0
    @ObservationIgnored private var system = false
    /// What was there at the last look; `nil` before the first one, which
    /// calls for nobody.
    @ObservationIgnored private var before: Seen?

    /// Everything a notice comes from, as one look at the wallet has it.
    struct Seen: Equatable {
        var decisions: Set<String> = []
        var requests: Set<String> = []
        var unread: [String: UInt64] = [:]
        var groups: [String: Int] = [:]
        var received: Set<String> = []
        var replies: UInt64 = 0
        var offline: Bool?
        /// How many payments are hidden: shown again, old ones are no news.
        var hidden: UInt64 = 0
    }

    var unread: Int { list.filter(\.unread).count }

    func look(_ session: Session) {
        var now = Seen()
        now.decisions = Set(session.approvals.map(\.id) + session.history.needs.filter { $0.code == "confirm" }.map { "need:" + $0.id })
        now.requests = Set(session.requests.incoming.map(\.id) + session.requests.introductions.map(\.id))
        now.unread = session.unread
        for group in session.groups.groups { now.groups[group.id] = session.groups.unread(group) }
        // received is what stands in a block, not a reply that was only sent
        now.received = Set(session.history.payments.filter { $0.incoming && $0.contact != nil && ($0.block ?? $0.byBlock) != nil }.map(\.id))
        now.hidden = session.history.hidden
        now.replies = session.boardUnseen
        now.offline = session.peersConnected.map { $0 == 0 }
        defer { before = now }
        let muted = session.muted
        system = session.systemNotices
        if let before {
            for approval in session.approvals where !before.decisions.contains(approval.id) {
                add(session.contact(approval.from)?.name.text ?? "", L("A payment waits for you: accept or decline it"), .home, decides: true, muted)
            }
            for need in session.history.needs where need.code == "confirm" && !before.decisions.contains("need:" + need.id) {
                add(need.name ?? "", L("waiting for you to confirm"), .home, decides: true, muted)
            }
            for asked in session.requests.incoming where !before.requests.contains(asked.id) {
                add(L("{} (unverified)", asked.name.text), L("Chat request"), .requests, decides: false, muted)
            }
            for asked in session.requests.introductions where !before.requests.contains(asked.id) {
                add(L("{} (unverified)", asked.name), L("Contact card"), .home, decides: false, muted)
            }
            for (key, count) in now.unread where count > (before.unread[key] ?? 0) {
                if let contact = session.contact(key) { add(contact.name.text, L("New message"), .contact(key), decides: false, muted) }
            }
            for group in session.groups.groups where (now.groups[group.id] ?? 0) > (before.groups[group.id] ?? 0) {
                add(group.name.text, L("New group message"), .groups, decides: false, muted)
            }
            for payment in session.history.payments where now.hidden >= before.hidden && now.received.contains(payment.id) && !before.received.contains(payment.id) {
                add(payment.name ?? "", L("You received {} GRIN", payment.amountText), .contact(payment.contact ?? ""), decides: false, muted)
            }
            if now.replies > before.replies { add(L("Board"), L("New replies on the board"), .board, decides: false, muted) }
            if let offline = now.offline, let was = before.offline, offline != was {
                add(L("Connection"), offline ? L("Peer connection lost") : L("Peer connection restored"), .connection, decides: false, muted)
            }
        }
        // what was decided or read elsewhere calls for nobody any more
        for index in list.indices where list[index].unread {
            let gone: Bool
            switch list[index].place {
            case .contact(let key): gone = (now.unread[key] ?? 0) == 0 && list[index].text == L("New message")
            case .home: gone = list[index].decides && now.decisions.isEmpty
            case .groups: gone = now.groups.values.allSatisfy { $0 == 0 }
            case .requests: gone = now.requests.isEmpty
            case .board: gone = now.replies == 0
            case .connection: gone = false
            }
            if gone { list[index].unread = false }
        }
        if let shown, list.first(where: { $0.id == shown.id })?.unread != true { self.shown = nil }
    }

    private func add(_ who: String, _ text: String, _ place: Notice.Place, decides: Bool, _ muted: Bool) {
        serial += 1
        let calls = decides || !muted
        let notice = Notice(id: serial, at: Date(), who: who, text: text, place: place, decides: decides, unread: calls)
        list.insert(notice, at: 0)
        if list.count > 300 { list.removeLast(list.count - 300) }
        guard calls else { return }
        shown = notice
        if system { SystemNotices.tell(decides: decides) }
    }

    func open(_ notice: Notice, _ session: Session) {
        read(notice)
        switch notice.place {
        case .home: session.show(.home)
        case .contact(let key):
            session.chosenContact = key
            session.show(.people)
        case .groups: session.sheet = .groups
        case .requests: session.sheet = .requests
        case .board: session.show(.board)
        case .connection: session.show(.connection)
        }
    }

    func read(_ notice: Notice) {
        for index in list.indices where list[index].id == notice.id { list[index].unread = false }
        if shown?.id == notice.id { shown = nil }
    }

    func readAll() {
        for index in list.indices { list[index].unread = false }
        shown = nil
    }

    func forget() {
        list = []
        shown = nil
        before = nil
        if system { SystemNotices.clear() }
    }
}

/// Notices of the system, only for a window that is not in front. On until the
/// owner turns them off; the system asks for its own permission at the first
/// one. The lock screen shows them, so they name no sum, no person and no message.
@MainActor
enum SystemNotices {
    private static let one = "GrinSight.notice"

    /// `false`: the system does not allow it.
    static func ask() async -> Bool {
        (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])) ?? false
    }

    private static var told = Date.distantPast
    /// A payment came while the money is locked and waits for the password.
    static var paymentWaits = false
    /// What waits for an answer is told of by the wallet again at every round.
    private static var heard: [String] = []

    /// The wallet says it by itself, behind a locked window as well.
    static func hear(_ note: HostNote) {
        guard case .event(let source, let event) = note, source == "events", let kind = event["kind"].string, ["message", "needs_approval", "reply_held", "waits_for_password"].contains(kind) else { return }
        if kind == "waits_for_password" { paymentWaits = true }
        if let id = event["id"].filled {
            if heard.contains(id) { return }
            heard.append(id)
            if heard.count > 256 { heard.removeFirst() }
        }
        tell(decides: kind != "message")
    }

    static func tell(decides: Bool) {
        // the page that hears of the same thing a moment later does not repeat it
        guard !Platform.isInFront, Date().timeIntervalSince(told) > 10 else { return }
        told = Date()
        Task { if await ask() { show(decides: decides) } }
    }

    private static func show(decides: Bool) {
        let content = UNMutableNotificationContent()
        content.title = "GrinSight"
        content.body = decides ? L("Something in the wallet waits for you") : L("There is news in the wallet")
        content.sound = .default
        // one place: a later notice takes the place of the one before
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: one, content: content, trigger: nil)) { _ in }
    }

    static func clear() {
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [one])
    }
}

/// The last notice, over the page, until it is opened or put away.
struct NoticeBar: View {
    @Environment(Session.self) private var session

    var body: some View {
        if let notice = session.notices.shown {
            HStack(spacing: 12) {
                Image(systemName: notice.decides ? "exclamationmark.bubble" : "bell").foregroundStyle(notice.decides ? Paint.warn : Paint.accent).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    if !notice.who.isEmpty { Text(notice.who).fontWeight(.semibold).lineLimit(1) }
                    Text(notice.text).lineLimit(2)
                }
                Spacer()
                Button(L("Open")) { session.notices.open(notice, session) }
                Button(L("Close")) { session.notices.read(notice) }
            }
            .padding(12)
            .background(Paint.card)
        }
    }
}

struct NoticesView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Panel(title: L("Notification history")) {
            if session.notices.list.isEmpty { Hint(L("Nothing came yet.")) }
            ForEach(session.notices.list) { notice in
                Button {
                    dismiss()
                    session.notices.open(notice, session)
                } label: {
                    HStack(alignment: .firstTextBaseline) {
                        VStack(alignment: .leading, spacing: 2) {
                            if !notice.who.isEmpty { Text(notice.who).fontWeight(notice.unread ? .bold : .regular).lineLimit(1) }
                            Text(notice.text).foregroundStyle(Paint.muted)
                        }
                        Spacer()
                        Text(Words.date(notice.at, time: true)).font(.caption).foregroundStyle(Paint.muted)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityElement(children: .combine)
            }
        }
        .onDisappear { session.notices.readAll() }
    }
}
