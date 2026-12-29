import Foundation

/// A signed contact card, read by the shared rules. Its signature is valid;
/// whose it is, the six words tell.
public struct ContactCard: Sendable, Equatable {
    /// What it would change in a contact already saved.
    public struct Update: Sendable, Equatable {
        /// `newer`, `same`, `older`, `conflict`.
        public let order: String
        public let serial: String
        public let changed: [String]
        public let checked: Bool
        public let rekeyed: Bool
        /// The wallet would not take it.
        public let refused: Bool
    }

    public struct Legacy: Sendable, Equatable {
        public let channel: String
        public let name: String
    }

    public let link: String
    public let id: String
    public let serial: String
    public let name: String
    /// Letters of two alphabets are mixed in the name.
    public let mixed: Bool
    public let npub: String
    public let glaux: String
    public let i2p: Bool
    public let relays: [String]
    public let address: Rules.Address?
    /// The link carries an invitation code.
    public let invited: Bool
    /// Saving it makes the profile unreadable for old versions.
    public let upgrade: Bool
    /// Contacts of this wallet the card would be linked with.
    public let legacy: [Legacy]
    /// The only one of them is this person's own Nostr contact.
    public let same: Bool
    let merge: String
    public let update: Update?

    init?(_ read: JSONValue, link: String) {
        guard let id = read["id"].filled, let name = read["name"].filled, let npub = read["npub"].filled else { return nil }
        self.link = link
        self.id = id
        self.name = name
        self.npub = npub
        serial = read["serial"].string ?? ""
        mixed = read["mixed"].isTrue
        glaux = read["glaux"].string ?? ""
        i2p = read["i2p"].isTrue
        relays = read["relays"].array.compactMap(\.string)
        address = Rules.Address(read["address"])
        invited = read["invited"].isTrue
        upgrade = read["upgrade"].isTrue
        legacy = read["legacy"].array.map { Legacy(channel: $0["channel"].string ?? "", name: $0["name"].string ?? "") }
        same = read["same"].isTrue
        merge = read["merge"].string ?? ""
        let saved = read["saved"]
        update = saved.isObject ? Update(order: saved["order"].string ?? "", serial: saved["serial"].string ?? "", changed: saved["changed"].array.compactMap(\.string),
                                         checked: saved["checked"].isTrue, rekeyed: saved["rekeyed"].isTrue, refused: saved["refused"].isTrue) : nil
    }
}

/// The owner's own card as it can be shown now.
public struct MyCard: Sendable, Equatable {
    /// `ready`, `changed`, `missing`, `full`, `revoked`.
    public let state: String
    /// Who can ask for a chat: `any`, `card`, `off`.
    public let mode: String
    public let upgrade: Bool
    public let name: String
    public let grin: Bool
    public let i2p: Bool
    public let relays: [String]
    /// The card itself; only of a `ready` one.
    public let link: String?
    /// Names the invitation code in the link, to replace that one and no other.
    public let handle: String?
    public let previousInvalid: Bool

    init(_ read: JSONValue) {
        state = read["state"].string ?? ""
        mode = read["mode"].string ?? ""
        upgrade = read["upgrade"].isTrue
        name = read["name"].string ?? ""
        grin = read["grin"].isTrue
        i2p = read["i2p"].isTrue
        relays = read["relays"].array.compactMap(\.string)
        link = read["link"].filled
        handle = read["handle"].filled
        previousInvalid = read["previous_invalid"].isTrue
    }
}

/// Everything about being asked for a chat.
public struct Requests: Sendable, Equatable {
    public struct Incoming: Sendable, Equatable, Identifiable {
        public let id: String
        public let npub: String
        public let name: Rules.Shown
        public let text: String
        public let address: Rules.Address?
    }

    public struct Outgoing: Sendable, Equatable, Identifiable {
        public let npub: String
        /// `queued`, `sent`, `accepted`.
        public let state: String
        public var id: String { npub }
    }

    /// A signed card, or the answer to the owner's own.
    public struct Introduction: Sendable, Equatable, Identifiable {
        public let id: String
        public let isReply: Bool
        public let name: String
    }

    /// There is a message key, and the wallet answered.
    /// Who came by the owner's own link, until the owner has seen it.
    public struct Newcomer: Sendable, Equatable, Identifiable {
        public let key: String
        public let name: String
        public var id: String { key }
    }

