import Foundation
import GrinSightKit
import Observation

/// One open wallet. It is made at the unlock and dropped at the lock, so
/// nothing of one wallet can be shown for another.
@MainActor
@Observable
final class Session {
    /// A window over the page. One at a time.
    enum Sheet: Identifiable, Equatable {
        case send(SendStart)
        case receive
        /// The password, to unlock the money and nothing else.
        case money
        /// Asked once, when a new wallet opens for the first time.
        case wordsQuestion
        /// Look at a payment and confirm it. `reply` is the recipient's text.
        case confirm(op: String, reply: String?)
        case passOn(PassOn)
        case incoming(Wallet.Incoming, Approval?)
        case bill(Wallet.Bill)
        case payment(String)
        case release(Need)
        /// `why`: what is said of an empty one.
        case read(String, why: String = "")
        /// A signed card: a link, or one that came as a request.
        case card(String, Requests.Introduction?)
        case plainCard(PlainCard)
        case myCard
        /// Giving oneself to a person.
        case meet
        /// Several people came by one link.
        case doubt(Requests.Doubt)
        case requests
        /// People saved by a signed card.
        case people
        case move
        case otherCoins
        /// The wallet's own outputs, over the page they were opened from.
        case coins
        case points
        case notices
        case help
        case commands
        case ask(String?, String)
        case groups
        case troubles
        case peers
        /// GlauxMail, or a contact's invitation to renew.
        case mail(Contact?)
        /// An invitation in a conversation: one that came, or one's own.
        case mailOffer(Contact, String?)

        var id: String {
            switch self {
            case .send(let start): return "send:" + start.id.uuidString
            case .receive: return "receive"
            case .money: return "money"
            case .wordsQuestion: return "words"
            case .confirm(let op, _): return "confirm:" + op
            case .passOn(let text): return "pass:" + text.id.uuidString
            case .incoming(let incoming, let approval): return "in:" + (approval?.id ?? incoming.slateID ?? "text")
            case .bill: return "bill"
            case .payment(let id): return "payment:" + id
            case .release(let need): return "release:" + need.op
            case .read: return "read"
            case .card(let link, let introduction): return "card:" + (introduction?.id ?? link)
            case .plainCard(let card): return "plain:" + card.key
            case .myCard: return "my card"
            case .meet: return "meet"
            case .doubt(let doubt): return "doubt:" + doubt.id
            case .requests: return "requests"
            case .people: return "people"
            case .move: return "move"
            case .otherCoins: return "other-coins"
            case .points: return "points"
            case .notices: return "notices"
            case .coins: return "own-coins"
            case .help: return "help"
            case .commands: return "commands"
            case .ask: return "ask"
            case .groups: return "groups"
            case .troubles: return "troubles"
            case .peers: return "peers"
            case .mail(let contact): return "mail:" + (contact?.key ?? "")
            case .mailOffer(let contact, let card): return "offer:" + contact.key + (card ?? "")
            }
        }
    }

    struct SendStart: Equatable {
        /// Each opening is a window of its own: another one never takes over
        /// what this one was filled in with.
        let id = UUID()
        var contact: String?
        var address = ""
        var amount = ""
        /// The payment cut short that this one takes the place of.
        var replacing: String?
        /// The deal this payment is for: its sum is not changed.
        var deal: Deal?
    }

    /// A text to pass on, and what may come back for it.
    struct PassOn: Equatable {
        enum Answer: Equatable {
            case none
            /// The recipient's reply to this payment.
            case payment(op: String, slateID: String?)
            /// The payer's answer to an invoice made here.
            case invoice(slateID: String)
        }
        let id = UUID()
        var title: String
        var note: String
        var text: String
        var answer = Answer.none
        /// It went over Tor and its answer is waited for.
        var waitsForTor = false
        /// It can be sent over Tor (again).
        var torOp: String?
        /// The payer's own text can be shown next to the reply.
        var senderSlateID: String?
        /// The payments can show it again.
        var isKept = true
    }

