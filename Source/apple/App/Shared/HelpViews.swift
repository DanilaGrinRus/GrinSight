import GrinSightKit
import SwiftUI

/// Help as questions: a short answer, and a button that leads to the place it
/// speaks of.
struct HelpView: View {
    enum Go { case connection, send, receive, card, mail, people, payments, board, exchange, till, payouts, settings }

    private struct Topic: Identifiable {
        let id: Int
        let title: String
        let answer: String
        let action: String
        let go: Go
    }

    @Environment(Session.self) private var session
    @State private var open: Int? = 0

    private var topics: [Topic] { Self.all(session).filter { Platform.hasExchange || $0.go != .exchange } }

    private static func all(_ session: Session) -> [Topic] {
        [
            Topic(id: 0, title: L("Is my wallet ready?"),
                  answer: L("The word at the top of the main screen says it. “Everything works”: the wallet has checked the chain to the newest block. “There are problems”: press it to see what to do. While the chain is still being checked, wait: the balance can still change, and sending opens at the newest block. Sync details shows every stage and what the wallet is waiting for."),
                  action: L("Sync details"), go: .connection),
            Topic(id: 1, title: L("How do I send GRIN?"),
                  answer: L("Press Send, pick a contact or paste a grin1 address, enter the amount and check the fee. A payment to a contact or to a grin1 address is delivered by itself. With By hand you get a text (Slatepack) to pass on yourself; the reply you get back finishes the payment."),
                  action: L("Send"), go: .send),
            Topic(id: 2, title: L("How do I receive GRIN?"),
                  answer: L("Press Receive to show your grin1 address and its QR code, or to ask for a set amount. A payment to your address over Tor waits for you under “Waiting for you”: look at it and accept it. The sender's wallet waits about 40 seconds, so keep yours open. Payments from verified contacts over Nostr can be accepted by themselves. A payment that comes as a text is pasted into Receive."),
                  action: L("Receive"), go: .receive),
            Topic(id: 3, title: L("Where is my address?"),
                  answer: L("My contact card holds your grin1 address, your public Nostr key and their QR codes. Give them to whoever pays you: they are not secret."),
                  action: L("My contact card"), go: .card),
            Topic(id: 4, title: L("How are payments delivered?"),
                  answer: L("The wallet chooses the way by itself: to a contact usually over Nostr, to a grin1 address over Tor. Over Tor the recipient's wallet must be open; over Nostr a payment waits for the recipient for up to 7 days. To choose yourself, open “Another way of delivery” in Send. By hand makes the payment a text you pass on yourself."),
                  action: L("Network: Tor and Nostr"), go: .connection),
            Topic(id: 5, title: L("What is GlauxMail?"),
                  answer: L("GlauxMail: exchange invitations to connect over I2P or directly."),
                  action: "GlauxMail", go: .mail),
            Topic(id: 6, title: L("Contacts and chat"),
                  answer: L("The contact list keeps the people you pay. Open a contact to write to them or to start a payment from the conversation. Compare the check phrase with the person once, by a call or face to face: then you know the contact is really theirs."),
                  action: L("Contact list"), go: .people),
            Topic(id: 7, title: L("Where are my payments?"),
                  answer: L("Open All payments and select a row to see its amount and status. Technical details shows the kernel ID when the wallet knows it. Waiting for you shows payments to accept or confirm."),
                  action: L("All payments"), go: .payments),
            Topic(id: 8, title: Platform.hasExchange ? L("Board and exchange") : L("Board"),
                  answer: Platform.hasExchange ? L("Open the board or exchange from the main screen. Each listing has its own keys. You choose when to share your contact details.")
                      : L("Open the board from the main screen. Each listing has its own keys. You choose when to share your contact details."),
                  action: Platform.hasExchange ? L("Board and exchange") : L("Board"), go: .board),
            Topic(id: 9, title: L("Exchange via OrkoSwap"),
                  answer: L("OrkoSwap holds your funds while you trade. This is not an atomic swap. Use “Look at the market” without signing in. “Register” shows the address to open in Tor Browser. Confirm your email and enable 2FA there, then sign in here to trade, deposit or withdraw."),
                  action: "OrkoSwap", go: .exchange),
            Topic(id: 10, title: L("Point of sale"),
                  answer: L("The point of sale is for sellers. Turn it on in Settings → Payments → For sellers. Enter the sum and show the buyer the screen with the QR code. The buyer pays from a Grin wallet with Tor and sends exactly that sum: this is how the point of sale tells orders apart. When the payment arrives, press Accept: the buyer's wallet waits about 40 seconds. Hand over the goods once the order says “Paid”, which appears only after confirmations on the chain. To avoid pressing every time, turn on “Accept without pressing…”. It needs your password and has to be turned on again after every sign-in."),
                  action: session.pages.contains(.till) ? L("Open the point of sale") : L("Settings"), go: .till),
            Topic(id: 11, title: L("For miners"),
                  answer: L("GrinSight does not mine and does not start miners. This section receives what a mining pool pays you. Turn it on in Settings → Payments → For miners. “Pools” shows the settings of 2Miners, Grinium, lepool and G2Pool, “Programs” tells what to mine with, “Income” estimates what is left after electricity. A pool waits less than a minute for an answer: turn on “Accept payouts by themselves” and keep the wallet open. It needs your password and has to be turned on again after every sign-in. Only one can be on at a time: miner payouts or the point of sale. Do not run miners on the computer with your wallet."),
                  action: session.pages.contains(.payouts) ? L("Open miner payouts") : L("Settings"), go: .payouts),
            Topic(id: 12, title: L("Chat works, but contact payments are unavailable"),
                  answer: L("Check the shared payment relay and permission for payments without Tor."),
                  action: L("Nostr relays"), go: .connection),
            Topic(id: 13, title: L("Connection is taking a while"),
                  answer: L("Open Connection to try Tor bridges. Open Details to see what synchronisation is waiting for."),
                  action: L("Sync details"), go: .connection),
            Topic(id: 14, title: L("Settings and safety"),
                  answer: L("Settings holds appearance, security, payments, recovery and updates. Keep the recovery words offline: they are the only way back to the money. The wallet asks for some of them before your first payment comes in, and for all of them when you restore it."),
                  action: L("Settings"), go: .settings),
        ]
    }

