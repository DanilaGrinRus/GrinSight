import Foundation

/// The state of the payment of an order or a deal. "Paid" is said of the chain
/// and of nothing less; the shared rules say which state it is.
public struct Standing: Sendable, Equatable {
    /// `open`, `reading`, `on_its_way`, `checking`, `gaining`, `paid`, `paid_by`, `closed`, `failed`, `contested`.
    public let code: String
    public let count: UInt64?
    public let of: UInt64?

    init(_ row: JSONValue) {
        code = row["state"].string ?? ""
        count = row["n"].uint
        of = row["of"].uint
    }

    public var isPaid: Bool { code == "paid" || code == "paid_by" }
}

/// An order of the till and its payment.
public struct TillOrder: Sendable, Equatable, Identifiable {
    public let id: String
    public let number: UInt64
    public let amountText: String
    public let comment: String
    public let at: Date
    /// The price in another money, and the rate it was counted by.
    public let worth: String
    public let standing: Standing
    /// A tiny part was added to the sum: another open order asks for the same.
    public let moved: Bool
    /// Money came for it besides its payment, or after it was closed.
    public let late: Bool
    /// The payment that waits at the address for exactly this order.
    public let ask: UInt64?
    public let canReopen: Bool
    public let block: UInt64?
    public let payment: String?

    init?(_ row: JSONValue) {
        guard let id = row["id"].filled, let number = row["number"].uint, let amount = row["amount_text"].filled else { return nil }
        self.id = id
        self.number = number
        amountText = amount
        comment = row["comment"].string ?? ""
        at = Date(timeIntervalSince1970: TimeInterval(row["at"].uint ?? 0))
        worth = row["worth"].string ?? ""
        standing = Standing(row)
        moved = row["moved"].isTrue
        late = row["late"].isTrue
        ask = row["ask"].uint
        canReopen = row["can_open"].isTrue
        block = row["block"].uint
        payment = row["payment"].filled
    }
}

/// What the wallet says of taking payments with nobody at the screen. It is
/// off after every login; the wallet itself turns it off when it is locked.
public struct Taking: Sendable, Equatable {
    public let payouts: Bool
    public let till: Bool
    /// The chain and the route allow it now.
    public let ready: Bool
    public let leastText: String

    init?(_ told: JSONValue) {
        guard told.isObject else { return nil }
        payouts = told["on"].isTrue
        till = told["till"].isTrue
        ready = told["ready"].isTrue
        leastText = Rules.amountText(told["min_amount"]) ?? ""
    }
}

/// What came from a pool.
public struct Payouts: Sendable, Equatable {
    public struct Row: Sendable, Equatable {
        public let amountText: String
        /// About when; `nil` for one the search found, and while catching up.
        public let around: Date?
        /// As `Payment.state` of money found in the chain.
        public let state: String
        public let count: UInt64?
        public let of: UInt64?
        public let settled: Bool
        public let block: UInt64?
        public let output: String
    }

    public let rows: [Row]
    /// `nil` while the wallet has not read up to the tip.
    public let dayText: String?
    public let monthText: String?

    init(_ read: JSONValue) {
        rows = read["rows"].array.compactMap { row in
            guard let amount = row["amount_text"].filled else { return nil }
            return Row(amountText: amount, around: row["at"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }, state: row["state"].string ?? "",
                       count: row["n"].uint, of: row["of"].uint, settled: row["settled"].isTrue, block: row["block"].uint, output: row["commit"].string ?? "")
        }
        dayText = read["day"].filled
        monthText = read["month"].filled
    }
}

/// What a device would bring: an estimate to look at. Empty: not known.
public struct MiningIncome: Sendable, Equatable {
    public let wrong: Bool
    public let day: String
    public let month: String
    public let power: String
    public let breakEven: String
    public let result: String
    public let isLoss: Bool
    public let network: UInt64?
}

/// A request for GRIN in a conversation.
public struct ChatAsk: Sendable, Equatable {
    public let amountText: String
    /// The amount for the send window, nothing rounded.
    public let exact: String
    /// `open`, `cancelled`, `declined`, `matched`, `review`, `archived`.
    public let stand: String
    public let link: String
}