    /// Several people came by a link made for one.
    public struct Doubt: Sendable, Equatable, Identifiable {
        public struct Claimant: Sendable, Equatable, Identifiable {
            public let key: String
            public let name: String?
            /// Payments from this one wait for the answer.
            public let held: Bool
            public var id: String { key }
        }
        public let id: String
        /// In the order of arrival.
        public let people: [Claimant]
        /// So many that the link was published: it is nobody's.
        public let many: Bool
    }

    public let ready: Bool
    public let mode: String?
    public let incoming: [Incoming]
    public let outgoing: [Outgoing]
    public let introductions: [Introduction]
    public let newcomers: [Newcomer]
    public let doubts: [Doubt]
    public let blocked: [String]
    public let blockedContacts: Set<String>

    init(_ read: JSONValue) {
        ready = read["ready"].isTrue
        mode = read["mode"].filled
        incoming = read["incoming"].array.compactMap { row in
            guard let id = row["id"].filled, let npub = row["npub"].filled else { return nil }
            return Incoming(id: id, npub: npub, name: Rules.Shown(row["name"]), text: row["text"]["text"].string ?? "", address: Rules.Address(row["address"]))
        }
        outgoing = read["outgoing"].array.compactMap { row in
            guard let npub = row["npub"].filled, let state = row["state"].filled else { return nil }
            return Outgoing(npub: npub, state: state)
        }
        introductions = read["introductions"].array.compactMap { row in
            guard let id = row["id"].filled, let name = row["name"].filled else { return nil }
            return Introduction(id: id, isReply: row["reply"].isTrue, name: name)
        }
        newcomers = read["welcomed"].array.compactMap { row in
            guard let key = row["key"].filled, let name = row["name"].filled else { return nil }
            return Newcomer(key: key, name: name)
        }
        doubts = read["doubts"].array.compactMap { row in
            guard let id = row["id"].filled else { return nil }
            let people = row["people"].array.compactMap { one in one["key"].filled.map { Doubt.Claimant(key: $0, name: one["name"].filled, held: one["held"].isTrue) } }
            return Doubt(id: id, people: people, many: row["many"].isTrue)
        }
        blocked = read["blocked"].array.compactMap(\.string)
        blockedContacts = Set(read["blocked_contacts"].array.compactMap(\.string))
    }

    public static let none = Requests(.null)
}

/// A person saved by a signed card, and the channels of that card.
public struct SavedPerson: Sendable, Equatable, Identifiable {
    public let id: String
    public let name: String
    public let serial: String

    init?(_ read: JSONValue) {
        guard let id = read["id"].filled, let name = read["name"].filled, let serial = read["serial"].filled else { return nil }
        self.id = id
        self.name = name
        self.serial = serial
    }
}

public struct PersonRoutes: Sendable, Equatable {
    public let person: SavedPerson
    /// The six words were compared.
    public let checked: Bool
    public let moved: Bool
    /// Another contact holds one of these keys: nothing is written over it.
    public let conflict: Bool
    public let nostr: String
    public let glaux: String
    public let nostrActive: Bool
    public let glauxActive: Bool
    public let canAddGlaux: Bool
}

/// An old card, or only a key and an address: it fills the form of a contact.
public struct PlainCard: Sendable, Equatable {
    public let npub: String
    public let key: String
    public let name: String
    public let address: Rules.Address?
    /// Goes with a request to this very key and nowhere else.
    public let invite: String?
}

extension Rules {
    public enum PastedCard: Sendable, Equatable {
        case signed(String)
        case plain(PlainCard)
    }

    /// `RuleError` `not_a_card` or `other_network` for anything else.
    public static func card(_ text: String, network: Network) throws -> PastedCard {
        let read = try call("card.read", ["text": .string(text), "network": .string(network.rawValue)])
        if let link = read["signed"].filled { return .signed(link) }
        guard let npub = read["npub"].filled, let key = read["key"].filled else { throw RuleError("not_a_card") }
        return .plain(PlainCard(npub: npub, key: key, name: read["name"].string ?? "", address: Address(read["address"]), invite: read["invite"].filled))
    }
}

/// Signed cards, requests to chat and the message key. A link can carry an
/// invitation, so it goes to the wallet the way a password does.
extension Wallet {
    private func link(_ link: String, _ field: String = "link") -> Secret { Secret(field, SecretBytes(link)) }
    private func word(_ password: SecretBytes?) -> [Secret] { password.map { [Secret("password", $0)] } ?? [] }