    var body: some View {
        Panel(title: L("Help")) {
            ForEach(topics) { topic in
                DisclosureGroup(isExpanded: Binding(get: { open == topic.id }, set: { open = $0 ? topic.id : nil })) {
                    VStack(alignment: .leading, spacing: 10) {
                        Text(topic.answer).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        Button(L("Show") + ": " + topic.action) { show(topic.go) }
                    }
                    .padding(.vertical, 8)
                } label: { Text(topic.title).fontWeight(.semibold) }
            }
            Divider()
            Button(L("What the line can do")) { session.sheet = .commands }
        }
    }

    private func show(_ go: Go) {
        switch go {
        case .connection: session.show(.connection)
        case .send: session.sheet = .send(Session.SendStart())
        case .receive: session.sheet = .receive
        case .card: session.sheet = .meet
        case .mail: session.sheet = .mail(nil)
        case .people: session.show(.people)
        case .payments: session.show(.payments)
        case .board: session.show(.board)
        case .exchange: session.show(.exchange)
        case .till: session.show(session.pages.contains(.till) ? .till : .settings)
        case .payouts: session.show(session.pages.contains(.payouts) ? .payouts : .settings)
        case .settings: session.show(.settings)
        }
    }
}

/// The line of plain words. It says what it understood and opens the window
/// that checks it: nothing is sent from here.
struct CommandView: View {
    /// Why the pasted text could not be opened.
    @State private var said = ""
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var text = ""
    @FocusState private var focused: Bool

    private struct Hit: Identifiable {
        let id: String
        let title: String
        let note: String
    }

    private var names: [String] { session.contacts.map(\.name.text) }

