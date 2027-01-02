import Foundation

// What the screens are drawn from. Every value here was named by a shared
// rule: a state is a code, a sum is a text. A code this window does not know
// is kept as it is and shown as "unknown", never as a success.

/// Where the wallet stands with the chain, and its money.
public struct Home: Sendable, Equatable {
    public struct Balance: Sendable, Equatable {
        public let visible: Bool
        /// Of the checked chain, and not of an earlier block.
        public let current: Bool
        /// Nanogrin, for a share of it.
        public let spendable: String
        public let spendableText: String
        public let totalText: String
        public let reservedText: String?
        public let immatureText: String?
        public let keptText: String?
        /// Some of it cannot be spent now.
        public var hasParts: Bool { reservedText != nil || immatureText != nil || keptText != nil }
    }

    public let network: Network?
    /// `verified`, `new_block`, `catching_up`, `searching`, `checking`, `no_chain`, `no_data`.
    public let mark: String
    public let block: UInt64?
    public let tip: UInt64?
    public let left: UInt64?
    /// Verified now.
    public let good: Bool
    /// Verified a moment ago, and only the next block is being added.
    public let calm: Bool
    public let searching: Bool
    /// "02.2025": what is older was never looked at. `nil`: all of the chain was.
    public let searchedFrom: String?
    /// And no coin or payment was met since: the date may be wrong.
    public let foundNothing: Bool
    public let share: Double?
    public let balance: Balance?
    /// What the wallet waits for before it signs; empty when for nothing.
    public let wait: String
    /// An earlier transaction could not be sent and still waits.
    public let notSent: Bool
    /// It waits only for the block on its way in.
    public let soon: Bool
    let memory: JSONValue

    init(_ value: JSONValue) {
        network = value["network"].string.flatMap(Network.init(rawValue:))
        mark = value["mark"]["code"].string ?? "no_data"
        block = value["mark"]["at"].uint ?? value["height"].uint
        tip = value["mark"]["tip"].uint
        left = value["mark"]["left"].uint
        good = value["good"].isTrue
        calm = value["calm"].isTrue
        searching = value["searching"].isTrue
        searchedFrom = value["searched_from"].string
        foundNothing = value["found_nothing"].isTrue
        share = value["gauge"]["share"].share
        wait = value["wait"].string ?? "connection"
        soon = value["soon"].isTrue
        notSent = value["not_sent"].isTrue
        memory = value["memory"]
        let money = value["balance"]
        balance = money.isObject ? Balance(
            visible: money["visible"].isTrue, current: money["current"].isTrue, spendable: money["spendable"].string ?? "0",
            spendableText: money["spendable_text"].string ?? "—", totalText: money["total_text"].string ?? "—",
            reservedText: money["reserved_text"].string, immatureText: money["immature_text"].string, keptText: money["kept_text"].string) : nil
    }

    public static let empty = Home(.null)

    /// What this look leaves for the next one; dropped with the session.
    public var memoryForNextLook: JSONValue { memory }

    /// The wallet would sign now.
    public var ready: Bool { wait.isEmpty }
}

/// One line of the payments.
public struct Payment: Sendable, Equatable, Identifiable {
    public enum Tone: String, Sendable { case plain, good, open }

    public let id: String
    public let kind: String
    public let who: String
    public let op: String?
    public let slate: String
    public let contact: String?
    public let name: String?
    public let state: String
    public let count: UInt64?
    public let of: UInt64?
    public let tone: Tone
    public let back: String?
    public let torFailed: Bool
    public let sumText: String
    /// The amount in nanogrin; empty where a line is no payment of its own.
    let nano: String
    public let amountText: String
    public let feeText: String?
    public let reservedText: String?
    public let block: UInt64?
    public let byBlock: UInt64?
    public let excess: String?
    public let incoming: Bool
    public let underWay: Bool
    public let cancelled: Bool
    /// About when, by one block a minute.
    public let around: Date?
    public let actions: Set<String>
    /// The way of the payment in steps; `nil` where only its state is said.
    public let way: Way?

    public struct Way: Sendable, Equatable {
        public struct Step: Sendable, Equatable {
            public enum Stand: String, Sendable { case ahead, done, yours, waiting, stopped }
            public let code: String
            public let stand: Stand
            /// Until when, in seconds, or a block: what `code` says.
            public let at: UInt64?
        }
        public let steps: [Step]
        public let note: String