    // ----- a card somebody gave

    /// Checks a card. Nothing is saved and nobody is told.
    public func review(card: String, network: Network) async throws -> ContactCard {
        let answer = try await host.call("host.contact_v2.preview", secrets: [link(card)])
        guard let read = ContactCard(try Rules.call("card.review", ["answer": answer, "network": .string(network.rawValue)]), link: card) else { throw RuleError("card_unreadable") }
        return read
    }

    public struct Added: Sendable, Equatable {
        /// The owner's own card is on its way to them.
        public let queued: Bool
        /// The two can write to and pay each other now.
        public let connected: Bool
        /// The saved contact keeps another address than the card names.
        public let addressBehind: Bool
        /// The six words were compared before, and the mark stays.
        public let checked: Bool
        /// Nothing was done: no card says yet how the owner is called.
        public let asksName: Bool

        init(_ answer: JSONValue) {
            asksName = answer["state"].string == "name"
            queued = answer["queued"].isTrue
            connected = answer["connected"].isTrue
            addressBehind = answer["address_behind"].isTrue
            checked = answer["checked"].isTrue
        }
    }

    /// Adds the person of a card. `sharing`: they get the owner's card back,
    /// which the wallet keeps; `name` signs the first one. `code`: an
    /// invitation given separately.
    public func add(_ card: ContactCard, sharing: Bool, name: String?, code: String) async throws -> Added {
        var secrets = [link(card.link)]
        if sharing && !code.isEmpty { secrets.append(link(code, "code")) }
        let answer = try await host.call("host.contact_v2.add", ["confirm_add": true, "introduce": .bool(sharing), "name": JSONValue(name)], secrets: secrets, wait: .slow)
        let said = Added(answer)
        guard answer["added"].isTrue || said.asksName else { throw RuleError("unconfirmed_contact") }
        return said
    }

    /// The owner's card with a code of its own, or why there is none.
    public struct Given: Sendable, Equatable {
        /// `ready`, `name`, `off`, `time`, `full`, `unavailable`.
        public let state: String
        public let link: String?
        /// Seconds the code proves who came.
        public let lasts: UInt64
    }

    /// A link for one person, or a code for one who stands here. Each call is
    /// another person: one link given to two makes each doubt the other.
    public func give(inPerson: Bool, name: String?) async throws -> Given {
        let answer = try await host.call("host.contact_v2.share", ["purpose": inPerson ? "meeting" : "link", "name": JSONValue(name)], wait: .slow)
        let read = try Rules.call("card.given", ["answer": answer])
        return Given(state: read["state"].string ?? "unavailable", link: read["link"].filled, lasts: read["lasts"].uint ?? 0)
    }

    /// The owner has seen that this one came by a link.
    public func saw(_ newcomer: Requests.Newcomer) async throws -> Requests {
        try await requests(["action": "welcomed", "key": .string(newcomer.key)])
    }

    /// Who a link was made for, where several came by it; `nil`: none of them.
    /// The answer is about those who were shown.
    public func settle(_ doubt: Requests.Doubt, _ whose: Requests.Doubt.Claimant?) async throws -> Requests {
        try await requests(["action": "whose", "id": .string(doubt.id), "who": .string(whose?.key ?? "nobody"), "shown": JSONValue(UInt64(doubt.people.count))])
    }

    /// Saves a card after both sides scanned each other's, in person.
    /// `linking`: the owner agreed to link it with the contacts shown.
    public func acceptInPerson(_ card: ContactCard, upgrade: Bool, linking: Bool, password: SecretBytes?) async throws -> Added {
        let answer = try await host.call("host.contact_v2.accept_qr", ["confirm_mutual": true, "confirm_upgrade": .bool(card.upgrade && upgrade)],
                                         secrets: [link(card.link), link(linking ? card.merge : "", "merge_token")] + word(password), wait: .slow)
        guard answer["accepted"].isTrue, answer["id"].string == card.id else { throw RuleError("unconfirmed_contact") }
        return Added(answer)
    }

