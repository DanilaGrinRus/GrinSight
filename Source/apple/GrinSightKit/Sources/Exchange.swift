import Foundation

/// The exchange as its module tells it, read by the shared rules. An order or
/// a transfer without a clear answer is `unknown` here and is said so: it is
/// never taken for done, and never for refused.
public struct Exchange: Sendable, Equatable {
    public struct Market: Sendable, Equatable, Identifiable {
        public let name: String
        /// What GRIN is traded against.
        public let asset: String
        public let last: String?
        public let bid: String?
        public let ask: String?
        public var id: String { name }
    }

    public struct Level: Sendable, Equatable {
        public let price: String
        public let qty: String
        /// The same two as an order writes them.
        public let orderPrice: String
        public let orderQty: String
        public let sum: String
        /// Depth, in thousandths.
        public let share: UInt64
    }

    public struct Book: Sendable, Equatable {
        /// The farthest from the last price first.
        public let asks: [Level]
        public let bids: [Level]
        /// The buy side's part of the whole, in thousandths.
        public let buyShare: UInt64
    }

    public struct Trade: Sendable, Equatable {
        public let time: Date
        public let market: String
        public let asset: String
        public let buy: Bool
        public let price: String
        public let qty: String
    }

    /// The order the owner reads before it is sent.
    public struct Draft: Sendable, Equatable {
        public let id: String
        public let market: String
        public let asset: String
        public let buy: Bool
        public let price: String
        public let qty: String
        public let total: String
        /// What it takes from the free funds, with its asset.
        public let needs: String
    }

    public struct Placed: Sendable, Equatable {
        /// `placed`, `absent`, `closed_unproved`, `rejected`, `failed`, `unknown`.
        public let state: String
        public let filled: String?
        public let resting: String?
    }

    /// An order whose answer was lost.
    public struct Lost: Sendable, Equatable {
        /// `wait`, `check`, `listed`, `clear`, `cut`.
        public let step: String
        public let buy: Bool
        public let qty: String
        public let price: String
        public let asset: String
        public let wait: UInt64?
    }

    public struct OpenOrder: Sendable, Equatable, Identifiable {
        public let id: String
        public let market: String
        public let asset: String
        public let buy: Bool
        public let price: String
        public let left: String
    }

    /// The numbers of a transfer to agree to.
    public struct Review: Sendable, Equatable {
        let id: String
        public let amount: String
        public let fee: String
        /// Of a deposit: what leaves the wallet.
        public let debit: String?
        /// Of a withdrawal: what comes, and for how long the offer stands.
        public let receive: String?
        public let secondsLeft: UInt64?
    }

    public struct Operation: Sendable, Equatable {
        public let isDeposit: Bool
        /// `review`, `starting`, `awaiting_chain`, `submitted`, `receipt_failed`,
        /// `receipt_review`, `unknown`, `confirmed`, `cancelled`, `closed`, `offered`.
        public let state: String
        public let underWay: Bool
        public let amount: String?
        public let review: Review?
        /// Seconds until a withdrawal without an answer may be closed here.
        public let closeWait: UInt64?
        public let closeHeld: Bool
        public let unsignedLeft: UInt64?
    }

    public struct Asset: Sendable, Equatable, Identifiable {
        public let id: String
        /// `open`, `closed`, `unknown`.
        public let deposit: String
        public let withdrawal: String
        /// `covered`, `short`, `unknown`, by the exchange's own word.
        public let reserves: String
    }

    public struct Balance: Sendable, Equatable, Identifiable {
        public let id: String
        public let value: String
    }

    public struct FeeChange: Sendable, Equatable {
        public let expected: String
        public let offered: String
        public let cancelled: Bool
    }

    public struct DepositAddress: Sendable, Equatable {
        public let query: UInt64
        public let waiting: Bool
        public let asset: String
        public let network: String
        /// `nil`: the exchange gave no address that passed the checks.
        public let address: String?
        public let minimum: String?
    }

    public let available: Bool
    public let enabled: Bool
    /// `ready`, `starting`, `unavailable`, `off`.
    public let phase: String
    public let reason: String
    public let route: String
    public let signedIn: Bool
    public let busy: Bool
    public let remembered: Bool
    public let logout: String
    public let retry: UInt64?
    public let problem: String?
    /// `nil`: the exchange did not say whether orders cost anything.
    public let freeTrading: Bool?

