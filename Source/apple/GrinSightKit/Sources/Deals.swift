import Foundation

/// What was agreed in a conversation of the board, and the payment it was paid
/// with. The owner's own note: nothing of it goes to the other side.
public struct Deal: Sendable, Equatable, Identifiable {
    /// A payment of the wallet that could be the one of the deal.
    public struct Offer: Sendable, Equatable, Identifiable {
        public let id: String
        public let made: UInt64?
        public let block: UInt64?
    }

    public let id: String
    public let number: UInt64
    public let listing: String
    public let thread: String
    public let title: String
    public let terms: String
    let nano: String
    public let amountText: String
    public let pays: Bool
    public let at: Date
    public let payment: String?
    public let standing: Standing
    public let offers: [Offer]

    init?(_ row: JSONValue) {
        guard let id = row["id"].filled, let number = row["number"].uint, let nano = row["amount"].filled, let amount = row["amount_text"].filled else { return nil }
        self.id = id
        self.number = number
        self.nano = nano
        amountText = amount
        listing = row["listing"].string ?? ""
        thread = row["thread"].string ?? ""
        title = row["title"].string ?? ""
        terms = row["terms"].string ?? ""
        pays = row["pays"].isTrue
        at = Date(timeIntervalSince1970: TimeInterval(row["at"].uint ?? 0))
        payment = row["payment"].filled
        standing = Standing(row)
        offers = row["offers"].array.compactMap { offer in
            offer["id"].filled.map { Offer(id: $0, made: offer["made"].uint, block: offer["block"].uint) }
        }
    }

    public var amount: Rules.Amount { Rules.Amount(nano: nano, text: amountText) }
}

/// What the owner looks for on the board, kept on this computer only.
public struct BoardSearch: Sendable, Equatable, Hashable {
    public var words: String
    public var place: String
    /// As the other window writes it: `sell`, `buy`, `trade`, `services`, `jobs`, or empty.
    public var category: String
    /// The newest listing seen by it, in seconds.
    public var seen: UInt64

    public init(words: String, place: String, category: String, seen: UInt64 = 0) {
        self.words = words
        self.place = place
        self.category = category
        self.seen = seen
    }

    public func fits(_ listing: Wallet.Listing) -> Bool {
        let has = { (text: String, part: String) in part.isEmpty || text.localizedCaseInsensitiveContains(part) }
        return (category.isEmpty || listing.kind == category) && has(listing.title + " " + listing.text + " " + listing.place + " " + listing.tags, words)
            && has(listing.place, place)
    }

    public func isSame(_ other: BoardSearch) -> Bool { words == other.words && place == other.place && category == other.category }

    /// How many listings came since the owner last looked, and the newest.
    public func fresh(_ rows: [Wallet.Listing]) -> (count: Int, newest: UInt64) {
        rows.filter { !$0.external && fits($0) }.reduce((0, seen)) { ($0.0 + ($1.created > seen ? 1 : 0), max($0.1, $1.created)) }
    }
}

/// A listing begun and not published, as it was typed. Both windows keep it.
public struct StoredDraft: Sendable, Equatable {
    public var title = ""
    public var text = ""
    public var category = "sell"
    public var price = ""
    public var place = ""
    public var tags = ""
    /// The name of the picture; empty: none was chosen.
    public var icon = ""
    /// This window does not change it and does not lose it.
    var negotiable = false

    public init() {}

    init?(_ value: JSONValue) {
        guard value.isObject else { return nil }
        title = value["title"].string ?? ""
        text = value["text"].string ?? ""
        category = value["category"].filled ?? "sell"
        price = value["price"].string ?? ""
        place = value["place"].string ?? ""
        tags = value["tags"].string ?? ""
        icon = value["icon"].string ?? ""
        negotiable = value["negotiable"].isTrue
    }

    /// An own listing that is off the board, to be published as a new one.
    public init(again listing: Wallet.Listing) {
        title = listing.title
        text = listing.text
        category = listing.kind
        price = (listing.priceText ?? "").replacingOccurrences(of: "\u{202F}", with: "")
        place = listing.place
        icon = listing.icon
        tags = listing.tags.replacingOccurrences(of: "#", with: "").split(separator: " ").joined(separator: ",")
    }