    let wallet: Wallet
    let network: Network
    @ObservationIgnored let place: Place
    @ObservationIgnored let profile: String
    @ObservationIgnored private let updates: Updates
    /// The check of the connection, for this wallet only.
    @ObservationIgnored private(set) lazy var tor = TorSetup(self)
    let groups = GroupBook()
    private(set) var troubles = Troubles.none

    private(set) var home = Home.empty
    private(set) var history = History.empty
    /// The payments could not be read in the last round: older ones are shown.
    private(set) var historyStale = false
    private(set) var contacts: [Contact] = []
    private(set) var address: Rules.Address?
    private(set) var npub: String?
    private(set) var connection: Connection?
    private(set) var receiving = Receiving(address: .unknown, messages: .unknown, auto: nil)
    private(set) var approvals: [Approval] = []
    private(set) var unread: [String: UInt64] = [:]
    private(set) var requests = Requests.none
    /// The last answer about requests is missing: nothing is acted on.
    private(set) var requestsStale = false
    /// What is taken without a press; `nil` while the wallet has not said it.
    private(set) var taking: Taking?
    /// The payments that wait at the address, by number and sum.
    private(set) var waiting: JSONValue = []
    private(set) var difficulty: UInt64?
    let notices = Notices()
    private(set) var peersConnected: UInt64?
    /// Replies on the board the owner has not seen.
    private(set) var boardUnseen: UInt64 = 0
    /// The conversation the page of people shows.
    var chosenContact: String?
    private(set) var points = Points.none
    /// A new starting point was made in this session: it is not offered again.
    var pointMade = false
    /// The folder of an old starting point the owner has read about.
    var retiredTaken: String?
    private(set) var dealBook: DealBook?
    /// Payments made for a deal and not linked to it yet: the deal and the payment.
    private(set) var made: [String: String] = [:]
    private(set) var chain = Part.absent
    private(set) var transport = Part.absent
    private(set) var onion = Part.absent
    private(set) var torOff = false
    private(set) var shortPassword = false
    /// The recovery words are not written down yet: nothing is received.
    private(set) var wordsDue = false
    /// A reading begun before they were says "due" once more.
    @ObservationIgnored private var wordsDone = false
    /// The key to the coins is away (ADR-098), since this time of the day.
    private(set) var moneyLocked = false
    private(set) var moneySince = ""
    /// A payment came meanwhile and waits for the password.
    private(set) var moneyWaits = false
    /// Why it was not locked just now.
    private(set) var moneyRefused = ""
    private(set) var storageShared = false
    private(set) var settings: [String: String] = [:]

    var sheet: Sheet?
    var page: Page? = .home
    /// Where the network center stands, and what it says.
    var centerPage = CenterPage.overview
    private(set) var center = Center.unknown
    /// One line over the page: what just happened, or why something did not.
    var note = ""

    @ObservationIgnored private let scope: String?
    private(set) var personal: [String: String] = [:]
    @ObservationIgnored private var delivered: JSONValue = []
    @ObservationIgnored private var seen: [String: UInt64] = [:]
    @ObservationIgnored private var loop: Task<Void, Never>?
    @ObservationIgnored private var poked = false
    /// The board and the exchange may work directly: the owner read it with the
    /// choice of the route. Kept until each has taken it or is off.
    @ObservationIgnored private var servicesWished: Wallet.Wishes?
    @ObservationIgnored private var reading = false
    @ObservationIgnored private(set) var ended = false

    /// It was made or restored since this window started.
    @ObservationIgnored let isNew: Bool
    /// "Do not use Tor", said on the first page.
    @ObservationIgnored var wantsNoTor = false