    public let markets: [Market]
    public let market: String
    public let asset: String
    public let snapshotAt: UInt64
    public let bookAt: UInt64
    public let tradedAt: Date?
    /// `nil`: not read yet, or too old to be shown.
    public let book: Book?
    public let tape: [Trade]
    public let assets: [Asset]

    public let balances: [Balance]?
    public let freeGrin: String?
    public let freeQuote: String?
    public let draft: Draft?
    public let placed: Placed?
    public let lost: Lost?
    public let orders: [OpenOrder]?
    public let trades: [Trade]?
    public let operation: Operation?
    public let minimumDeposit: String?
    /// Why neither a deposit nor a withdrawal opens now.
    public let funding: String
    public let feeChange: FeeChange?
    public let depositAddress: DepositAddress?
    private let allowed: Set<String>

    public func can(_ action: String) -> Bool { allowed.contains(action) }

    public static func == (one: Exchange, other: Exchange) -> Bool { one.raw == other.raw }
    private let raw: JSONValue

    init(_ read: JSONValue) {
        raw = read
        available = read["available"].isTrue
        enabled = read["enabled"].isTrue
        phase = read["phase"].string ?? "off"
        reason = read["reason"].string ?? ""
        route = read["route"].string ?? "offline"
        signedIn = read["signed_in"].isTrue
        busy = read["busy"].isTrue
        remembered = read["remembered"].isTrue
        logout = read["logout"].string ?? ""
        retry = read["retry"].uint
        problem = read["problem"].filled
        freeTrading = read["free_trading"].bool
        markets = read["markets"].array.compactMap { row in
            guard let name = row["name"].filled, let asset = row["asset"].filled else { return nil }
            return Market(name: name, asset: asset, last: row["last"].filled, bid: row["bid"].filled, ask: row["ask"].filled)
        }
        market = read["market"].string ?? ""
        let quote = read["asset"].string ?? ""
        asset = quote
        snapshotAt = read["snapshot_at"].uint ?? 0
        bookAt = read["book_at"].uint ?? 0
        tradedAt = read["traded_at"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }
        let levels: (JSONValue) -> [Level] = { side in
            side.array.map { Level(price: $0["price"].string ?? "", qty: $0["qty"].string ?? "", orderPrice: $0["order_price"].string ?? "", orderQty: $0["order_qty"].string ?? "", sum: $0["sum"].string ?? "", share: $0["share"].uint ?? 0) }
        }
        let shown = read["book"]
        book = shown.isObject ? Book(asks: levels(shown["asks"]), bids: levels(shown["bids"]), buyShare: shown["buy_share"].uint ?? 0) : nil
        let trade: (JSONValue) -> Trade = { row in
            Trade(time: Date(timeIntervalSince1970: TimeInterval(row["time"].uint ?? 0)), market: row["market"].string ?? "", asset: row["asset"].string ?? quote,
                  buy: row["buy"].isTrue, price: row["price"].string ?? "", qty: row["qty"].string ?? "")
        }
        tape = read["tape"].array.map(trade)
        assets = read["assets"].array.compactMap { row in
            guard let id = row["asset"].filled else { return nil }
            return Asset(id: id, deposit: row["deposit"].string ?? "unknown", withdrawal: row["withdrawal"].string ?? "unknown", reserves: row["reserves"].string ?? "unknown")
        }
        balances = read["balances"].isNull ? nil : read["balances"].array.compactMap { row in
            guard let id = row["asset"].filled, let value = row["value"].filled else { return nil }
            return Balance(id: id, value: value)
        }
        freeGrin = read["free_grin"].filled
        freeQuote = read["free_quote"].filled
        let order = read["order"]
        if let id = order["id"].filled, let price = order["price"].filled, let qty = order["qty"].filled, let total = order["total"].filled, let needs = order["needs"].filled {
            draft = Draft(id: id, market: order["market"].string ?? "", asset: order["asset"].string ?? "", buy: order["buy"].isTrue, price: price, qty: qty, total: total, needs: needs)
        } else { draft = nil }
        let last = read["placed"]
        placed = last.isObject ? Placed(state: last["state"].string ?? "unknown", filled: last["filled"].filled, resting: last["resting"].filled) : nil
        let close = read["close"]
        lost = close.isObject ? Lost(step: close["step"].string ?? "check", buy: close["buy"].isTrue, qty: close["qty"].string ?? "", price: close["price"].string ?? "",
                                     asset: close["asset"].string ?? "", wait: close["wait"].uint) : nil
        orders = read["orders"].isNull ? nil : read["orders"].array.compactMap { row in
            guard let id = row["id"].filled, let price = row["price"].filled, let left = row["left"].filled else { return nil }
            return OpenOrder(id: id, market: row["market"].string ?? "", asset: row["asset"].string ?? "", buy: row["buy"].isTrue, price: price, left: left)
        }
        trades = read["trades"].isNull ? nil : read["trades"].array.map(trade)
        let moving = read["operation"]
        if moving.isObject {
            let numbers = moving["review"]
            var review: Review?
            if let id = numbers["id"].filled, let amount = numbers["amount"].filled, let fee = numbers["fee"].filled {
                review = Review(id: id, amount: amount, fee: fee, debit: numbers["debit"].filled, receive: numbers["receive"].filled, secondsLeft: numbers["left"].uint)
            }
            operation = Operation(isDeposit: moving["kind"].string == "deposit", state: moving["state"].string ?? "unknown", underWay: moving["under_way"].isTrue,
                                  amount: moving["amount"].filled, review: review, closeWait: moving["close_wait"].uint, closeHeld: moving["close_held"].isTrue,
                                  unsignedLeft: moving["unsigned_left"].uint)
        } else { operation = nil }
        minimumDeposit = read["minimum_deposit"].filled
        funding = read["funding"].string ?? ""
        let fee = read["fee_change"]
        feeChange = fee.isObject ? FeeChange(expected: fee["expected"].string ?? "", offered: fee["offered"].string ?? "", cancelled: fee["cancelled"].isTrue) : nil
        let place = read["address"]
        if let query = place["query"].uint {
            depositAddress = DepositAddress(query: query, waiting: place["waiting"].isTrue, asset: place["asset"].string ?? "", network: place["network"].string ?? "",
                                            address: place["address"].filled, minimum: place["minimum"].filled)
        } else { depositAddress = nil }
        allowed = Set((read["can"].object ?? [:]).filter { $0.value.isTrue }.keys)
    }
}