    /// The listing as the board takes it.
    public func listing() throws -> Wallet.Draft {
        var listing = Wallet.Draft()
        listing.title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        listing.text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        listing.category = Wallet.Listing.boardName(ofKind: category)
        if !price.trimmingCharacters(in: .whitespaces).isEmpty { listing.price = try Rules.amount(typed: price) }
        listing.place = place.trimmingCharacters(in: .whitespacesAndNewlines)
        for tag in tags.lowercased().split(whereSeparator: { $0 == "," || $0 == "#" || $0.isWhitespace }).map(String.init)
        where tag != "grin" && tag != "grinsight" && tag != "grinsightlink" && !listing.tags.contains(tag) {
            // the board refuses the whole listing for one such tag, and only later
            guard tag.unicodeScalars.count <= 32, tag.allSatisfy({ $0 == "-" || $0 == "_" || $0.isNumber || $0.isLetter }) else {
                throw HostError.refused(name: "invalid_params", code: 0, reason: "")
            }
            listing.tags.append(tag)
        }
        listing.icon = icon
        return listing
    }

    public var isEmpty: Bool { (title + text).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
}

/// Everything the owner noted about the board.
public struct DealBook: Sendable, Equatable {
    public let deals: [Deal]
    /// Own listings withdrawn because the thing was sold.
    public let sold: Set<String>
    public let searches: [BoardSearch]
    public let draft: StoredDraft?
}

extension Wallet.Listing {
    /// The kind by the names both windows use; the board has two of its own.
    public var kind: String { category == "swap" ? "trade" : category == "work" ? "jobs" : category }

    public static func boardName(ofKind kind: String) -> String { kind == "trade" ? "swap" : kind == "jobs" ? "work" : kind }
}

extension Rules {
    /// Who pays by the kind of a listing. For a trade the owner chooses.
    public static func pays(_ listing: Wallet.Listing) -> Bool {
        (try? call("sale.pays_by", ["category": .string(listing.kind), "own": .bool(listing.own)]))?.isTrue ?? false
    }
}

extension Wallet {
    public func deals(history: History) async throws -> DealBook {
        let read = try await list("host.deals.list", rows: "deals")
        let deals = try Rules.call("sale.deals", ["deals": .array(read.rows), "history": history.raw]).array.compactMap(Deal.init)
        let searches = read.first["searches"].array.map {
            BoardSearch(words: $0["words"].string ?? "", place: $0["place"].string ?? "", category: $0["category"].string ?? "", seen: $0["seen"].uint ?? 0)
        }
        return DealBook(deals: deals, sold: Set(read.first["sold"].array.compactMap(\.string)), searches: searches, draft: StoredDraft(read.first["draft"]))
    }

    public func makeDeal(listing: Listing, dialog: Dialog, amount: Rules.Amount, terms: String, pays: Bool) async throws {
        let line = { (text: String, most: Int) in
            String(text.trimmingCharacters(in: .whitespacesAndNewlines).split(whereSeparator: \.isNewline).joined(separator: " ").replacingOccurrences(of: "\t", with: " ").prefix(most))
        }
        let agreed = line(terms, 501)
        guard agreed.unicodeScalars.count <= 500 else { throw RuleError("deal_terms") }
        _ = try await host.call("host.deals.make", [
            "listing": .string(listing.id), "thread": .string(dialog.id), "title": .string(line(listing.title, 200)), "terms": .string(agreed),
            "amount": .string(amount.nano), "pays": .bool(pays),
        ])
    }

    /// The wallet itself holds the payment to the direction and the exact sum.
    public func link(deal: String, payment: String) async throws {
        _ = try await host.call("host.deals.link", ["deal": .string(deal), "payment": .string(payment)], wait: .slow)
    }

    public func unlink(_ deal: Deal) async throws { _ = try await host.call("host.deals.unlink", ["deal": .string(deal.id)]) }
    public func close(_ deal: Deal) async throws { _ = try await host.call("host.deals.close", ["deal": .string(deal.id)]) }

    public func mark(_ listing: Listing, sold: Bool) async throws {
        _ = try await host.call("host.deals.mark", ["listing": .string(listing.id), "sold": .bool(sold)])
    }

    public func keep(searches: [BoardSearch]) async throws {
        _ = try await host.call("host.deals.searches", ["searches": .array(searches.map {
            ["words": .string($0.words), "place": .string($0.place), "category": .string($0.category), "seen": .unsigned($0.seen)]
        })])
    }

    public func keep(draft: StoredDraft?) async throws {
        guard let draft, !draft.isEmpty else {
            _ = try await host.call("host.deals.draft", ["draft": .null])
            return
        }
        _ = try await host.call("host.deals.draft", ["draft": [
            "title": .string(draft.title), "text": .string(draft.text), "category": .string(draft.category), "price": .string(draft.price),
            "negotiable": .bool(draft.negotiable), "place": .string(draft.place), "tags": .string(draft.tags), "icon": .string(draft.icon),
        ]])
    }

