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

    /// A withdrawal over Tor to agree to. Without `ready` its terms are not known yet.
    public struct TorDraft: Sendable, Equatable {
        let id: String
        public let amount: String
        public let address: String
        public let own: Bool
        public let ready: Bool
        public let fee: String
        public let receive: String
    }

    /// One that was ordered.
    public struct TorWithdrawal: Sendable, Equatable, Identifiable {
        public let id: String
        public let receive: String
        public let address: String
        public let own: Bool
        /// `requested`, `sending`, `needs_review`, `sent`, `failed`, `absent`, `unknown`.
        public let stand: String
        /// This wallet has answered the payment, or still waits for it.
        public let answered: Bool
        public let awaited: Bool
        /// Ordered from another account of the exchange.
        public let other: Bool
        public let over: Bool
        public let closable: Bool
    }

    /// What so many GRIN come to.
    public struct Sweep: Sendable, Equatable {
        /// `all`, `thin`: the book has less, `stale`: no fresh book, empty: no number.
        public let state: String
        public let held: String
        public let total: String
        public let average: String
        public let last: String
        public let shift: String
        /// The order that takes these levels.
        public let qty: String
        public let price: String
        /// What such an order takes from the free funds when that is noticeably more.
        public let needs: String
        public let steep: Bool

        public var counted: Bool { state == "all" || state == "thin" }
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
    public let torDraft: TorDraft?
    public let torWithdrawals: [TorWithdrawal]
    /// Why the last withdrawal over Tor was not ordered: `code`, `refused`, `session`, `not_sent`, `no_terms`.
    public let torSaid: String
    public let minimumDeposit: String?
    /// Why neither a deposit nor a withdrawal opens now.
    public let funding: String
    public let feeChange: FeeChange?
    public let depositAddress: DepositAddress?
    private let allowed: Set<String>

    public func can(_ action: String) -> Bool { allowed.contains(action) }

    public static func == (one: Exchange, other: Exchange) -> Bool { one.raw == other.raw }
    private let raw: JSONValue
    /// The market as the module read it, with the whole of its order book.
    let detail: JSONValue

    init(_ read: JSONValue, detail: JSONValue = .null) {
        raw = read
        self.detail = detail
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
        let tor = read["by_tor"]
        let agreed = tor["draft"]
        if let id = agreed["id"].filled, let amount = agreed["amount"].filled, let address = agreed["address"].filled {
            torDraft = TorDraft(id: id, amount: amount, address: address, own: agreed["own"].isTrue, ready: agreed["ready"].isTrue,
                                fee: agreed["fee"].string ?? "", receive: agreed["receive"].string ?? "")
        } else { torDraft = nil }
        torWithdrawals = tor["list"].array.compactMap { one in
            guard let key = one["key"].filled, let receive = one["receive"].filled, let address = one["address"].filled else { return nil }
            return TorWithdrawal(id: key, receive: receive, address: address, own: one["own"].isTrue, stand: one["stand"].string ?? "unknown", answered: one["answered"].isTrue,
                                 awaited: one["awaited"].isTrue, other: one["other"].isTrue, over: one["over"].isTrue, closable: one["closable"].isTrue)
        }
        torSaid = tor["said"].string ?? ""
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

    /// What an amount of GRIN, or of money, comes to: by the order book, or at `price`.
    public static func sweep(_ status: Exchange, buy: Bool, typed: String, money: Bool, price: String?, now: Date) -> Exchange.Sweep {
        var asked: [String: JSONValue] = ["detail": status.detail, "market": .string(status.market), "asset": .string(status.asset), "buy": .bool(buy), "typed": .string(typed),
                                          "money": .bool(money), "now": .unsigned(Wallet.seconds(now))]
        if let price { asked["price"] = .string(price) }
        let read = (try? call("exchange.sweep", .object(asked))) ?? .null
        let word = { (key: String) in read[key].string ?? "" }
        return Exchange.Sweep(state: word("state"), held: word("held"), total: word("total"), average: word("average"), last: word("last"), shift: word("shift"),
                              qty: word("qty"), price: word("price"), needs: word("needs"), steep: read["steep"].isTrue)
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
        return Exchange(try Rules.call("exchange.view", ["status": status, "now": .unsigned(Self.seconds(now)), "market": .string(market)]), detail: status["market"])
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
    /// Asks for the terms of a withdrawal over Tor. `address` nil: to this wallet. Nothing is ordered.
    public func prepareTorWithdrawal(_ amount: String, address: String?) async throws {
        _ = try await host.call("host.exchange.tor_withdraw_prepare", ["amount": .string(amount), "address": .string(address ?? "own")])
    }

    /// The owner read these very terms. It is ordered once.
    public func confirmTorWithdrawal(_ draft: Exchange.TorDraft, code: SecretBytes) async throws {
        _ = try await host.call("host.exchange.tor_withdraw_confirm", ["draft_id": .string(draft.id)], secrets: [Secret("totp", code)])
    }

    public func discardTorWithdrawal() async throws { _ = try await host.call("host.exchange.tor_withdraw_discard") }
    /// Takes one off the list; nothing is cancelled at the exchange.
    public func closeTorWithdrawal(_ one: Exchange.TorWithdrawal) async throws {
        _ = try await host.call("host.exchange.tor_withdraw_close", ["key": .string(one.id), "confirmed": true])
    }

    public func checkTransfer() async throws { _ = try await host.call("host.exchange.funding_reconcile") }
    public func closeLostWithdrawal() async throws { _ = try await host.call("host.exchange.funding_close", ["confirmed": true]) }

    /// Asks for an address for another coin; the answer comes with the status.
    public func askAddress(asset: String, network: String, query: UInt64) async throws {
        _ = try await host.call("host.exchange.deposit_address", ["asset": .string(asset), "network": .string(network), "query": .unsigned(query)])
    }
}