extension Rules {
    /// A price or a quantity for the exchange, as typed.
    public static func number(typed: String) throws -> String {
        guard let number = try call("exchange.number", ["text": .string(typed)]).string else { throw RuleError("internal") }
        return number
    }

    /// GRIN to move to or from the exchange, as typed.
    public static func exchangeGrin(typed: String) throws -> String {
        guard let number = try call("exchange.grin", ["text": .string(typed)]).string else { throw RuleError("internal") }
        return number
    }

    /// What an order comes to; empty until both numbers are there.
    public static func orderTotal(price: String, qty: String, asset: String) -> String {
        (try? call("exchange.total", ["price": .string(price), "qty": .string(qty), "asset": .string(asset)]))?.string ?? ""
    }

    /// The quantity for a part of the funds.
    public static func orderPart(funds: String, percent: String, price: String, buy: Bool) -> String {
        (try? call("exchange.part", ["funds": .string(funds), "percent": .string(percent), "price": .string(price), "buy": .bool(buy)]))?.string ?? ""
    }

    public static func fundingPart(available: String, percent: String) -> String {
        (try? call("exchange.share", ["available": .string(available), "percent": .string(percent)]))?.string ?? ""
    }

    public static func isCode(_ typed: String) -> Bool { (try? call("exchange.code", ["text": .string(typed)]))?.isTrue ?? false }
}

/// The exchange, by its own names. Each of these asks once. What came of it is
/// read from the status afterwards, never from the absence of an error.
extension Wallet {
    /// `market`: the one on the screen; `query`: an address that is waited for.
    public func exchange(market: String, query: UInt64?, now: Date) async throws -> Exchange {
        var params: [String: JSONValue] = [:]
        if let query { params["deposit_query"] = .unsigned(query) }
        let status = try await host.call("host.exchange.status", .object(params))
        return Exchange(try Rules.call("exchange.view", ["status": status, "now": .unsigned(Self.seconds(now)), "market": .string(market)]))
    }