    init(wallet: Wallet, place: Place, profile: String, status: Wallet.Status, updates: Updates, isNew: Bool) {
        self.isNew = isNew
        self.updates = updates
        self.wallet = wallet
        self.place = place
        self.profile = profile
        network = status.network ?? .main
        connection = status.connection
        scope = status.scope
        shortPassword = status.shortPassword
        wordsDue = status.wordsDue
        money(locked: status.moneyLocked)
        storageShared = status.storageShared
        settings = (try? place.settings()) ?? [:]
        if let scope { personal = (try? Place.personal(profile: profile, scope: scope, network: network)) ?? [:] }
    }

    // ----- reading

    static var clock: UInt64 { UInt64(max(ProcessInfo.processInfo.systemUptime, 0) * 1000) }

    /// The first look. The wallet answers between its rounds with the chain,
    /// so a slow first round can outlast one reading.
    func open() async -> Bool {
        Troubles.reset()
        Center.reset()
        for _ in 0..<10 {
            if ended { return false }
            await read(first: true)
            if ended { return false }
            if home.balance != nil {
                // Nobody is asked how to connect: the usual way is taken, and
                // it can be changed at any time.
                // A wallet made beside one that works all through Tor does the same.
                // The owner's word comes first, and if it cannot be saved the
                // question stays open: Tor is not taken in its place.
                if wantsNoTor {
                    if connection?.isPending == true { _ = await choose(.direct) }
                } else if isNew, connection?.isPending == true, connection?.asked == false {
                    if settings["tor_everything"] == "on" { _ = await prove(everything: true) } else { _ = await choose(.torForPayments) }
                }
                if ended { return false }
                loop = Task { [weak self] in await self?.follow() }
                return true
            }
            try? await Task.sleep(for: .seconds(2))
        }
        return false
    }

    private func follow() async {
        while !ended {
            poked = false
            await read(first: false)
            if !ended {
                updates.look(connection: connection, verified: home.good)
                tor.look()
                rememberEverything()
                await startMail()
            }
            // three seconds, or at once after something the owner did
            for _ in 0..<12 where !poked && !ended { try? await Task.sleep(for: .milliseconds(250)) }
        }
    }

    @ObservationIgnored private var mailStarted = false
    @ObservationIgnored private var mailTried = Date.distantPast

    /// Payments by hand, an unanswered connection and "everything over Tor"
    /// are choices as well: there GlauxMail does not switch itself on.
    private func startMail() async {
        guard !mailStarted, !byHandOnly, let connection, !connection.isPending, !connection.mailPaused,
              Date().timeIntervalSince(mailTried) > 60 else { return }
        mailTried = Date()
        mailStarted = await wallet.startMailOnce()
    }

    func refresh() { poked = true }

    /// By the owner's choice the money locks when nobody uses the wallet.
    var locksMoney: Bool { settings["money-locks"] == "on" }

    private func money(locked: Bool) {
        guard locked != moneyLocked else { return }
        moneyLocked = locked
        moneySince = locked ? Date().formatted(date: .omitted, time: .shortened) : ""
        moneyRefused = ""
        if !locked {
            moneyWaits = false
            SystemNotices.paymentWaits = false
        }
    }

    /// `byHand`: the owner pressed it, and hears why it did not work.
    func lockMoney(byHand: Bool) async {
        do {
            try await wallet.lockMoney()
            money(locked: true)
        } catch HostError.refused(name: "refused", _, let reason) {
            guard byHand else { return }
            switch reason {
            case "payments are taken by themselves": moneyRefused = L("The till or miner payouts take money by themselves. Switch them off first.")
            case "a withdrawal is on its way": moneyRefused = L("A withdrawal from the exchange is on its way. The money locks when it has arrived.")
            default: moneyRefused = L("A payment is under way. The money locks when it is finished.")
            }
        } catch {
            if byHand { moneyRefused = Say.error(error) }
        }
        refresh()
    }

    /// `nil`: it is unlocked. Otherwise why not.
    func unlockMoney(password: SecretBytes) async -> String? {
        do {
            try await wallet.unlockMoney(password: password)
            money(locked: false)
            refresh()
            return nil
        } catch { return Say.error(error) }
    }