        init?(_ value: JSONValue) {
            let read = value["steps"].array.compactMap { row -> Step? in
                guard let code = row["code"].filled, let stand = row["stand"].string.flatMap(Step.Stand.init(rawValue:)) else { return nil }
                return Step(code: code, stand: stand, at: row["at"].uint)
            }
            // a step this window does not know: no steps, only the state
            guard !read.isEmpty, read.count == value["steps"].array.count else { return nil }
            steps = read
            note = value["note"].string ?? ""
        }
    }

    init?(_ value: JSONValue) {
        guard let id = value["id"].filled, let sum = value["sum_text"].string else { return nil }
        self.id = id
        sumText = sum
        nano = value["nano"].string ?? ""
        kind = value["kind"].string ?? ""
        who = value["who"].string ?? ""
        op = value["op"].filled
        slate = value["slate"].string ?? ""
        contact = value["contact"].filled
        name = value["name"].filled
        state = value["state"].string ?? "unrecognised"
        count = value["n"].uint
        of = value["of"].uint
        tone = value["tone"].string.flatMap(Tone.init(rawValue:)) ?? .open
        back = value["back"].string
        torFailed = value["tor_failed"].isTrue
        amountText = value["amount_text"].string ?? ""
        feeText = value["fee_text"].string
        reservedText = value["reserved_text"].string
        block = value["block"].uint
        byBlock = value["by_block"].uint
        excess = value["excess"].filled
        incoming = value["incoming"].isTrue
        underWay = value["under_way"].isTrue
        cancelled = value["cancelled"].isTrue
        around = value["around"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }
        actions = Set(value["actions"].array.compactMap(\.string))
        way = Way(value["way"])
    }
}

/// What a payment waits for from the owner.
public struct Need: Sendable, Equatable, Identifiable {
    /// `confirm`, `reply`, `contact`, `locked`, `kernel_history`.
    public let code: String
    public let op: String
    public let amountText: String
    public let name: String?
    public let until: Date?
    public let late: Bool
    public let sessionEnded: Bool
    /// Its coin is spent already, perhaps by this same payment.
    public let contested: Bool
    public let bytes: String?
    public let megabytes: UInt64?
    public var id: String { code + ":" + op }

    init?(_ value: JSONValue) {
        guard let code = value["code"].filled, let op = value["op"].filled else { return nil }
        self.code = code
        self.op = op
        amountText = value["amount_text"].string ?? ""
        name = value["name"].filled
        until = value["until"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }
        late = value["late"].isTrue
        sessionEnded = value["session_ended"].isTrue
        contested = value["contested"].isTrue
        bytes = value["bytes"].string
        megabytes = value["megabytes"].uint
    }
}

public struct History: Sendable, Equatable {
    public let payments: [Payment]
    public let needs: [Need]
    public let cameText: String
    public let wentText: String
    public let hidden: UInt64
    public let tip: UInt64?
    /// As the wallet answered: for the rules that look for the payment of
    /// something else, an order, a deal or a payout.
    let raw: JSONValue

    init(_ value: JSONValue, raw: JSONValue = .null) {
        self.raw = raw
        payments = value["rows"].array.compactMap(Payment.init)
        needs = value["needs"].array.compactMap(Need.init)
        cameText = value["came_text"].string ?? ""
        wentText = value["went_text"].string ?? ""
        hidden = value["hidden"].uint ?? 0
        tip = value["tip"].uint
    }

    public static let empty = History(.null)
}

/// A payment somebody sent, waiting for a yes or a no.
public struct Approval: Sendable, Equatable, Identifiable {
    public enum Way: Sendable, Equatable {
        /// Through messages, by its delivery.
        case delivery(String)
        /// Straight to the wallet's address over Tor: the sender waits.
        case tor(UInt64)
    }

    public let way: Way
    public let slate: String
    /// The key of the contact, for a delivery.
    public let from: String?
    /// How long the sender still waits, in seconds; only over Tor.
    public var left: UInt64?

    public var id: String {
        switch way {
        case .delivery(let id): return "d:" + id
        case .tor(let id): return "t:\(id)"
        }
    }

    public init(way: Way, slate: String, from: String?, left: UInt64? = nil) {
        self.way = way
        self.slate = slate
        self.from = from
        self.left = left
    }
}