extension Rules {
    /// A price in another money as GRIN, rounded up to a sum a buyer can type.
    public static func price(_ typed: String, rate: String) -> Amount? {
        guard let read = try? call("sale.price", ["typed": .string(typed), "rate": .string(rate)]), let nano = read["nano"].filled, let text = read["text"].filled else { return nil }
        return Amount(nano: nano, text: text)
    }

    /// The smallest payout taken by itself: one GRIN at least.
    public static func least(typed: String) throws -> Amount {
        let read = try call("sale.least", ["text": .string(typed)])
        guard let nano = read["nano"].filled, let text = read["text"].filled else { throw RuleError("internal") }
        return Amount(nano: nano, text: text)
    }

    /// The device as the settings keep it; `nil`: there is nothing to keep.
    public static func rig(_ text: String) -> String? { (try? call("sale.rig", ["text": .string(text)]))?.filled }

    public static func income(speed: String, watts: String, kwh: String, price: String, difficulty: UInt64) -> MiningIncome {
        let told = (try? call("sale.income", ["speed": .string(speed), "watts": .string(watts), "kwh": .string(kwh), "price": .string(price), "difficulty": .unsigned(difficulty)])) ?? .null
        return MiningIncome(wrong: told["wrong"].isTrue, day: told["day"].string ?? "", month: told["month"].string ?? "", power: told["power"].string ?? "",
                            breakEven: told["break_even"].string ?? "", result: told["result"].string ?? "", isLoss: told["loss"].isTrue, network: told["network"].uint)
    }

    static func asks(_ rows: [JSONValue], with contact: Contact, history: History, now: Date) -> [JSONValue] {
        let lines = rows.map { row -> JSONValue in
            ["mine": .bool(row["dir"].string == "out"), "at": row["at"], "text": row["text"], "archived": .bool(row["state"].string == "archived")]
        }
        guard rows.contains(where: { ($0["text"].string ?? "").contains("grinsight:ask") }) else { return [] }
        let transfers = history.payments.filter { $0.contact == contact.key && !$0.cancelled && !$0.nano.isEmpty }.map { payment -> JSONValue in
            ["nano": .string(payment.nano), "at": .unsigned(Wallet.seconds(payment.around ?? now)), "incoming": .bool(payment.incoming),
             "confirmed": .bool(payment.tone == .good)]
        }
        return (try? call("sale.chat", ["lines": .array(lines), "transfers": .array(transfers)]))?.array ?? []
    }
}

extension Wallet {
    /// The orders, the newest first, each with the state of its payment, and
    /// whether a payment waits that is of no order.
    public func orders(history: History, waiting: JSONValue) async throws -> (orders: [TillOrder], strange: Bool) {
        let raw = try await list("host.till.list", rows: "orders").rows
        let read = try Rules.call("sale.orders", ["orders": .array(raw), "history": history.raw, "waiting": waiting])
        return (read["orders"].array.compactMap(TillOrder.init), read["strange"].isTrue)
    }

    /// Reads a list the host gives by pages, `before` a number.
    func list(_ method: String, rows key: String) async throws -> (rows: [JSONValue], first: JSONValue) {
        var rows: [JSONValue] = []
        var first: JSONValue?
        var before: JSONValue = .null
        var seen: [JSONValue] = []
        while true {
            let page = try await host.call(method, ["before": before])
            if first == nil { first = page }
            rows += page[key].array
            before = page["next"]
            if before.isNull || seen.contains(before) { return (rows, first ?? .null) }
            seen.append(before)
        }
    }

    /// Opens an order; gives its number for the list. `worth`: the price as it
    /// was typed and the rate, for the seller's own eyes.
    public func openOrder(_ amount: Rules.Amount, comment: String, worth: String = "") async throws -> String? {
        try await host.call("host.till.open", ["amount": .string(amount.nano), "comment": .string(comment), "worth": .string(worth)])["id"].filled
    }

    public func closeOrder(_ order: TillOrder) async throws { _ = try await host.call("host.till.cancel", ["order": .string(order.id)]) }

    /// Opens an order again whose payment did not come through.
    public func reopenOrder(_ order: TillOrder) async throws { _ = try await host.call("host.till.release", ["order": .string(order.id)]) }