    /// The password this wallet was made with a moment ago, for the one who
    /// writes the words down right away. Wiped when used or with the session.
    @ObservationIgnored private var madeWith: SecretBytes?

    /// A wallet that has just been made. "No" is a choice: the first steps and
    /// "Receive" lead to the words later.
    func askAboutWords(password: SecretBytes) {
        guard wordsDue, sheet == nil else { return password.wipe() }
        madeWith = password
        sheet = .wordsQuestion
    }

    func takeMadeWith() -> SecretBytes? {
        defer { madeWith = nil }
        return madeWith
    }

    /// Three words came back: from now on money is received.
    func wordsWritten() {
        wordsDone = true
        wordsDue = false
        refresh()
    }

    private func read(first: Bool) async {
        guard !reading, !ended else { return }
        reading = true
        defer { reading = false }
        let look = await wallet.look(first: first, memory: home.memoryForNextLook, clock: Self.clock)
        guard !ended else { return }
        home = look.home
        if let status = look.status {
            connection = Connection.latest(connection, status.connection)
            chain = status.chain
            transport = status.transport
            torOff = status.torOff
            shortPassword = status.shortPassword
            wordsDue = status.wordsDue && !wordsDone
            money(locked: status.moneyLocked)
            moneyWaits = moneyLocked && SystemNotices.paymentWaits
            storageShared = status.storageShared
        }
        onion = look.onion
        address = look.address ?? address
        npub = look.npub ?? npub
        // a reading that failed says nothing: what was known before stays
        taking = look.taking ?? taking
        waiting = look.waiting
        difficulty = look.difficulty ?? difficulty
        points = look.points ?? points
        peersConnected = look.peers ?? peersConnected
        boardUnseen = look.boardUnseen ?? boardUnseen
        receiving = Receiving.of(connection: connection, torOff: torOff, onion: onion, transport: transport, hasKey: npub != nil, auto: look.auto)
        for (key, count) in look.unread { unread[key] = count > (seen[key] ?? 0) ? count - (seen[key] ?? 0) : 0 }
        delivered = Self.updated(delivered, [])
        approvals = Self.approvals(delivered) + look.asks

        if first == false {
            if let asked = try? await wallet.requests(), !ended {
                requests = asked
                requestsStale = false
            } else { requestsStale = true }
        }
        let people = try? await wallet.contacts(now: Date())
        if let people, !ended { contacts = people }
        await groups.read(self)
        guard !ended else { return }
        do {
            let read = try await wallet.history(contacts: contacts, torFailed: look.torFailed, catchingUp: !(home.good || home.calm),
                                                hidden: UInt64(personal["history-hidden"] ?? "") ?? 0, now: Date())
            guard !ended else { return }
            history = read
            historyStale = false
            if await wallet.keep(confirmations: settings["received"].flatMap { UInt64($0) }, gather: settings["gather"] == "on", by: read) { refresh() }
        } catch {
            if !ended { historyStale = true }
        }
        await linkMade()
        await allowServices()
        judge(look, contacts: people != nil)
        if !ended, let now = Center.read(look, history: historyStale ? nil : history, messagesOff: settings["nostr"] == "off", wordsDue: wordsDue, clock: Self.clock, now: Date()),
           now != center { center = now }
        // from the second look on: the first one has not asked for everything
        if !ended && !first { notices.look(self) }
    }

    /// Notices are kept and call for nobody.
    var muted: Bool { settings["notices"] == "off" }
    /// Notices of the system, for this wallet; on until they are turned off.
    var systemNotices: Bool { personal["system-notices"] != "off" }

    func turn(systemNotices on: Bool) async {
        guard let scope else { return }
        if on, !(await SystemNotices.ask()) { return note = L("The system does not allow GrinSight to show notifications. Allow it in System Settings.") }
        if !on { SystemNotices.clear() }
        do {
            personal = try Place.personal(profile: profile, scope: scope, network: network, ["system-notices": on ? nil : "off"])
        } catch { note = Say.error(error) }
    }