public struct Contact: Sendable, Equatable, Identifiable {
    public let key: String
    public let name: Rules.Shown
    public let rawName: String
    public let npub: String?
    public let address: Rules.Address?
    public let addressKey: String?
    public let isGlaux: Bool
    /// The other channel of the same person, when the two are linked.
    public let linkedKey: String?
    /// The owner compared the six words with this contact.
    public let checked: Bool
    /// How far the wallet knows the person: 4 the six words, 3 met in person,
    /// 2 a one-time link, 1 the card and the channel agree, 0 nothing yet.
    public let level: UInt64
    /// Payments of this contact are answered without the owner.
    public let automatic: Bool
    /// The person moved and left this address: it is not paid.
    public let leftAddress: Bool
    /// Only a link has named the address so far.
    public let addressClaimed: Bool
    /// This channel may be used.
    public let active: Bool
    public var id: String { key }

    init?(_ value: JSONValue) {
        guard let key = value["key"].filled else { return nil }
        self.key = key
        name = Rules.Shown(value["name"])
        rawName = value["raw_name"].string ?? ""
        npub = value["npub"].filled
        address = Rules.Address(value["address"])
        addressKey = value["address_key"].filled
        isGlaux = value["glaux"].isTrue
        linkedKey = value["linked_key"].filled
        checked = value["checked"].isTrue
        level = value["level"].uint ?? 0
        automatic = value["automatic"].isTrue
        leftAddress = value["left_address"].isTrue
        addressClaimed = value["address_claimed"].isTrue
        active = value["active"].isTrue
    }

    /// Key, name and address in the form the rules take.
    var asArgument: JSONValue {
        ["key": .string(key), "name": .string(rawName), "address": JSONValue(addressKey), "checked": .bool(checked)]
    }

    /// Whether contacts have this address and each of them has left it: a
    /// payment there could not be finished, whichever way its text travels.
    public static func onlyLeft(_ address: Rules.Address, in contacts: [Contact]) -> Bool {
        let owners = contacts.filter { $0.address?.full == address.full }
        return !owners.isEmpty && owners.allSatisfy(\.leftAddress)
    }

    /// The entry of this person a new payment, or a request for one, goes to.
    /// Kept away from GlauxMail it is the linked one on Nostr; `nil`: there is
    /// no channel for it. What answers a payment that came does not ask here.
    public func payee(in contacts: [Contact], mailPays: Bool) -> Contact? {
        if !isGlaux || mailPays { return active ? self : nil }
        return linkedKey.flatMap { key in contacts.first { $0.key == key && !$0.isGlaux && $0.active } }
    }

    /// The same by the key the owner picked; `nil`: nobody was picked, and the
    /// request is for anyone. One who was picked and is no longer there is not that.
    public static func asked(_ picked: String?, in contacts: [Contact], mailPays: Bool) -> Asked? {
        guard let picked else { return nil }
        return contacts.first { $0.key == picked }?.asked(in: contacts, mailPays: mailPays) ?? .refused("no_contact")
    }

    /// How a request for GRIN reaches this person.
    public enum Asked: Sendable, Equatable {
        /// A card in the conversation.
        case chat(Contact)
        /// A text for this address, which the owner passes on.
        case address(Rules.Address)
        /// `left_address`, `mail_payments_off`, `no_contact`.
        case refused(String)
    }

    public func asked(in contacts: [Contact], mailPays: Bool) -> Asked {
        if let payee = payee(in: contacts, mailPays: mailPays) { return .chat(payee) }
        // the old words of somebody who moved may be in other hands
        if leftAddress { return .refused("left_address") }
        if let address { return .address(address) }
        return .refused(isGlaux && !mailPays ? "mail_payments_off" : "no_contact")
    }

    /// An entry of the other kind that reads like the same person: the address or
    /// the name is the same and nothing contradicts it. Neither is a proof: the
    /// owner is asked, and only when each of the two reads like the other alone:
    /// more than one is no question for a single press.
    public func alike(in contacts: [Contact]) -> Contact? {
        guard let other = onlyAlike(in: contacts), other.onlyAlike(in: contacts)?.key == key else { return nil }
        return other
    }

    private func onlyAlike(in contacts: [Contact]) -> Contact? {
        func reads(_ contact: Contact) -> String {
            contact.rawName.trimmingCharacters(in: .whitespacesAndNewlines).folding(options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive], locale: nil)
        }
        guard active, !leftAddress, linkedKey == nil else { return nil }
        let others = contacts.filter { other in
            guard other.isGlaux != isGlaux, other.active, !other.leftAddress, other.linkedKey == nil else { return false }
            if let one = addressKey, let two = other.addressKey { return one == two }
            return !reads(self).isEmpty && reads(self) == reads(other)
        }
        return others.count == 1 ? others[0] : nil
    }
}