    /// `direct`: the owner read that the exchange sees this computer's address.
    public func enableExchange(_ on: Bool, direct: Bool) async throws {
        var params: [String: JSONValue] = ["enabled": .bool(on), "confirmed": true]
        if on && direct { params["direct_allowed"] = true }
        _ = try await host.call("host.exchange.configure", .object(params))
    }

    public func readMarkets() async throws { _ = try await host.call("host.exchange.snapshot", ["foreground": true]) }
    public func readMarket(_ name: String) async throws { _ = try await host.call("host.exchange.market", ["market": .string(name), "foreground": true]) }
    public func readBalances() async throws { _ = try await host.call("host.exchange.balances") }
    public func readOrders() async throws { _ = try await host.call("host.exchange.orders") }
    public func readOwnTrades() async throws { _ = try await host.call("host.exchange.own_trades") }

    public func signIn(name: SecretBytes, password: SecretBytes, code: SecretBytes, remember: Bool) async throws {
        _ = try await host.call("host.exchange.login", ["remember": .bool(remember)], secrets: [Secret("username", name), Secret("password", password), Secret("totp", code)])
    }

    public func signOut() async throws { _ = try await host.call("host.exchange.logout") }
    public func forgetSignIn() async throws { _ = try await host.call("host.exchange.forget") }

    /// Checks an order and keeps it for the owner to read. Nothing is sent.
    public func prepareOrder(market: String, buy: Bool, price: String, qty: String) async throws {
        _ = try await host.call("host.exchange.order_prepare", ["market": .string(market), "side": .string(buy ? "buy" : "sell"), "price": .string(price), "quantity": .string(qty)])
    }

    /// The owner confirmed this very draft. It is sent once.
    public func confirmOrder(_ draft: Exchange.Draft) async throws { _ = try await host.call("host.exchange.order_confirm", ["draft_id": .string(draft.id)]) }
    public func discardOrder(_ draft: Exchange.Draft) async throws { _ = try await host.call("host.exchange.order_discard", ["draft_id": .string(draft.id)]) }
    public func cancelOrder(_ order: Exchange.OpenOrder) async throws { _ = try await host.call("host.exchange.order_cancel", ["id": .string(order.id)]) }
    /// Asks the exchange about an order whose answer was lost. Sends nothing again.
    public func checkOrder() async throws { _ = try await host.call("host.exchange.order_reconcile") }
    /// The owner looked at the exchange and ends the doubt here.
    public func closeLostOrder() async throws { _ = try await host.call("host.exchange.order_close", ["confirmed": true]) }

    /// `all`: everything there is, the network fee taken out of it.
    public func prepareDeposit(_ amount: String, all: Bool) async throws {
        _ = try await host.call("host.exchange.deposit_prepare", ["amount": .string(amount), "all": .bool(all)], wait: .sign)
    }

    public func confirmDeposit(_ review: Exchange.Review) async throws {
        _ = try await host.call("host.exchange.deposit_confirm", ["draft_id": .string(review.id)], wait: .sign)
    }

    public func cancelDeposit(_ review: Exchange.Review) async throws { _ = try await host.call("host.exchange.deposit_cancel", ["draft_id": .string(review.id)]) }

    public func prepareWithdrawal(_ amount: String, code: SecretBytes) async throws {
        _ = try await host.call("host.exchange.withdraw_prepare", ["asset": "GRIN", "amount": .string(amount)], secrets: [Secret("totp", code)])
    }

    public func confirmWithdrawal(_ review: Exchange.Review) async throws {
        _ = try await host.call("host.exchange.withdraw_confirm", ["draft_id": .string(review.id)], wait: .sign)
    }

    public func cancelWithdrawal(_ review: Exchange.Review) async throws { _ = try await host.call("host.exchange.withdraw_cancel", ["draft_id": .string(review.id)]) }
    public func checkTransfer() async throws { _ = try await host.call("host.exchange.funding_reconcile") }
    public func closeLostWithdrawal() async throws { _ = try await host.call("host.exchange.funding_close", ["confirmed": true]) }

    /// Asks for an address for another coin; the answer comes with the status.
    public func askAddress(asset: String, network: String, query: UInt64) async throws {
        _ = try await host.call("host.exchange.deposit_address", ["asset": .string(asset), "network": .string(network), "query": .unsigned(query)])
    }
}
