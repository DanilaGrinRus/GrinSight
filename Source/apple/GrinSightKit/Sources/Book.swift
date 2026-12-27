import Foundation

/// The contact book as a file. Both windows write and read the same text.
public struct ContactBook: Sendable {
    /// Lines for the payments of a conversation, as the screen says them.
    public struct Line: Sendable {
        let out: Bool
        let at: Date
        let text: String
        public init(out: Bool, at: Date, text: String) {
            self.out = out
            self.at = at
            self.text = text
        }
    }

    /// What a file held and what came of it.
    public struct Taken: Sendable, Equatable {
        public var added = 0
        public var had = 0
        public var messages: UInt64 = 0
        /// The file holds a message key: `true` when it was put into this wallet.
        public var key: Bool?
        /// Settings in the file; this window takes none of them.
        public var settings: UInt64 = 0
    }

    /// The wallet stopped in the middle. What was done before that stays.
    public struct Stopped: Error {
        public let taken: Taken
        public let why: any Error
    }

    /// The most a file may hold.
    public static let most = 16 * 1024 * 1024

    /// `nil`: the text could not be looked at.
    public static func isSealed(_ text: String) -> Bool? { (try? Rules.call("book.sealed", ["text": .string(text)])).map { !$0.isNull } }
}

/// A copy of the contact cards on Nostr, sealed by keys of the recovery words.
public struct NostrCopy: Sendable, Equatable {
    public let isOn: Bool
    /// `idle`, `saved`, `waiting`, `looking`, `writing`, `erasing`, `off`,
    /// `found`, `none`, `unreadable`, `failed`, `tor`, `too_many`.
    public let state: String
    /// Contacts in the copy that are not in the book.
    public let found: UInt64
    public let savedAt: Date?
    public let foundAt: Date?

    init?(_ read: JSONValue) {
        guard let on = read["enabled"].bool, let state = read["state"].string, let found = read["found"].uint else { return nil }
        let date = { (key: String) in read[key].uint.flatMap { $0 > 0 ? Date(timeIntervalSince1970: TimeInterval($0)) : nil } }
        isOn = on
        self.state = state
        self.found = found
        savedAt = date("saved_at")
        foundAt = date("found_at")
    }
}

extension Wallet {
    /// The text of the book. `payments`: the lines of each contact's
    /// payments by its key; `nil`: no conversations go along. With a password the wallet
    /// seals it piece by piece.
    public func book(contacts: [Contact], own: (name: String, npub: String, address: String)?, payments: [String: [ContactBook.Line]]?, network: Network,
                     password: SecretBytes?) async throws -> String {
        let listed = try await host.call("paycore.contacts.list")["contacts"].array
        var rows: [JSONValue] = []
        for contact in contacts where !contact.isGlaux {
            guard let npub = contact.npub, !npub.isEmpty else { continue }
            guard let stored = listed.first(where: { $0["key"].string == contact.key }) else { throw RuleError("contacts_changed") }
            var row: [String: JSONValue] = ["name": .string(contact.rawName), "npub": .string(npub), "address": .string(contact.address?.full ?? ""), "chat_only": .bool(stored["chat_only"].isTrue)]
            if let payments {
                row["messages"] = try await host.call("paycore.messages.list", ["key": .string(contact.key)])["messages"]
                row["payments"] = .array((payments[contact.key] ?? []).map { line -> JSONValue in ["dir": .string(line.out ? "out" : "in"), "at": .unsigned(Self.seconds(line.at)), "text": .string(line.text)] })
            }
            rows.append(.object(row))
        }
        guard !rows.isEmpty || own != nil else { throw RuleError("book_empty") }
        let card: JSONValue = own.map { own -> JSONValue in ["name": .string(own.name), "npub": .string(own.npub), "address": .string(own.address)] } ?? .null
        let pieces = try Rules.call("book.write", ["network": .string(network.rawValue), "own": card, "contacts": .array(rows)])["pieces"].array.compactMap(\.string)
        guard let password else { return pieces.joined() }
        var sealed: [JSONValue] = []
        for (index, piece) in pieces.enumerated() {
            let reply = try await host.call("host.book.seal", ["index": .unsigned(UInt64(index)), "last": .bool(index + 1 == pieces.count)],
                                            secrets: [Secret("text", SecretBytes(piece)), Secret("password", password.copy())], wait: .slow)
            guard let part = reply["piece"].filled else { throw HostError.gone }
            sealed.append(.string(part))
        }
        guard let file = try Rules.call("book.join", ["pieces": .array(sealed)]).string else { throw RuleError("internal") }
        return file
    }