    var body: some View {
        Panel(title: L("Find or do")) {
            TextField(L("Find or do: pay Anna 1.5, Tor, relays, theme…"), text: $text)
                .textFieldStyle(.roundedBorder).font(.title3).focused($focused).plainField()
                .onSubmit { if let first = hits.first { pick(first.id) } }
            ForEach(hits) { hit in
                Button { pick(hit.id) } label: {
                    HStack(alignment: .firstTextBaseline) {
                        Text(hit.title).fontWeight(.semibold)
                        Text(hit.note).foregroundStyle(Paint.muted).lineLimit(1)
                        Spacer()
                    }
                    .padding(8).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            if text.isEmpty { guide } else if hits.isEmpty { Hint(L("Nothing found")) }
            ErrorLine(text: said)
        }
        .onAppear { focused = true }
    }

    private var guide: some View {
        VStack(alignment: .leading, spacing: 6) {
            Hint(L("Type what you want in plain words, in English or Russian. The line says what it understood and opens the window that checks it: nothing is sent from the line itself. Press an example to try it."))
            example(L("pay Anna 1.5"), L("the Send window, to the contact, with the amount"))
            example(L("send 2"), L("the Send window with the amount; you choose whom"))
            example(L("invoice Anna 3"), L("ask a contact for a sum: an invoice"))
            example(L("receive"), L("your address and QR code"))
            example(L("find coins"), L("look for money the wallet does not show"))
            example("Tor", L("Tor and bridges: obfs4, Snowflake, meek, WebTunnel"))
            example(L("relays"), L("Nostr servers for messages, payments and the board"))
            example(L("theme"), L("appearance, colour, language"))
            example(L("password"), L("password, the recovery words and the backup"))
        }
    }

    private func example(_ words: String, _ does: String) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Button(words) { text = words }.controlSize(.small)
            Hint(does)
        }
    }

    // ----- what the words point to

    private var hits: [Hit] {
        let typed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !typed.isEmpty else { return [] }
        // a pasted text is read whole, before its words are taken for a command
        switch Rules.recognise(typed).kind {
        case .address: return [Hit(id: "paste", title: L("A Grin address"), note: L("open “Send” to this address"))]
        case .card: return [Hit(id: "paste", title: L("A contact card"), note: L("show it before adding to People"))]
        case .payment, .requestReply: return [Hit(id: "paste", title: L("A payment text"), note: L("read it and show the payment before you confirm anything"))]
        case .mailInvite: return [Hit(id: "paste", title: L("A GlauxMail invitation"), note: L("open GlauxMail to check it"))]
        case .ask, .askAnswer: return [Hit(id: "", title: L("A payment ask from a conversation"), note: L("answer it in the conversation with that person"))]
        case .group: return [Hit(id: "", title: L("A group message"), note: L("it is read in the conversation of the group"))]
        case .nothing: break
        }
        var hits: [Hit] = []
        // the words for a part that is not in this program open nothing
        let read = Rules.command(typed, names: names).flatMap { $0.place == "exchange" && !Platform.hasExchange ? nil : $0 }
        if let read { hits.append(Hit(id: "run", title: says(read), note: L("opens the window to check it"))) }
        if read?.place != "send", read?.place != "invoice", let index = Rules.named(typed, names: names) {
            hits.append(Hit(id: "pay:" + session.contacts[index].key, title: names[index], note: L("pay")))
            hits.append(Hit(id: "chat:" + session.contacts[index].key, title: names[index], note: L("write")))
        }
        let places = Self.places
        let titles = Dictionary(places.map { ($0.id, $0.title) }, uniquingKeysWith: { first, _ in first })
        for id in Rules.places(typed, titles: titles) where id != read?.place && hits.count < 8 {
            if id == "exchange", !Platform.hasExchange { continue }
            if id == "updates", !Platform.hasUpdates { continue }
            if id == "till", !session.pages.contains(.till) { continue }
            if id == "miner", !session.pages.contains(.payouts) { continue }
            if let place = places.first(where: { $0.id == id }) { hits.append(place) }
        }
        return hits
    }

    private func says(_ read: Rules.Command) -> String {
        let name = read.contact.map { " → " + names[$0] } ?? ""
        switch read.place {
        case "send": return L("send") + " " + (read.amount.isEmpty ? "" : read.amount + " ") + "GRIN" + name
        case "invoice": return L("invoice for") + (read.amount.isEmpty ? "" : " " + read.amount + " GRIN") + name
        case "receive": return L("show my address")
        case "find-coins": return L("find coins")
        case "board": return L("open the board")
        case "exchange": return L("open the exchange")
        default: return L("open settings")
        }
    }