    /// Says yes or no to a card that came as a request, or as an answer.
    /// The password is asked only where the profile has no book of its own yet.
    public func decide(_ introduction: Requests.Introduction, card: ContactCard, name: String?, accept: Bool, upgrade: Bool, linking: Bool, password: SecretBytes?) async throws -> Added {
        let answer = try await host.call("host.contact_v2.decide", [
            "id": .string(introduction.id), "accept": .bool(accept), "confirm_upgrade": .bool(accept && card.upgrade && upgrade), "name": JSONValue(name),
        ], secrets: [link(card.link), link(accept && linking ? card.merge : "", "merge_token")] + word(password), wait: .slow)
        let said = Added(answer)
        guard answer["accepted"].bool == accept || (accept && said.asksName) else { throw RuleError("unconfirmed_contact") }
        return said
    }

    /// The link of a card that waits, by the stable id of its request.
    public func link(of introduction: Requests.Introduction) async throws -> String {
        let rows = try await host.call("host.contact_v2.inbox")["incoming"].array
        guard let found = rows.first(where: { $0["id"].string == introduction.id && $0["reply"].bool == introduction.isReply }), let link = found["link"].filled else {
            throw RuleError("request_gone")
        }
        return link
    }

    // ----- the owner's own card

    private func mine(_ answer: JSONValue, publicly: Bool) throws -> MyCard {
        MyCard(try Rules.call("card.mine", ["answer": answer, "public": .bool(publicly)]))
    }

    public func myCard(publicly: Bool) async throws -> MyCard {
        try mine(await host.call("host.contact_v2.show", ["audience": .string(publicly ? "public" : "personal")]), publicly: publicly)
    }

    /// Replaces the code of the personal card. The old one stops working.
    public func newInvitation(replacing handle: String) async throws -> MyCard {
        try mine(await host.call("host.contact_v2.show", ["audience": "personal", "new_invitation": true, "expected_handle": .string(handle)]), publicly: false)
    }

    /// An ordinary card with a code of its own, good for so many requests;
    /// `nil`: for any number. Other cards and codes stay as they are.
    public func limitedCard(name: String, npub: String, address: Rules.Address?, requests limit: UInt64?, network: Network) async throws -> String {
        let status = try await host.call("host.chat_requests", ["action": "status"])
        guard status["mode"].string == "card", let epoch = status["epoch"].filled else { throw RuleError("card_mode") }
        guard !status["cards_full"].isTrue else { throw RuleError("cards_full") }
        let answer = try await host.call("host.chat_requests", ["action": "issue", "limit": limit.map(JSONValue.unsigned) ?? "unlimited", "epoch": .string(epoch)])
        guard let link = try Rules.call("card.limited", ["answer": answer, "name": .string(name), "npub": .string(npub), "address": .string(address?.full ?? ""),
                                                         "network": .string(network.rawValue)]).string else { throw RuleError("card_unavailable") }
        return link
    }

    public func cardRelays() async throws -> [String] {
        Array(try await host.call("host.contact_v2.relays")["relays"].array.compactMap(\.string).prefix(3))
    }

    public struct CardForm: Sendable, Equatable {
        public var name = ""
        public var relays: [String] = []
        public var grin = true
        public var i2p = false
        public init() {}
    }

    public func issueCard(_ form: CardForm, publicly: Bool, upgrade: Bool, password: SecretBytes?) async throws -> MyCard {
        let answer = try await host.call("host.contact_v2.issue", [
            "name": .string(form.name), "relays": .array(form.relays.map(JSONValue.string)), "audience": .string(publicly ? "public" : "personal"),
            "include_i2p": .bool(form.i2p && !publicly), "include_grin": .bool(form.grin), "confirm_upgrade": .bool(upgrade),
        ], secrets: word(password), wait: .slow)
        return try mine(answer, publicly: publicly)
    }

    // ----- people saved by a signed card

    public func savedPeople(password: SecretBytes) async throws -> (people: [SavedPerson], truncated: Bool) {
        let answer = try await host.call("host.contact_v2.list", secrets: [Secret("password", password)], wait: .slow)
        let read = try Rules.call("card.people", ["answer": answer])
        return (read["people"].array.compactMap(SavedPerson.init), read["truncated"].isTrue)
    }