    /// The pages of this wallet. The till and the payouts are there when the
    /// owner chose them, and while either takes payments by itself.
    var pages: [Page] {
        Page.allCases.filter { page in
            switch page {
            case .till: return settings["till"] == "on" || taking?.till == true
            case .payouts: return settings["miner"] == "on" || taking?.payouts == true
            default: return true
            }
        }
    }

    // ----- deals

    func readDeals() async {
        guard !ended, let read = try? await wallet.deals(history: history), !ended else { return }
        made = made.filter { deal, op in !read.deals.contains { $0.id == deal && $0.payment == op } }
        if read != dealBook { dealBook = read }
    }

    /// The send window made this payment for the deal it was opened from.
    func paid(_ deal: Deal, op: String) {
        made[deal.id] = op
        refresh()
    }

    /// Links what was paid once the wallet lists it. An answer that is lost is
    /// asked for again; the deal does not offer to pay once more meanwhile.
    private func linkMade() async {
        for (deal, op) in made where history.payments.contains(where: { $0.op == op }) {
            do {
                try await wallet.link(deal: deal, payment: op)
                made[deal] = nil
            } catch let error as HostError where ["timeout", "deal_wallet_silent", "deal_not_saved", "busy"].contains(error.name) {
                continue
            } catch {
                guard !ended else { return }
                // it may have been linked by the time before this one
                await readDeals()
                if made.removeValue(forKey: deal) != nil { note = Say.error(error) }
            }
            guard !ended else { return }
            await readDeals()
        }
    }

    /// Names what is wrong. A trouble that has just begun goes to the log once.
    private func judge(_ look: Wallet.Look, contacts read: Bool) {
        // without the wallet's answer nothing is known of the two lists
        let answered = look.status != nil
        guard !ended, let seen = Troubles.read(look, connection: connection, history: answered ? !historyStale : nil, contacts: answered ? read : nil,
                                               messagesOff: settings["nostr"] == "off", now: Date()) else { return }
        if seen.all != troubles { troubles = seen.all }
        for entry in seen.began {
            let detail = Say.detail(entry, seen.all)
            Troubles.note(source: L("Connection and sync"), Say.trouble(entry.kind).title + (detail.isEmpty ? "" : ": " + detail), now: Date())
        }
    }

    /// The payment whose block left the chain; the list, when it cannot be opened.
    func openLost() {
        if let id = center.lost.first(where: { id in history.payments.contains { $0.id == id } }) { sheet = .payment(id) } else { show(.payments) }
    }

    /// An error that was shown on a page.
    func note(error: String) { Troubles.note(source: page?.title ?? "", error, now: Date()) }

    /// The window of the settings to open there.
    var settingsWindow: SettingsView.Window?

    func setting(_ window: SettingsView.Window) {
        show(.settings)
        settingsWindow = window
    }

    /// After a wait: `window` is what `sheet?.id` was before it. Another window
    /// opened meanwhile is not taken away; what came is named in the line over
    /// the page instead.
    func turn(from window: String?, to next: Sheet?) {
        guard !ended else { return }
        if sheet?.id == window { return sheet = next }
        switch next {
        case nil: break
        case .passOn(let text)? where !text.isKept: note = L("The request was ready while another window was open and is not kept. Create it again.")
        case .passOn(let text)?: note = L("Ready while another window was open: {}. Look for it in the payments.", text.title)
        default: note = L("Another window was opened meanwhile. Open the text once more.")
        }
    }

    /// Words for the window that asked; over the page when it is not there any more.
    func told(_ words: String, in window: String?) -> String {
        if !ended, sheet?.id != window { note = words }
        return words
    }

    /// Closes the window over the page and turns to another page.
    func show(_ page: Page) {
        sheet = nil
        self.page = page
    }

    // ----- what the wallet says by itself