    /// Takes a payment that waits at the address into its order. The wallet
    /// itself holds the sum of one against the other. `false`: it is taken,
    /// and Tor did not carry the reply.
    public func acceptOrder(_ order: TillOrder, ask: UInt64) async throws -> Bool {
        try await host.call("host.till.accept", ["order": .string(order.id), "ask": .unsigned(ask)], wait: .sign)["reply_queued"].isTrue
    }

    /// Payments of open orders are taken by themselves until the wallet is
    /// locked. Only the password turns it on.
    public func tillByItself(password: SecretBytes) async throws {
        _ = try await host.call("host.till.auto", ["on": true], secrets: [Secret("password", password)], wait: .slow)
    }

    public func endTillByItself() async throws { _ = try await host.call("host.till.auto", ["on": false]) }

    public func payouts(history: History, atTip: Bool, now: Date) throws -> Payouts {
        Payouts(try Rules.call("sale.payouts", ["history": history.raw, "at_tip": .bool(atTip), "now": .unsigned(Self.seconds(now))]))
    }

    public func payoutsByThemselves(least: Rules.Amount, password: SecretBytes) async throws {
        _ = try await host.call("host.miner.payouts", ["on": true, "min_amount": .string(least.nano)], secrets: [Secret("password", password)], wait: .slow)
    }

    public func endPayoutsByThemselves() async throws { _ = try await host.call("host.miner.payouts", ["on": false]) }

    /// The price of the last trade of a market, no older than a quarter of an hour.
    public func rate(market: String, now: Date) async throws -> (rate: String, at: Date) {
        let status = try await host.call("host.exchange.status")
        let read = try Rules.call("exchange.rate", ["status": status, "market": .string(market), "now": .unsigned(Self.seconds(now))])
        guard let rate = read["rate"].filled, let at = read["at"].uint else { throw RuleError("no_rate") }
        return (rate, Date(timeIntervalSince1970: TimeInterval(at)))
    }

    /// Asks a contact for GRIN in the conversation. It is a line of the chat:
    /// nothing is paid by it.
    public func ask(_ contact: Contact, for amount: Rules.Amount) async throws {
        guard let line = try Rules.call("sale.ask", ["key": .string(contact.key), "nano": .string(amount.nano)]).string else { throw RuleError("internal") }
        try await send(message: line, to: contact)
    }

    /// `declined` by the one who was asked, `cancelled` by the one who asked.
    public func answer(_ ask: ChatAsk, _ said: String, to contact: Contact) async throws {
        guard let line = try Rules.call("sale.ask_answer", ["text": .string(ask.link), "said": .string(said)]).string else { throw RuleError("internal") }
        try await send(message: line, to: contact)
    }

    // ----- addresses of other networks

    public struct OtherAddresses: Sendable, Equatable {
        public let tron: String
        public let solana: String
    }

    static func isBase58(_ text: String) -> Bool {
        text.utf8.allSatisfy { byte in
            switch byte {
            case 0x31...0x39, 0x41...0x48, 0x4A...0x4E, 0x50...0x5A, 0x61...0x6B, 0x6D...0x7A: return true
            default: return false
            }
        }
    }

    public func otherAddresses() async throws -> OtherAddresses {
        let read = try await host.call("other_coins.addresses")
        guard let tron = read["tron"].filled, let solana = read["solana"].filled, tron.utf8.count == 34, tron.hasPrefix("T"), Self.isBase58(tron),
              (32...44).contains(solana.utf8.count), Self.isBase58(solana) else { throw RuleError("internal") }
        return OtherAddresses(tron: tron, solana: solana)
    }

    /// The key of one address, for the other wallet. `network`: `tron` or `solana`.
    public func otherKey(_ network: String, password: SecretBytes) async throws -> String {
        let read = try await host.call("other_coins.export", ["network": .string(network)], secrets: [Secret("password", password)], wait: .slow)
        guard let key = read["private_key"].filled else { throw RuleError("internal") }
        let fits = network == "tron" ? key.utf8.count == 64 && key.utf8.allSatisfy { (0x30...0x39).contains($0) || (0x41...0x46).contains($0) || (0x61...0x66).contains($0) }
            : (64...88).contains(key.utf8.count) && Self.isBase58(key)
        guard fits else { throw RuleError("internal") }
        return key
    }
}