    public func routes(of id: String, password: SecretBytes) async throws -> PersonRoutes {
        let answer = try await host.call("host.contact_v2.routes", ["id": .string(id)], secrets: [Secret("password", password)], wait: .slow)
        let read = try Rules.call("card.routes", ["answer": answer, "id": .string(id)])
        guard let person = SavedPerson(read) else { throw RuleError("card_unreadable") }
        return PersonRoutes(person: person, checked: read["checked"].isTrue, moved: read["moved"].isTrue, conflict: read["conflict"].isTrue, nostr: read["nostr"].string ?? "",
                            glaux: read["glaux"].string ?? "", nostrActive: read["active_nostr"].isTrue, glauxActive: read["active_glaux"].isTrue, canAddGlaux: read["can_enable_glaux"].isTrue)
    }

    public func personWords(_ id: String, password: SecretBytes) async throws -> [String] {
        let words = try await host.call("host.contact_v2.words", ["id": .string(id)], secrets: [Secret("password", password)], wait: .slow)["words"].array.compactMap(\.string)
        guard words.count == 6, words.allSatisfy({ (1...16).contains($0.count) && $0.allSatisfy { $0.isASCII && $0.isLowercase } }) else { throw RuleError("no_words") }
        return words
    }

    /// The verdict is on the very words that were shown.
    public func compared(_ id: String, words: [String], match: Bool, password: SecretBytes) async throws {
        let answer = try await host.call("host.contact_v2.compare", ["id": .string(id), "words": .array(words.map(JSONValue.string)), "confirmed": .bool(match)],
                                         secrets: [Secret("password", password)], wait: .slow)
        guard answer["checked"].bool == match else { throw RuleError("unconfirmed_contact") }
    }

    /// Makes a channel of a saved card a working contact.
    public func enable(_ person: SavedPerson, glaux: Bool, password: SecretBytes) async throws {
        let params: JSONValue = ["id": .string(person.id), "serial": .string(person.serial), "confirm_enable": true]
        let secrets = [Secret("password", password)]
        let answer: JSONValue
        if glaux {
            answer = try await host.call("host.contact_v2.enable_glaux", params, secrets: secrets, wait: .slow)
        } else {
            answer = try await host.call("host.contact_v2.enable_nostr", params, secrets: secrets, wait: .slow)
        }
        guard answer["enabled"].isTrue else { throw RuleError("unconfirmed_contact") }
    }

    // ----- moving to another wallet