    func heard(_ note: HostNote) {
        guard !ended else { return }
        switch note {
        case .event(let source, let event):
            if source == "events" {
                delivered = Self.updated(delivered, [event])
                let asks = approvals.filter { if case .tor = $0.way { return true } else { return false } }
                approvals = Self.approvals(delivered) + asks
            }
            refresh()
        case .dropped:
            refresh()
        }
    }

    private static func updated(_ waiting: JSONValue, _ events: [JSONValue]) -> JSONValue {
        let now = UInt64(max(Date().timeIntervalSince1970, 0))
        return (try? Rules.call("approvals.update", ["waiting": waiting, "events": .array(events), "now": .unsigned(now)])) ?? waiting
    }

    private static func approvals(_ waiting: JSONValue) -> [Approval] {
        waiting.array.compactMap { row in
            guard let id = row["id"].filled, let slate = row["slate"].filled else { return nil }
            return Approval(way: .delivery(id), slate: slate, from: row["from"].filled)
        }
    }

    /// It was answered or declined: it is not offered again.
    func settled(_ approval: Approval) {
        if case .delivery(let id) = approval.way { delivered = .array(delivered.array.filter { $0["id"].string != id }) }
        approvals.removeAll { $0.id == approval.id }
        refresh()
    }

    /// The end of the session: nothing read after this is shown.
    func end() {
        ended = true
        takeMadeWith()?.wipe()
        loop?.cancel()
        tor.end()
        Place.stopNews()
        Measure.stop()
        sheet = nil
        home = .empty
        history = .empty
        waiting = []
        taking = nil
        dealBook = nil
        made = [:]
        notices.forget()
        troubles = .none
        Troubles.reset()
        Center.reset()
        contacts = []
        approvals = []
        requests = .none
        address = nil
        npub = nil
        note = ""
    }

    // ----- people

    func contact(_ key: String?) -> Contact? { key.flatMap { key in contacts.first { $0.key == key } } }

    func read(messagesOf contact: Contact) {
        seen[contact.key, default: 0] += unread[contact.key] ?? 0
        unread[contact.key] = 0
    }

    var unreadTotal: Int { Int(clamping: unread.values.reduce(0, +)) }

    // ----- the texts somebody gave

    /// "Paste a text" pressed: what was copied opens at once. A text whose
    /// reading signs or answers something waits in the window for "Next";
    /// what is no text of Grin may be a password and is not shown.
    func openCopied() async {
        let text = Platform.pasted() ?? ""
        note = ""
        let (kind, pack) = Rules.recognise(text)
        switch kind {
        case .address, .card, .mailInvite: await open(text: text)
        case .requestReply: sheet = .read(text)
        case .payment:
            // An invoice, and a text the wallet could not read just now, wait for "Next".
            var waits = false
            if !pack.hasPrefix("GRINSIGHT-REQUEST-1:") {
                let read = try? await wallet.read(slate: pack, from: nil)
                waits = read == nil || read?.stage == "I2"
            }
            guard sheet == nil else { return }
            if waits { sheet = .read(text) } else { await open(text: text) }
        default:
            sheet = .read("", why: text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                ? L("Nothing is copied yet. Copy a payment text or an address first.")
                : L("What you copied is not an address, a card or a payment of Grin."))
        }
    }

    /// Reads a pasted text and opens the window it belongs to.
    func open(text: String) async {
        let (kind, pack) = Rules.recognise(text)
        let window = sheet?.id
        do {
            switch kind {
            case .address:
                let address = try Rules.address(typed: pack, network: network)
                sheet = .send(SendStart(address: address.full))
            case .card:
                try open(card: text)
            case .mailInvite:
                turn(from: window, to: .mail(nil))
            case .requestReply:
                let reply = try await wallet.answerRequest(pack)
                turn(from: window, to: .passOn(PassOn(title: L("Reply"), note: L("Return this Slatepack to the payer. They confirm and submit the payment."), text: reply)))
            case .payment:
                if pack.hasPrefix("GRINSIGHT-REQUEST-1:") {
                    try await open(bill: pack, isRequest: true, from: window)
                } else {
                    try await open(slate: pack, approval: nil)
                }
            default:
                note = L("This is not a text the wallet can open: a Slatepack, a payment request or an address.")
            }
        } catch {
            note = kind == .address ? Say.address(error) : Say.error(error)
        }
        refresh()
    }