/// The connection the owner chose for this wallet, as the wallet says it.
/// Working without Tor is a choice, not a fault.
public struct Connection: Sendable, Equatable {
    /// `pending`, `tor`, `obfs4`, `snowflake`, `webtunnel`, `meek`, `own`, `direct`.
    public let way: String
    public let revision: UInt64?
    /// 0 chosen piece by piece, 1 everything over Tor, 2 payments to an
    /// address over Tor and the rest directly.
    public let profile: UInt64
    public let asked: Bool
    public let nostrDirect: Bool
    public let syncOverTor: Bool
    /// The route answered a check, on this network and with these relays.
    public let isChecked: Bool
    /// Blocks load directly only while a first check runs.
    public let temporarySync: Bool
    /// Bridge lines, which can be private: shown only in their editor.
    public let bridges: String
    let raw: JSONValue

    public init?(_ value: JSONValue) {
        guard let way = value["way"].filled else { return nil }
        self.way = way
        revision = value["revision"].uint
        profile = value["route_profile"].uint ?? 0
        asked = value["asked"].isTrue
        nostrDirect = value["nostr_direct"].isTrue
        syncOverTor = value["sync_over_tor"].isTrue
        isChecked = (value["checked"].uint ?? 0) > 0
        temporarySync = value["temporary_sync"].isTrue
        bridges = value["bridges"].string ?? ""
        raw = value
    }

    /// A reading begun before a choice may come after it: an older record of
    /// the connection never takes the place of a newer one.
    public static func latest(_ known: Connection?, _ read: Connection?) -> Connection? {
        guard let read else { return known }
        if let before = known?.revision, let now = read.revision, now < before { return known }
        return read
    }

    public var isPending: Bool { way == "pending" }
    public var isDirect: Bool { way == "direct" }
}

/// One of the wallet's helper processes.
public struct Part: Sendable, Equatable {
    public let configured: Bool
    /// `none`, `starting`, `ready`, `down`; of the Tor address also `up`, `listening`, `failed`.
    public let phase: String
    public let failures: UInt64
    /// Its own words: shown for a report, never decided on.
    public let problem: String

    init(_ value: JSONValue) {
        configured = value["configured"].isTrue
        phase = value["phase"].string ?? "none"
        failures = value["failures"].uint ?? 0
        problem = Rules.clean(value["problem"].filled ?? value["error"].string ?? "", as: .line).text
    }

    public static let absent = Part(.null)
}

/// The state of receiving, as it is now.
public struct Receiving: Sendable, Equatable {
    public enum State: Sendable, Equatable {
        /// The wallet's address answers over Tor.
        case ready
        case connecting
        /// Tor did not come up.
        case failed
        /// The owner works without Tor: payments come by text or by contact.
        case withoutTor
        /// The owner has not chosen how to connect yet.
        case notChosen
        /// The program is not there or the wallet did not say.
        case unknown
    }

    public let address: State
    /// Contacts can send a payment through messages.
    public let messages: State
    /// Payments of verified contacts are taken without a question.
    public let auto: Bool?

    public init(address: State, messages: State, auto: Bool?) {
        self.address = address
        self.messages = messages
        self.auto = auto
    }

    public static func of(connection: Connection?, torOff: Bool, onion: Part, transport: Part, hasKey: Bool, auto: Bool?) -> Receiving {
        let address: State
        if torOff || connection?.isDirect == true {
            address = .withoutTor
        } else if connection?.isPending == true {
            address = .notChosen
        } else if !onion.configured {
            address = .unknown
        } else {
            switch onion.phase {
            case "listening": address = .ready
            case "starting", "up", "none": address = .connecting
            case "failed", "down": address = .failed
            default: address = .unknown
            }
        }
        let messages: State
        if connection?.isPending == true {
            messages = .notChosen
        } else if !transport.configured || !hasKey {
            messages = .unknown
        } else {
            switch transport.phase {
            case "ready": messages = .ready
            case "starting": messages = .connecting
            case "down": messages = .failed
            default: messages = .unknown
            }
        }
        return Receiving(address: address, messages: messages, auto: auto)
    }
}