    private static func isKey(_ text: String) -> Bool { text.utf8.count == 64 && text.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) } }

    public func identity(password: SecretBytes, network: Network) async throws -> String {
        let answer = try await host.call("host.contact_v2.identity", secrets: [Secret("password", password)], wait: .slow)
        guard let id = answer["id"].string, Self.isKey(id), answer["network"].string == network.rawValue else { throw RuleError("move_unreadable") }
        return id
    }

    public struct Move: Sendable, Equatable {
        public let from: String
        public let to: String
        /// The offer of the old wallet, or both signatures.
        let record: String
        /// For somebody else's move: the new card and the saved contact.
        public let card: ContactCard?
        public let contact: String?
        public let compared: Bool
    }

    /// In the old wallet: an offer to the identity of the new one.
    public func reviewMove(to target: String, password: SecretBytes, network: Network) async throws -> Move {
        let own = try await identity(password: password, network: network)
        guard Self.isKey(target), target != own else { throw RuleError("move_unreadable") }
        return Move(from: own, to: target, record: "", card: nil, contact: nil, compared: false)
    }

    /// In the new wallet: an offer made to this very identity.
    public func review(offer: String, password: SecretBytes, network: Network) async throws -> Move {
        let own = try await identity(password: password, network: network)
        guard offer.utf8.count == 188 else { throw RuleError("move_unreadable") }
        let answer = try await host.call("host.contact_v2.inspect_move", secrets: [link(offer, "offer")])
        guard let from = answer["from"].string, Self.isKey(from), answer["to"].string == own, from != own else { throw RuleError("move_unreadable") }
        return Move(from: from, to: own, record: offer, card: nil, contact: nil, compared: false)
    }

    /// Of a contact: the new card and both signatures. `RuleError`
    /// `move_of_nobody` when no contact here has the old identity.
    public func review(movedCard card: String, record: String, network: Network) async throws -> Move {
        guard record.utf8.count == 274 else { throw RuleError("move_unreadable") }
        let answer = try await host.call("host.contact_v2.preview", secrets: [link(card), link(record, "record")], wait: .slow)
        let read = try Rules.call("card.move", ["answer": answer, "network": .string(network.rawValue)])
        guard let from = read["from"].string, let to = read["to"].string, let shown = ContactCard(read, link: card) else { throw RuleError("move_unreadable") }
        guard let name = read["known"]["name"].filled else { throw RuleError("move_of_nobody") }
        return Move(from: from, to: to, record: record, card: shown, contact: name, compared: read["known"]["checked"].isTrue)
    }

    /// Signs what was reviewed, and nothing else. Gives the text to pass on.
    public func sign(_ move: Move, password: SecretBytes) async throws -> String {
        let params: JSONValue = ["from": .string(move.from), "to": .string(move.to), "confirm_identity_only": true]
        let text: String?
        if move.record.isEmpty {
            text = try await host.call("host.contact_v2.propose_move", params, secrets: [Secret("password", password)], wait: .slow)["offer"].string
        } else {
            text = try await host.call("host.contact_v2.countersign_move", params, secrets: [link(move.record, "offer"), Secret("password", password)], wait: .slow)["record"].string
        }
        guard let text, text.utf8.count == (move.record.isEmpty ? 188 : 274) else { throw RuleError("move_unreadable") }
        return text
    }

    public func apply(_ move: Move, password: SecretBytes) async throws {
        guard let card = move.card else { throw RuleError("move_unreadable") }
        let answer = try await host.call("host.contact_v2.apply_move", ["confirm_move": true],
                                         secrets: [link(card.link), link(move.record, "record"), Secret("password", password)], wait: .slow)
        guard answer["id"].string == move.to, answer["moved"].isTrue, answer["checked"].bool == false else { throw RuleError("unconfirmed_contact") }
    }

    // ----- requests to chat

    public func requests() async throws -> Requests { try await requests(["action": "status"]) }

    private func requests(_ params: JSONValue, secrets: [Secret] = []) async throws -> Requests {
        Requests(try Rules.call("card.requests", ["answer": await host.call("host.chat_requests", params, secrets: secrets)]))
    }

    /// Who may ask. Requests that wait are cleared by a change; the owner
    /// agrees to those that were shown.
    public func setRequests(_ mode: String, clearing shown: [Requests.Incoming]) async throws -> Requests {
        try await requests(["action": "mode", "mode": .string(mode), "confirmed_incoming": .array(shown.map { .string($0.id) })])
    }

    public func revokeInvitations() async throws -> Requests { try await requests(["action": "rotate"]) }

    public enum Answer: String, Sendable { case accept, decline, block }

    public func answer(_ request: Requests.Incoming, _ answer: Answer) async throws -> Requests {
        try await requests(["action": .string(answer.rawValue), "id": .string(request.id)])
    }

    public func unblock(sender npub: String) async throws -> Requests { try await requests(["action": "unblock", "npub": .string(npub)]) }

    /// Both channels of a linked contact go together; `peer` says which one
    /// was shown as linked, so that a link made meanwhile is noticed.
    public func block(contact key: String, peer: String?, _ on: Bool) async throws -> Requests {
        try await requests(["action": .string(on ? "block-contact" : "unblock-contact"), "key": .string(key), "peer": .string(peer ?? "")])
    }

    /// Asks the person of an old card for a chat. The invitation belongs to
    /// the key of that card.
    public func askForChat(_ card: PlainCard, alias: String, name: String, text: String, sharingAddress: Bool) async throws -> Requests {
        try await requests([
            "action": "send", "npub": .string(card.npub), "name": .string(name), "text": .string(text), "share_address": .bool(sharingAddress),
            "alias": .string(alias), "address": .string(card.address?.full ?? ""),
        ], secrets: [link(card.invite ?? "", "code")])
    }

    // ----- the message key

    /// The secret message key. Whoever has it reads and writes as the owner.
    public func messageKey(password: SecretBytes) async throws -> String {
        guard let key = try await host.call("host.identity.export", secrets: [Secret("password", password)], wait: .slow)["nsec"].string, key.hasPrefix("nsec1") else {
            throw RuleError("no_key")
        }
        return key
    }

    /// Puts a key of another wallet in place of this one's; gives its public form.
    public func bringMessageKey(_ key: SecretBytes, password: SecretBytes) async throws -> String? {
        try await host.call("host.identity.import", secrets: [Secret("password", password), Secret("nsec", key)], wait: .slow)["npub"].filled
    }
}