    private func open(card text: String) throws {
        switch try Rules.card(text, network: network) {
        case .signed(let link): sheet = .card(link, nil)
        case .plain(let card):
            guard card.npub != npub else { throw RuleError("own_card") }
            sheet = .plainCard(card)
        }
    }

    /// The card that waits, read anew from the wallet by its own id.
    func open(_ introduction: Requests.Introduction) async {
        let window = sheet?.id
        do {
            let link = try await wallet.link(of: introduction)
            turn(from: window, to: .card(link, introduction))
        } catch { note = Say.error(error) }
        refresh()
    }

    /// An answer about requests replaces what was shown before it.
    func took(_ asked: Requests) {
        requests = asked
        requestsStale = false
        refresh()
    }

    func open(_ approval: Approval) async {
        do { try await open(slate: approval.slate, approval: approval) } catch { note = Say.error(error) }
    }

    private func open(slate: String, approval: Approval?) async throws {
        let window = sheet?.id
        let read = try await wallet.read(slate: slate, from: contact(approval?.from))
        switch read.stage {
        case "S1":
            turn(from: window, to: .incoming(read, approval))
        case "I1" where approval == nil:
            try await open(bill: slate, isRequest: false, from: window)
        case "I1":
            note = L("This is an invoice. It is paid by its text: “Receive”, then paste the text.")
        case "S2" where approval == nil:
            let waiting = history.payments.first { $0.slate == read.slateID && !$0.incoming && ($0.actions.contains("show_request") || $0.actions.contains("confirm")) }
            guard let op = waiting?.op else {
                note = L("This is a recipient's reply, but no payment here waits for it.")
                return
            }
            turn(from: window, to: .confirm(op: op, reply: slate))
        case "I2" where approval == nil:
            guard let id = read.slateID else { throw RuleError("not_a_payment") }
            try await wallet.finishInvoice(slateID: id, answer: slate)
            turn(from: window, to: nil)
            note = L("The invoice payment is complete and goes to the network. Track it and its block confirmations in Payments.")
        default:
            throw RuleError("not_a_payment")
        }
    }

    private func open(bill text: String, isRequest: Bool, from window: String?) async throws {
        let bill = try await wallet.reviewBill(text, isRequest: isRequest)
        if !isRequest, let op = bill.recordedOp {
            // paid before: its reply is given again, and nothing is paid twice
            let reply = try await wallet.paidInvoiceText(op: op)
            turn(from: window, to: .passOn(PassOn(title: L("Saved reply — send it to the invoice issuer"), note: Self.invoiceReplyNote, text: reply)))
        } else {
            turn(from: window, to: .bill(bill))
        }
    }

    static var invoiceReplyNote: String {
        L("Send this text to whoever issued the invoice. They complete the payment and send it to the network; until then the money stays reserved. If the text is lost, read the same invoice again: the wallet gives this reply again and pays nothing twice.")
    }

    // ----- settings

    /// Said to a wallet made a moment ago, until all of it is done or hidden.
    var showsFirstSteps: Bool { isNew && settings["first-steps"] != "hidden" && !(npub != nil && !contacts.isEmpty && !history.payments.isEmpty) }

    /// The owner passes every payment on as a text: nothing is delivered by
    /// the wallet itself, to a contact or over Tor.
    var byHandOnly: Bool { settings["delivery"] == "hand" }

    /// When the last checked copy of this wallet was made.
    var copyChecked: Date? { personal["copy-checked"].flatMap { UInt64($0) }.flatMap { $0 > 0 ? Date(timeIntervalSince1970: TimeInterval($0)) : nil } }