    // ----- a conversation of the board

    /// The incoming messages on the screen have been seen.
    public func seen(_ dialog: Dialog, of listing: Listing) async throws {
        let ids = dialog.lines.filter(\.unseen).map { JSONValue.string($0.id) }
        guard !ids.isEmpty else { return }
        _ = try await host.call("host.board.seen", ["id": .string(listing.id), "thread": .string(dialog.id), "messages": .array(ids)])
    }

    /// Lets in the next person who wrote to an own listing; gives the conversation.
    public func admit(_ message: String, to listing: Listing) async throws -> String? {
        try await host.call("host.board.admit_thread", ["id": .string(listing.id), "message_id": .string(message)])["admitted"].filled
    }

    /// Lets a conversation about an own listing go, on the owner's word. With
    /// `block` nothing this sender writes there later is taken either.
    public func removeDialog(_ dialog: String, of listing: Listing, block: Bool = false) async throws {
        _ = try await host.call("host.board.decline_thread", ["id": .string(listing.id), "thread": .string(dialog), "confirmed": .bool(true), "block": .bool(block)])
    }

    /// Turns away the next person who waits, by the message.
    public func turnAway(_ message: String, from listing: Listing, block: Bool = false) async throws {
        _ = try await host.call("host.board.decline_thread", ["id": .string(listing.id), "message_id": .string(message), "confirmed": .bool(true), "block": .bool(block)])
    }

    /// Everybody blocked under an own listing can write there again.
    public func unblockSenders(of listing: Listing) async throws {
        _ = try await host.call("host.board.unblock_senders", ["id": .string(listing.id)])
    }

    /// Saves the person of a card that came in the conversation. The name it
    /// was saved under, when another contact looks the same.
    public func acceptCard(_ line: Dialog.Line, listing: Listing, dialog: Dialog) async throws -> String? {
        let done = try await host.call("host.board.accept_card", ["id": .string(listing.id), "thread": .string(dialog.id), "message_id": .string(line.id)])
        return done["saved_as"].filled
    }

    public func declineCard(_ line: Dialog.Line, listing: Listing, dialog: Dialog) async throws {
        _ = try await host.call("host.board.done", ["id": .string(listing.id), "thread": .string(dialog.id), "message_id": .string(line.id)])
    }

    /// The owner's own card, to this one person.
    public func sendCard(name: String, listing: Listing, dialog: Dialog, agreed: Bool) async throws {
        _ = try await host.call("host.board.contact_card", ["id": .string(listing.id), "thread": .string(dialog.id), "name": .string(name), "direct_confirmed": .bool(agreed)])
    }

    public struct HiddenAuthor: Sendable, Equatable, Identifiable {
        public let id: String
        /// One of the author's listings, or the beginning of the key.
        public let title: String
    }

    private func authors(_ page: JSONValue) -> [HiddenAuthor] {
        page["hidden"].array.compactMap { row in
            guard let id = row["id"].filled, id.utf8.count == 64 else { return nil }
            let title = Rules.clean(row["title"].string ?? "", as: .line).text
            return HiddenAuthor(id: id, title: title.isEmpty || title == id ? String(id.prefix(12)) + "…" + String(id.suffix(8)) : title)
        }
    }

    public func hiddenAuthors() async throws -> [HiddenAuthor] {
        var rows: [HiddenAuthor] = []
        for _ in 0..<64 {
            let page = try await host.call("host.board.hidden", ["offset": .unsigned(UInt64(rows.count))])
            let more = authors(page).filter { author in !rows.contains { $0.id == author.id } }
            rows += more
            if more.isEmpty || UInt64(rows.count) >= page["total"].uint ?? 0 { break }
        }
        return rows
    }

    public func unhide(_ author: HiddenAuthor) async throws { _ = try await host.call("host.board.unhide", ["id": .string(author.id)]) }

    /// Off: replies stay in the conversation and call for nobody.
    public func notify(_ listing: Listing, _ on: Bool) async throws {
        _ = try await host.call("host.board.notifications", ["id": .string(listing.id), "enabled": .bool(on)])
    }

    /// Thirty days more, or the same listing again when no relay took it.
    public func renew(_ listing: Listing, agreed: Bool) async throws {
        _ = try await host.call(listing.retryable ? "host.board.retry" : "host.board.extend", ["id": .string(listing.id), "direct_confirmed": .bool(agreed)])
    }
}