    /// Brings a book back. Contacts the wallet has stay as they are; messages
    /// come back as history and are never sent. A message key in the file takes
    /// the place of the wallet's own only with `walletPassword`. `unnamed`: the
    /// name of a contact without one, its number in the place of `{}`.
    public func take(book text: String, password: SecretBytes?, walletPassword: SecretBytes?, shown: [String], network: Network, unnamed: String) async throws -> ContactBook.Taken {
        var open = text
        let sealed = try Rules.call("book.sealed", ["text": .string(text)])
        if !sealed.isNull {
            guard let password else { throw RuleError("book_password") }
            open = ""
            for (index, part) in sealed.array.enumerated() {
                let reply = try await host.call("host.book.open", ["piece": part, "index": .unsigned(UInt64(index)), "last": .bool(index + 1 == sealed.array.count)],
                                                secrets: [Secret("password", password.copy())], wait: .slow)
                guard let piece = reply["text"].string else { throw HostError.gone }
                open += piece
            }
        }
        let read = try Rules.call("book.read", ["text": .string(open), "network": .string(network.rawValue), "shown": .array(shown.map(JSONValue.string))])
        var taken = ContactBook.Taken()
        taken.settings = read["settings"].uint ?? 0
        var cards = read["cards"].array
        do {
            var own: String?
            if let key = read["key"].filled {
                guard !sealed.isNull else { throw RuleError("book_open_key") }
                if let walletPassword {
                    // the wallet says which key it has from now on
                    own = try await host.call("host.identity.import", secrets: [Secret("password", walletPassword.copy()), Secret("nsec", SecretBytes(key))], wait: .slow)["npub"].filled
                    guard own != nil else { throw HostError.gone }
                    taken.key = true
                } else {
                    // the card waits together with its key: as a contact it would stand in the way of the key
                    if let index = read["own"].uint.flatMap({ Int(exactly: $0) }), cards.indices.contains(index) { cards.remove(at: index) }
                    taken.key = false
                }
            }
            if own == nil, !cards.isEmpty { own = try await host.call("paycore.identity.get")["npub"].filled }
            if let own { cards.removeAll { $0["npub"].string == own } }
            guard cards.count <= 500 else { throw RuleError("book_full") }
            for card in cards {
                var params = card.object ?? [:]
                if params["name"] == nil { params["name"] = .string(unnamed.replacingOccurrences(of: "{}", with: String(taken.added + 1))) }
                if try await host.call("paycore.contacts.add", .object(params))["added"].isTrue { taken.added += 1 } else { taken.had += 1 }
            }
            for thread in read["threads"].array {
                for batch in thread["batches"].array {
                    guard let added = try await host.call("paycore.messages.archive", ["key": thread["key"], "items": batch], wait: .slow)["added"].uint else { throw HostError.gone }
                    taken.messages += added
                }
            }
            return taken
        } catch {
            if taken.added > 0 || taken.key == true { throw ContactBook.Stopped(taken: taken, why: error) }
            throw error
        }
    }

    // ----- two channels of one person

    /// Two records of one person, or no longer. Both addresses are the ones on
    /// the screen: the wallet refuses when either has changed since.
    public func link(_ nostr: Contact, _ glaux: Contact, _ together: Bool) async throws {
        guard !nostr.isGlaux, glaux.isGlaux, nostr.addressKey == nil || glaux.addressKey == nil || nostr.addressKey == glaux.addressKey else { throw RuleError("other_address") }
        _ = try await host.call("paycore.contacts.link", ["nostr": .string(nostr.key), "glaux": .string(glaux.key), "linked": .bool(together),
                                                         "nostr_address": JSONValue(nostr.addressKey), "glaux_address": JSONValue(glaux.addressKey)])
    }

    // ----- a copy on Nostr

    public enum CopyAction: String, Sendable { case status, on, off, look, restore }

    /// `on` and `off` are what the owner agreed to on the page that says what it means.
    public func nostrCopy(_ action: CopyAction) async throws -> NostrCopy {
        guard let copy = NostrCopy(try await host.call("host.board.backup", ["action": .string(action.rawValue), "confirmed": .bool(action == .on || action == .off)])) else { throw RuleError("internal") }
        return copy
    }

    // ----- GlauxMail in a conversation of the board

    /// Takes the invitation of somebody who writes there. Gives the name it was
    /// saved under when another contact looks the same.
    public func acceptMail(_ line: Dialog.Line, listing: Listing, dialog: Dialog) async throws -> String? {
        let done = try await host.call("host.board.accept_glaux", ["id": .string(listing.id), "thread": .string(dialog.id), "message_id": .string(line.id)], wait: .slow)
        return done["saved_as"].filled
    }

    /// An invitation for one day. `route` is the one that was on the screen.
    public func offerMail(_ route: Mail.Route, listing: Listing, dialog: Dialog, agreed: Bool) async throws {
        _ = try await host.call("host.board.glaux_offer", ["id": .string(listing.id), "thread": .string(dialog.id), "expected_route": .string(route.rawValue),
                                                          "ip_confirmed": .bool(route != .i2p), "direct_confirmed": .bool(agreed)], wait: .slow)
    }
}

extension Rules {
    public struct Run: Sendable, Equatable {
        public let row: Int
        public let from: Int
        public let length: Int
    }

    /// The names a listing can carry, and the picture of one on 20 by 20 dots.
    public static func listingIcons() -> [String] { (try? call("board.icons"))?.array.compactMap(\.string) ?? [] }

    public static func listingIcon(_ name: String) -> [Run] {
        ((try? call("board.icon", ["name": .string(name)]))?.array ?? []).compactMap { run in
            guard let row = run[0].uint, let from = run[1].uint, let length = run[2].uint, row < 20, from + length <= 20 else { return nil }
            return Run(row: Int(row), from: Int(from), length: Int(length))
        }
    }
}