    /// An older copy checked later does not move the date back.
    func checked(copy: Wallet.Copy) {
        guard let scope, copy.isOfThisWallet == true, copy.made > copyChecked ?? .distantPast else { return }
        do {
            personal = try Place.personal(profile: profile, scope: scope, network: network, ["copy-checked": String(UInt64(copy.made.timeIntervalSince1970))])
        } catch { note = Say.error(error) }
    }

    /// The name of the owner's own card, as it was given last.
    var cardName: String { personal["card-name"] ?? "" }

    /// Minutes without use after which the window locks; 0 is "never". A value
    /// that is none of the choices is taken for the usual one.
    static let idleChoices = [5, 15, 30, 60, 0]
    var idleLock: Int {
        guard let word = settings["idle-lock"] else { return 15 }
        if word == "off" { return 0 }
        return Int(word).flatMap { $0 != 0 && Self.idleChoices.contains($0) ? $0 : nil } ?? 15
    }

    static func idleWord(_ minutes: Int) -> String {
        if minutes == 0 { return L("Never") }
        return L("{} min", String(minutes))
    }

    func save(idleLock minutes: Int) {
        let word: String?
        switch minutes {
        case 0: word = "off"
        case 15: word = nil
        default: word = String(minutes)
        }
        save("idle-lock", word)
    }

    var confirmsItself: Bool { settings["auto-finalize-contacts"] != "off" }

    func save(_ key: String, _ value: String?) {
        do { settings = try place.settings([key: value]) } catch { note = Say.error(error) }
    }

    /// The same file was changed for the whole window.
    func took(settings: [String: String]) { self.settings = settings }

    func hideHistory(through block: UInt64?) {
        guard let scope else { return }
        do {
            personal = try Place.personal(profile: profile, scope: scope, network: network, ["history-hidden": block.map { String($0) }])
        } catch { note = Say.error(error) }
        refresh()
    }

    func wish(directServices: Bool) { servicesWished = directServices ? Wallet.Wishes() : nil }

    /// The owner turns the exchange off: the word given with the route is over.
    func forgetExchangeWish() { servicesWished?.exchange = false }

    private func allowServices() async {
        // while the route is being checked the wish waits
        guard let wishes = servicesWished, let connection, !connection.isPending else { return }
        guard connection.isDirect || connection.profile == 2 else { return servicesWished = nil }
        let left = await wallet.allowServicesDirectly(wishes) { [weak self] in self?.servicesWished?.exchange == true }
        // another choice made meanwhile has its own wish
        if servicesWished == wishes { servicesWished = left.isEmpty ? nil : left }
    }

    /// Whether this wallet goes through Tor with everything, for the next one made.
    private func rememberEverything() {
        guard let connection, !connection.isPending else { return }
        let word = connection.profile == 1 ? "on" : "off"
        if (settings["tor_everything"] ?? "off") != word { save("tor_everything", word) }
    }

    /// The first search for Tor goes on after a restart.
    func remember(torLooking on: Bool) {
        guard let scope else { return }
        do {
            personal = try Place.personal(profile: profile, scope: scope, network: network, ["tor-looking": on ? "on" : nil])
        } catch { note = Say.error(error) }
    }

    func changed(_ connection: Connection) {
        self.connection = connection
        refresh()
    }

    /// Marks the change before it is asked for: a lost answer is said on the
    /// page of the password.
    func changePassword(old: SecretBytes, new: SecretBytes) async throws -> Wallet.PasswordChange {
        // an earlier change may have come through: which password holds is
        // settled by unlocking, not by another change
        if (try? Place.passwordMark(.pending, profile: profile)) == true { return .unknown }
        do { try Place.passwordMark(.begin, profile: profile) } catch { throw RuleError("password_mark") }
        do {
            let done = try await wallet.changePassword(old: old, new: new)
            if done == .done { _ = try? Place.passwordMark(.clear, profile: profile) }
            return done
        } catch {
            _ = try? Place.passwordMark(.clear, profile: profile)
            throw error
        }
    }
}