    /// The places by name; which words point to them the shared rules say.
    private static var places: [Hit] {
        [
            Hit(id: "send", title: L("Send"), note: L("a payment to a contact or by Slatepack")),
            Hit(id: "receive", title: L("Receive"), note: L("your address and an invoice")),
            Hit(id: "invoice", title: L("Invoice"), note: L("ask for a sum")),
            Hit(id: "contacts", title: L("Contacts"), note: L("the people you pay and write to")),
            Hit(id: "my-contact", title: L("My contact card"), note: L("what you give to others")),
            Hit(id: "message-key", title: L("Message key"), note: L("the key of your conversations")),
            Hit(id: "till", title: L("Point of sale"), note: L("take payments for orders")),
            Hit(id: "miner", title: L("Miner payouts"), note: L("receive payouts from a mining pool")),
            Hit(id: "glaux", title: "GlauxMail", note: L("how messages are delivered")),
            Hit(id: "relays", title: L("Relays"), note: L("servers for messages and the board")),
            Hit(id: "tor", title: L("Tor and bridges"), note: L("obfs4, snowflake, your own Tor")),
            Hit(id: "connection", title: L("Connection"), note: L("Tor or direct, blocked networks")),
            Hit(id: "sync", title: L("Sync and checks"), note: L("headers, the ZeroRisk receipt, nodes")),
            Hit(id: "view", title: L("Wallet view"), note: L("simple or detailed")),
            Hit(id: "appearance", title: L("Appearance"), note: L("appearance, colour, language")),
            Hit(id: "password", title: L("Password and words"), note: L("change the password, show the words")),
            Hit(id: "payments", title: L("Payments"), note: L("by hand, confirming replies by itself")),
            Hit(id: "recovery", title: L("Recovery"), note: L("the message key and the contact book")),
            Hit(id: "updates", title: L("Updates"), note: L("the version and new releases")),
            Hit(id: "coins", title: L("My coins"), note: L("the outputs of the wallet")),
            Hit(id: "find-coins", title: L("Find coins"), note: L("look through the chain for lost coins")),
            Hit(id: "board", title: L("Board"), note: L("listings and the address book")),
            Hit(id: "exchange", title: L("Exchange"), note: L("GRIN for BTC and USDT")),
            Hit(id: "problems", title: L("Problems"), note: L("what went wrong and how to fix it")),
            Hit(id: "settings", title: L("All settings"), note: L("every setting in one window")),
            Hit(id: "lock", title: L("Lock the wallet"), note: L("or switch to another one")),
        ]
    }

    private func pick(_ id: String) {
        let typed = text
        if id == "paste" {
            Task {
                session.note = ""
                let window = session.sheet?.id
                await session.open(text: typed)
                // a refusal is said here, not under this window
                if session.sheet?.id == window { said = session.note }
            }
            return
        }
        if id == "run" { return run(typed) }
        if id.hasPrefix("pay:") { return session.sheet = .send(Session.SendStart(contact: String(id.dropFirst(4)))) }
        if id.hasPrefix("chat:") {
            session.chosenContact = String(id.dropFirst(5))
            return session.show(.people)
        }
        switch id {
        case "send": session.sheet = .send(Session.SendStart())
        case "receive": session.sheet = .receive
        case "invoice": session.sheet = .ask(nil, "")
        case "my-contact": session.sheet = .meet
        case "message-key": session.setting(.key)
        case "glaux": session.sheet = .mail(nil)
        case "password": session.setting(.password)
        case "coins": session.setting(.coins)
        case "updates": session.setting(.updates)
        case "problems": session.sheet = .troubles
        case "contacts": session.show(.people)
        case "till": session.show(.till)
        case "miner": session.show(.payouts)
        case "relays", "tor", "connection", "sync", "find-coins": session.show(.connection)
        case "recovery": session.show(.copies)
        case "board": session.show(.board)
        case "exchange": session.show(.exchange)
        case "lock": Task { await model.lock() }
        case "": break
        default: session.show(.settings)
        }
    }

    /// The window that checks it opens, filled in. Nothing is sent by it.
    private func run(_ typed: String) {
        guard let read = Rules.command(typed, names: names) else { return }
        let contact = read.contact.map { session.contacts[$0].key }
        switch read.place {
        case "send": session.sheet = .send(Session.SendStart(contact: contact, amount: read.amount))
        case "invoice": session.sheet = .ask(contact, read.amount)
        default: pick(read.place)
        }
    }
}
