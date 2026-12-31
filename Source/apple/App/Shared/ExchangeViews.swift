import GrinSightKit
import Observation
import SwiftUI

/// The exchange on the screen: read every two seconds, asked for more in turn.
/// What an action came to is read here afterwards. A lost answer leaves the
/// state the module tells, and the words say that it is not known.
@MainActor
@Observable
final class ExchangeModel {
    private(set) var status: Exchange?
    /// The last reading failed: nothing on the page can be acted on.
    private(set) var stale = false
    var market = ""
    private(set) var error = ""
    /// The question an address for another coin is waited for with.
    private(set) var query: UInt64?

    @ObservationIgnored private var manual = false
    @ObservationIgnored private var asked: [String: ContinuousClock.Instant] = [:]
    @ObservationIgnored private var lastQuery: UInt64 = 0

    func follow(_ session: Session) async {
        // a request that waited is not sent behind the owner's back
        defer { drop() }
        while !Task.isCancelled && !session.ended {
            await read(session)
            await sendKept(session)
            await askNext(session)
            do { try await Task.sleep(for: .seconds(2)) } catch { return }
        }
    }

    private func read(_ session: Session) async {
        guard let read = try? await session.wallet.exchange(market: market, query: query, now: Date()) else {
            stale = true
            return
        }
        stale = false
        if read != status { status = read }
        if market.isEmpty { market = read.market }
        if let address = read.depositAddress, !address.waiting, address.address == nil { query = nil }
    }

    /// Whether so much time has passed since this was asked for. Asking counts,
    /// answered or not: the exchange limits how often it is asked.
    private func due(_ what: String, every seconds: Int) -> Bool {
        let now = ContinuousClock.now
        if let last = asked[what], now - last < .seconds(seconds) { return false }
        asked[what] = now
        return true
    }

    /// One reading at a time, the owner's own before the public ones.
    private func askNext(_ session: Session) async {
        guard let status, !stale, status.phase == "ready", !status.busy, status.retry == nil else { return }
        let wallet = session.wallet
        // The owner's own request waits for a free moment: nothing is read before
        // it but whether the exchange takes it now.
        if waiting == .deposit || waiting == .withdrawal {
            if status.can("snapshot"), due("snapshot", every: 60) { try? await wallet.readMarkets() }
            return
        }
        if manual, status.can("snapshot"), due("snapshot", every: 6) {
            manual = false
            asked["market"] = nil
            try? await wallet.readMarkets()
        } else if status.can("orders"), due("orders", every: 30) {
            try? await wallet.readOrders()
        } else if status.can("orders"), due("balances", every: 60) {
            try? await wallet.readBalances()
        } else if status.can("orders"), due("trades", every: 120) {
            try? await wallet.readOwnTrades()
        } else if status.can("snapshot"), due("snapshot", every: status.markets.isEmpty ? 10 : 60) {
            try? await wallet.readMarkets()
        } else if status.can("market"), !status.market.isEmpty, due("market:" + status.market, every: 20) {
            try? await wallet.readMarket(status.market)
        }
    }

    func refresh() { manual = true }

    // ----- a request for a transfer that the exchange cannot take yet

    enum Waiting: Equatable { case none, deposit, withdrawal, expired }

    /// It goes at the first chance and only asks for a review: nothing moves
    /// before the owner confirms what the review shows.
    private(set) var waiting = Waiting.none
    @ObservationIgnored private var kept: (amount: String, all: Bool, code: SecretBytes?, at: ContinuousClock.Instant)?

    func keepDeposit(_ amount: String, all: Bool) {
        drop()
        kept = (amount: amount, all: all, code: nil, at: .now)
        waiting = .deposit
    }

    /// The code is wiped with the request, at the latest after 25 seconds.
    func keepWithdrawal(_ amount: String, code: SecretBytes) {
        drop()
        kept = (amount: amount, all: false, code: code, at: .now)
        waiting = .withdrawal
    }

    func drop() {
        kept?.code?.wipe()
        kept = nil
        waiting = .none
    }

    private func sendKept(_ session: Session) async {
        guard let kept else { return }
        guard let status, status.signedIn else { return drop() }
        if kept.code != nil, ContinuousClock.now - kept.at > .seconds(25) {
            drop()
            waiting = .expired
            return
        }
        guard !stale, status.phase == "ready", !status.busy, status.can(kept.code == nil ? "deposit" : "withdraw") else { return }
        self.kept = nil
        waiting = .none
        if let code = kept.code {
            defer { code.wipe() }
            await act(session, sends: true) { try await session.wallet.prepareWithdrawal(kept.amount, code: code) }
        } else {
            await act(session) { try await session.wallet.prepareDeposit(kept.amount, all: kept.all) }
        }
    }

    /// `sends`: the exchange may have got it although no answer came.
    @discardableResult
    func act(_ session: Session, sends: Bool = false, _ action: @MainActor () async throws -> Void) async -> Bool {
        error = ""
        var done = false
        do {
            try await action()
            done = true
        } catch { self.error = Say.exchange(error, sends: sends) }
        await read(session)
        session.refresh()
        return done
    }

    func askAddress(_ session: Session, asset: String, network: String) async {
        lastQuery += 1
        let mine = lastQuery
        query = mine
        let asked = await act(session) { try await session.wallet.askAddress(asset: asset, network: network, query: mine) }
        if !asked { query = nil }
    }

    func forgetAddress() { query = nil }
}

extension Say {
    static func exchange(_ error: any Error, sends: Bool) -> String {
        if let error = error as? RuleError {
            switch error.code {
            case "zero", "characters", "empty": return L("Check the amount and required details.")
            default: return Say.error(error)
            }
        }
        guard let error = error as? HostError else { return Say.error(error) }
        guard case .refused(let name, _, _) = error else {
            return sends ? L("The outcome is unknown.") + " " + L("Look at the state on this page and at OrkoSwap before you try again.") : Say.error(error)
        }
        switch name {
        case "exchange_order_precision": return L("Check the price and the quantity: the exchange takes fewer digits.")
        case "exchange_order_funds": return L("Not enough free funds at the exchange for this order.")
        case "exchange_order_unavailable": return L("Orders are unavailable right now.")
        case "exchange_busy": return L("An action is already in progress.")
        case "exchange_deposit_minimum": return L("The amount is below the minimum deposit.")
        case "exchange_deposit_unavailable", "exchange_withdraw_unavailable", "exchange_transport": return L("The exchange is not connected right now.")
        case "exchange_offer_expired": return L("The offer of the exchange has run out. Nothing was signed.")
        case "exchange_review_required": return L("What you were looking at has changed. Read it again.")
        case "exchange_storage": return L("The module could not read its saved data.")
        case "invalid_params", "bad_params", "exchange_withdraw_minimum": return L("Check the amount and required details.")
        default: return Say.error(error)
        }
    }

    static func problem(_ code: String) -> String {
        switch code {
        case "rate_limited": return L("Exchange requests are temporarily limited.")
        case "session_expired": return L("The exchange session expired. Sign in again.")
        case "outcome_unknown": return L("The outcome is unknown.")
        case "unsupported": return L("This action is not available in this build.")
        case "unavailable": return L("The connection is unavailable.")
        case "rejected": return L("The exchange refused the request.")
        default: return L("The request could not be completed.")
        }
    }

    static func funding(_ reason: String) -> String {
        switch reason {
        case "operation": return L("A deposit or withdrawal is already in progress.")
        case "other_account": return L("Another account of the exchange has an operation that is not finished. Sign in to that account to finish it.")
        case "offline": return L("The exchange is not connected right now.")
        case "test_network": return L("Deposits and withdrawals are off in the test network.")
        case "no_snapshot": return L("Exchange data is out of date. Refresh it.")
        case "closed": return L("OrkoSwap has closed GRIN deposits and withdrawals for now.")
        case "deposit_closed": return L("OrkoSwap has closed GRIN deposits for now.")
        case "withdrawal_closed": return L("OrkoSwap has closed GRIN withdrawals for now.")
        default: return ""
        }
    }

    static func transfer(_ operation: Exchange.Operation) -> String {
        switch operation.state {
        case "review": return operation.isDeposit ? L("Review deposit") : L("Review withdrawal")
        case "starting": return operation.isDeposit ? L("Deposit in progress") : L("Withdrawal in progress")
        case "awaiting_chain": return L("Waiting for the verified chain")
        case "submitted": return L("Submitted, awaiting confirmation")
        case "receipt_failed": return L("The exchange reports that this withdrawal failed")
        case "receipt_review": return L("The exchange is reviewing this withdrawal")
        case "confirmed": return L("Transfer confirmed by the wallet")
        case "cancelled": return L("Transfer cancelled")
        case "closed": return L("Withdrawal closed in the wallet. If the exchange still sends it, the coins will arrive as usual.")
        case "offered": return L("Waiting for the unsigned offer to expire")
        default: return L("Transfer outcome is unknown")
        }
    }

    static func side(_ buy: Bool) -> String { buy ? L("Buy") : L("Sell") }

    /// So many seconds as "1:05".
    static func span(_ seconds: UInt64) -> String {
        let rest = seconds % 60
        return String(seconds / 60) + ":" + (rest < 10 ? "0" : "") + String(rest)
    }
}

/// OrkoSwap: the market, an order, the owner's own, and moving GRIN there and
/// back. Nothing leaves the wallet and nothing is ordered without a page that
/// names the sums and a button under it.
struct ExchangeView: View {
    @Environment(Session.self) private var session
    @State private var model = ExchangeModel()
    @State private var part = Part.trade

    enum Part: String, CaseIterable, Identifiable {
        case trade, mine, funds, account
        var id: String { rawValue }
        @MainActor var title: String {
            switch self {
            case .trade: return L("Trade")
            case .mine: return L("Mine")
            case .funds: return L("Transfers")
            case .account: return L("Account")
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let status = model.status, !model.stale {
                if !status.available {
                    Hint(status.reason == "exchange_storage" ? L("The module could not read its saved data.") : L("This copy of the program has no exchange."))
                } else if !status.enabled || status.reason == "exchange_direct_consent" {
                    ExchangeStart(model: model, status: status)
                } else {
                    open(status)
                }
            } else if model.stale {
                Hint(L("The state of the exchange could not be read. The wallet tries again."))
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task { await model.follow(session) }
    }

    @ViewBuilder private func open(_ status: Exchange) -> some View {
        HStack {
            Picker(L("Show"), selection: $part) { ForEach(Part.allCases) { Text($0.title).tag($0) } }.pickerStyle(.segmented).labelsHidden().frame(maxWidth: 420)
            Spacer()
            Text(phase(status)).font(.callout).foregroundStyle(Paint.muted)
            Button(L("Refresh exchange data")) { model.refresh() }.disabled(status.phase != "ready")
        }
        if let retry = status.retry { Hint(L("Next possible request") + ": " + Say.span(retry)) }
        if let problem = status.problem { Hint(Say.problem(problem)) }
        ErrorLine(text: model.error)
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                // what is being decided stands above everything, on every part
                if let draft = status.draft {
                    // what was ticked for one order says nothing of the next
                    DraftReview(model: model, status: status, draft: draft).id(draft.id)
                }
                if let operation = status.operation { TransferState(model: model, status: status, operation: operation) }
                OrderState(model: model, status: status)
                switch part {
                case .trade: TradePart(model: model, status: status)
                case .mine: MinePart(model: model, status: status)
                case .funds: FundsPart(model: model, status: status)
                case .account: AccountPart(model: model, status: status)
                }
            }
            .frame(maxWidth: 820, alignment: .leading)
        }
    }

    private func phase(_ status: Exchange) -> String {
        switch status.phase {
        case "ready": return L("Ready") + (status.route == "direct" ? " · " + L("without Tor") : "")
        case "starting": return L("Connecting…")
        default: return status.reason == "exchange_needs_tor" ? L("waiting for the connection") : L("not connected")
        }
    }
}

/// The exchange is off, or its connection has to be agreed to.
private struct ExchangeStart: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange

    private var direct: Bool { status.reason == "exchange_direct_consent" || session.connection?.isDirect == true }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L("Exchange service") + " · OrkoSwap").font(.title3.bold())
            Hint(L("During the deal, the funds are held by the exchange. This is not an atomic swap."))
            Hint(L("We have not confirmed an independent audit of OrkoSwap."))
            Hint(L("OrkoSwap learns your account, email, amounts and on-chain output. If you withdraw to a grin1 address, it also learns that address."))
            if direct { Hint(L("OrkoSwap will see the address of this computer.")) }
            ErrorLine(text: model.error)
            WorkButton(L("Turn on the exchange")) { await model.act(session) { if let now = try await session.wallet.turn(.exchange, on: true, direct: direct, from: session.connection) { session.changed(now) } } }
        }
        .frame(maxWidth: 560, alignment: .leading)
    }
}

/// The order, read before it is sent. Everything on it comes from the module.
private struct DraftReview: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    let draft: Exchange.Draft
    @State private var feeRead = false

    private var free: Bool { status.freeTrading == true }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Check the order")).font(.headline)
            Line(Say.side(draft.buy) + " · " + draft.market, draft.qty + " GRIN", strong: true)
            Line(L("Limit price"), draft.price + " " + draft.asset)
            Line(L("Total"), draft.total + " " + draft.asset)
            Line(L("Exchange fee"), free ? L("none, according to OrkoSwap") : L("not told by OrkoSwap"))
            Line(L("Taken from the free funds"), draft.needs)
            Hint(L("The order is sent once. It may trade at once or wait in the book until you cancel it."))
            if !free { Toggle(L("I know that the exchange may take a fee that is not shown here"), isOn: $feeRead) }
            HStack {
                WorkButton(L("Place the order")) { await model.act(session, sends: true) { try await session.wallet.confirmOrder(draft) } }
                    .disabled(!status.can("confirm_order") || (!free && !feeRead))
                WorkButton(L("Change the order"), prominent: false) { await model.act(session) { try await session.wallet.discardOrder(draft) } }
            }
        }
        .panelled()
    }
}

/// How the last order ended, or what is left to do about one without an answer.
private struct OrderState: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    @State private var closing = false

    var body: some View {
        if let placed = status.placed {
            VStack(alignment: .leading, spacing: 8) {
                Text(words(placed)).fixedSize(horizontal: false, vertical: true)
                if placed.state == "unknown" { unknown }
            }
            .panelled()
        }
    }

    private func words(_ placed: Exchange.Placed) -> String {
        switch placed.state {
        case "placed":
            return L("The order is placed.") + (placed.filled.map { " " + L("Traded at once: {} GRIN.", $0) } ?? "")
                + (placed.resting.map { " " + L("Waiting in the book: {} GRIN.", $0) } ?? "")
        case "absent": return L("The exchange confirmed no matching order or trade.")
        case "closed_unproved": return L("You closed this order without an answer from the exchange. Look at your trades and balance before you place it again.")
        case "rejected": return L("The exchange refused the request.")
        case "failed": return L("The order was not sent.")
        case "other_account": return L("Another account of the exchange has an operation that is not finished. Sign in to that account to finish it.")
        default: return L("The order outcome is unknown.") + " " + L("Check this order before placing another one.")
        }
    }

    @ViewBuilder private var unknown: some View {
        if let lost = status.lost {
            Line(Say.side(lost.buy), lost.qty + " GRIN · " + lost.price + " " + lost.asset)
            switch lost.step {
            case "wait": Hint(L("If the exchange still gives no answer, you can close this order here in {}.", Say.span(lost.wait ?? 0)))
            case "listed": Hint(L("The exchange has an open order with the same terms. Cancel it in your open orders, then check the order status again."))
            case "check": Hint(L("Check the order status once more. If there is still no answer, you can then close the order here."))
            default: EmptyView()
            }
            WorkButton(L("Check order status"), prominent: false) { await model.act(session) { try await session.wallet.checkOrder() } }.disabled(!status.can("orders") || status.busy)
            if lost.step == "clear" || lost.step == "cut" {
                if closing {
                    Hint(L("The wallet cannot tell whether this order was carried out. First open OrkoSwap and look at your trades, open orders and balance.")
                        + (lost.step == "cut" ? " " + L("The exchange did not confirm that its list of open orders is complete.") : ""))
                    Hint(L("If the order was carried out, placing it again will buy or sell a second time."))
                    HStack {
                        WorkButton(L("I have checked, close the order")) {
                            await model.act(session) { try await session.wallet.closeLostOrder() }
                            closing = false
                        }
                        Button(L("Keep waiting")) { closing = false }
                    }
                } else { Button(L("Close this order…")) { closing = true } }
            }
        }
    }
}

/// A deposit or a withdrawal: its review with the fee, and its true state.
private struct TransferState: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    let operation: Exchange.Operation
    @State private var closing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(Say.transfer(operation)).font(.headline).fixedSize(horizontal: false, vertical: true)
            if let review = operation.review { agree(review) } else {
                if let amount = operation.amount { Line(operation.isDeposit ? L("Deposit") : L("Withdrawal"), amount + " GRIN") }
                if let left = operation.unsignedLeft { Hint(L("Waiting for the unsigned offer to expire") + " · " + Say.span(left)) }
                if operation.underWay { doubt }
            }
        }
        .panelled()
    }

    @ViewBuilder private func agree(_ review: Exchange.Review) -> some View {
        Line(L("Amount"), review.amount + " GRIN")
        Line(L("Fee"), review.fee + " GRIN")
        if let debit = review.debit { Line(L("Total debit"), debit + " GRIN", strong: true) }
        if let receive = review.receive { Line(L("You get"), receive + " GRIN", strong: true) }
        if let left = review.secondsLeft { Line(L("Expires"), Say.span(left)) }
        HStack {
            if operation.isDeposit {
                WorkButton(L("Confirm deposit")) { await model.act(session, sends: true) { try await session.wallet.confirmDeposit(review) } }.disabled(!status.can("confirm_deposit"))
                WorkButton(L("Cancel deposit"), prominent: false) { await model.act(session) { try await session.wallet.cancelDeposit(review) } }.disabled(!status.can("cancel_deposit"))
            } else {
                WorkButton(L("Confirm withdrawal")) { await model.act(session, sends: true) { try await session.wallet.confirmWithdrawal(review) } }.disabled(!status.can("confirm_withdraw"))
                WorkButton(L("Cancel withdrawal"), prominent: false) { await model.act(session, sends: true) { try await session.wallet.cancelWithdrawal(review) } }
                    .disabled(!status.can("cancel_withdraw"))
            }
        }
    }

    @ViewBuilder private var doubt: some View {
        WorkButton(L("Check transfer status"), prominent: false) { await model.act(session) { try await session.wallet.checkTransfer() } }.disabled(status.busy)
        if let wait = operation.closeWait {
            if wait > 0 {
                Hint(L("If the exchange still gives no answer, you can close this withdrawal here in {}. Keep the wallet open until then.", Say.span(wait)))
            } else {
                if operation.closeHeld { Hint(L("The wallet has not finished checking the latest blocks for this withdrawal. Wait a few minutes and try again.")) }
                if closing {
                    Hint(L("The wallet cannot tell whether the exchange accepted this withdrawal. First open OrkoSwap and look at your withdrawals and balance."))
                    Hint(L("The exchange may still send it. Then the coins will arrive in this wallet as usual. Closing here cancels nothing at the exchange."))
                    HStack {
                        WorkButton(L("I have checked, close the withdrawal")) {
                            await model.act(session) { try await session.wallet.closeLostWithdrawal() }
                            closing = false
                        }
                        Button(L("Keep waiting")) { closing = false }
                    }
                } else { Button(L("Close this withdrawal…")) { closing = true } }
            }
        }
    }
}

/// The market and the form of an order.
private struct TradePart: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    @State private var buy = true
    @State private var price = ""
    @State private var qty = ""
    @State private var tape = false

    private var plainPrice: String { (try? Rules.number(typed: price)) ?? "" }
    private var plainQty: String { (try? Rules.number(typed: qty)) ?? "" }
    private var shown: Exchange.Market? { status.markets.first { $0.name == status.market } }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if status.markets.isEmpty {
                Hint(L("The market has not been read yet."))
            } else {
                Picker(L("Market"), selection: Binding(get: { status.market }, set: { pick($0) })) { ForEach(status.markets) { Text($0.name.replacingOccurrences(of: "-", with: " / ")).tag($0.name) } }
                    .frame(maxWidth: 260)
                    // the market can change without this picker too: a price of the old one must not stay
                    .onChange(of: status.market) { clear() }
                if let shown {
                    HStack(spacing: 24) {
                        Line(L("Last price"), shown.last.map { $0 + " " + shown.asset } ?? "—")
                        Line(L("Buying at"), shown.bid ?? "—")
                        Line(L("Selling at"), shown.ask ?? "—")
                    }
                    if let at = status.tradedAt { Hint(L("Last trade at {}", Words.date(at, time: true))) }
                }
                HStack(alignment: .top, spacing: 24) {
                    form.frame(maxWidth: 340, alignment: .leading)
                    VStack(alignment: .leading, spacing: 8) {
                        Picker(L("Show"), selection: $tape) {
                            Text(L("Order book")).tag(false)
                            Text(L("Trades")).tag(true)
                        }
                        .pickerStyle(.segmented).labelsHidden()
                        if tape { trades } else { book }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    /// A price of another market must not stay in the form.
    private func pick(_ market: String) {
        model.market = market
        clear()
    }

    private func clear() {
        price = ""
        qty = ""
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker(L("Side"), selection: $buy) {
                Text(L("Buy {}", "GRIN")).tag(true)
                Text(L("Sell {}", "GRIN")).tag(false)
            }
            .pickerStyle(.segmented).labelsHidden()
            if status.signedIn { Line(L("Available at the exchange"), buy ? (status.freeQuote ?? "—") + " " + status.asset : (status.freeGrin ?? "—") + " GRIN") }
            TextField(L("Limit price") + ", " + status.asset, text: $price).textFieldStyle(.roundedBorder)
            TextField(L("Quantity") + ", GRIN", text: $qty).textFieldStyle(.roundedBorder)
            HStack {
                ForEach(["25", "50", "100"], id: \.self) { percent in
                    Button(percent + " %") {
                        let part = Rules.orderPart(funds: (buy ? status.freeQuote : status.freeGrin) ?? "", percent: percent, price: plainPrice, buy: buy)
                        if !part.isEmpty { qty = part }
                    }
                    .controlSize(.small)
                }
            }
            .disabled(!status.signedIn)
            let total = Rules.orderTotal(price: plainPrice, qty: plainQty, asset: status.asset)
            Line(buy ? L("Cost") : L("Proceeds"), total.isEmpty ? "—" : total + " " + status.asset)
            Hint(L("If fully filled, before exchange fees."))
            if status.can("trade") {
                WorkButton(L("Review order")) {
                    let (market, side) = (status.market, buy)
                    await model.act(session) {
                        try await session.wallet.prepareOrder(market: market, buy: side, price: try Rules.number(typed: price), qty: try Rules.number(typed: qty))
                    }
                }
                .disabled(!status.can("order") || total.isEmpty)
            } else {
                Hint(status.signedIn ? L("Orders are unavailable right now.") : L("Sign in to place orders."))
            }
        }
    }

    @ViewBuilder private var book: some View {
        if let book = status.book {
            Hint(L("Tap a row to fill the order with its price and quantity."))
            Text(L("Asks")).font(.caption.bold()).foregroundStyle(Paint.failure)
            ForEach(Array(book.asks.enumerated()), id: \.offset) { _, level in row(level, bid: false) }
            Text(L("Bids")).font(.caption.bold()).foregroundStyle(Paint.ok)
            ForEach(Array(book.bids.enumerated()), id: \.offset) { _, level in row(level, bid: true) }
        } else { Hint(L("The order book has not been read yet.")) }
    }

    /// The other side of the deal: an ask is bought, a bid is sold to.
    private func row(_ level: Exchange.Level, bid: Bool) -> some View {
        Button { buy = !bid; price = level.orderPrice; qty = level.orderQty } label: {
            HStack {
                Text(level.price).monospacedDigit()
                Spacer()
                Text(level.qty + " GRIN").monospacedDigit()
                Text(level.sum).monospacedDigit().foregroundStyle(Paint.muted).frame(minWidth: 90, alignment: .trailing)
            }
            .font(.callout)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder private var trades: some View {
        if status.tape.isEmpty { Hint(L("No trades listed.")) }
        ForEach(Array(status.tape.enumerated()), id: \.offset) { _, trade in TradeRow(trade: trade, withMarket: false) }
    }
}

private struct TradeRow: View {
    let trade: Exchange.Trade
    let withMarket: Bool

    var body: some View {
        HStack {
            Text(Words.date(trade.time, time: true)).foregroundStyle(Paint.muted)
            Text(Say.side(trade.buy)).foregroundStyle(trade.buy ? Paint.ok : Paint.failure)
            if withMarket { Text(trade.market) }
            Spacer()
            Text(trade.qty + " GRIN").monospacedDigit()
            Text(trade.price + " " + trade.asset).monospacedDigit().frame(minWidth: 110, alignment: .trailing)
        }
        .font(.callout)
        .accessibilityElement(children: .combine)
    }
}

/// The owner's own orders and trades.
private struct MinePart: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !status.signedIn { Hint(L("Sign in to see your orders.")) } else {
                Text(L("Orders")).font(.headline)
                if let orders = status.orders {
                    if orders.isEmpty { Hint(L("No open orders.")) }
                    ForEach(orders) { order in
                        HStack {
                            Text(Say.side(order.buy)).foregroundStyle(order.buy ? Paint.ok : Paint.failure)
                            Text(order.market)
                            Spacer()
                            Text(L("Remaining") + " " + order.left + " GRIN").monospacedDigit()
                            Text(order.price + " " + order.asset).monospacedDigit()
                            WorkButton(L("Cancel the order"), prominent: false) { await model.act(session, sends: true) { try await session.wallet.cancelOrder(order) } }.disabled(status.busy)
                        }
                    }
                } else { Hint(L("Reading your orders…")) }
                Divider()
                Text(L("My trades")).font(.headline)
                if let trades = status.trades {
                    if trades.isEmpty { Hint(L("No trades yet.")) }
                    ForEach(Array(trades.enumerated()), id: \.offset) { _, trade in TradeRow(trade: trade, withMarket: true) }
                } else { Hint(L("Reading your trades…")) }
            }
        }
    }
}

/// GRIN to the exchange and back. The button here only asks; the sums and the
/// fee stand on the review above, and only its button moves anything.
private struct FundsPart: View {
    @Environment(AppModel.self) private var app
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    @State private var typed = ""
    /// The sum put in by "Deposit all"; any other text is an ordinary sum.
    @State private var whole = ""
    @State private var out = ""
    @State private var code = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let wallet = session.home.balance, wallet.visible, !app.concealed { Line(L("In the wallet"), wallet.spendableText + " GRIN") }
            if !status.signedIn { Hint(L("Sign in to move funds.")) } else {
                ForEach(status.balances ?? []) { Line(L("At the exchange") + ", " + $0.id, $0.value) }
                if !status.funding.isEmpty { Hint(Say.funding(status.funding)) }
                if let change = status.feeChange {
                    Hint(L("Withdrawal fee changed") + ". " + L("Published fee: {} GRIN", change.expected) + ". " + L("Offered fee: {} GRIN", change.offered) + ". "
                        + (change.cancelled ? L("Withdrawal cancelled") : L("Cancellation could not be confirmed")))
                }
                Text(L("Add funds")).font(.headline)
                HStack {
                    TextField(L("Amount in GRIN"), text: $typed).textFieldStyle(.roundedBorder)
                    Button(L("Deposit all")) {
                        // the network fee is taken out of it; the review shows both
                        whole = session.home.balance?.spendableText ?? ""
                        typed = whole
                    }
                }
                if let least = status.minimumDeposit { Hint(L("Minimum deposit") + " " + least + " GRIN") }
                WorkButton(L("Review deposit")) {
                    let everything = !whole.isEmpty && typed == whole
                    guard status.can("deposit") else {
                        await model.act(session) { model.keepDeposit(try Rules.exchangeGrin(typed: typed), all: everything) }
                        return
                    }
                    if await model.act(session, { try await session.wallet.prepareDeposit(try Rules.exchangeGrin(typed: typed), all: everything) }) { typed = "" }
                }
                .disabled(typed.isEmpty || waits || status.funding == "test_network")
                Divider()
                Text(L("Withdraw funds")).font(.headline)
                HStack {
                    TextField(L("Amount in GRIN"), text: $out).textFieldStyle(.roundedBorder)
                    ForEach(["25", "50", "100"], id: \.self) { percent in
                        Button(percent + " %") {
                            let part = Rules.fundingPart(available: status.freeGrin ?? "", percent: percent)
                            if !part.isEmpty { out = part }
                        }
                        .controlSize(.small)
                    }
                }
                PasswordField(L("Fresh 2FA code"), text: $code)
                WorkButton(L("Review withdrawal")) { await withdraw() }.disabled(out.isEmpty || code.isEmpty || waits || status.funding == "test_network")
                if waits {
                    if status.funding.isEmpty && status.retry == nil { Hint(L("The wallet is finishing another request to the exchange. It takes seconds.")) }
                    Hint(L("Your request goes by itself, then you confirm it."))
                    Button(L("Cancel the request")) { model.drop() }
                }
                if model.waiting == .expired { Hint(L("The 2FA code grew too old while waiting. Enter a fresh one.")) }
                Divider()
                OtherCoins(model: model, status: status)
            }
        }
    }

    private var waits: Bool { model.waiting == .deposit || model.waiting == .withdrawal }

    private func withdraw() async {
        guard Rules.isCode(code) else {
            await model.act(session) { throw RuleError("characters") }
            return
        }
        let secret = taken($code)
        guard status.can("withdraw") else {
            // the model wipes the code when it is sent, too old or not wanted
            if await model.act(session, { model.keepWithdrawal(try Rules.exchangeGrin(typed: out), code: secret.copy()) }) { out = "" }
            secret.wipe()
            return
        }
        defer { secret.wipe() }
        if await model.act(session, sends: true, { try await session.wallet.prepareWithdrawal(try Rules.exchangeGrin(typed: out), code: secret) }) { out = "" }
    }
}

/// An address at the exchange for a coin that is not GRIN.
private struct OtherCoins: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    @State private var asset = "BTC"
    @State private var network = "polygon"

    private static let networks: [(id: String, name: String)] = [
        ("polygon", "Polygon"), ("avalanche", "Avalanche C-Chain"), ("bsc", "BNB Smart Chain (BEP20)"), ("ethereum", "Ethereum (ERC20)"), ("solana", "Solana (SPL)"), ("tron", "TRON (TRC20)"),
    ]

    private var name: String {
        switch asset {
        case "BTC": return "Bitcoin"
        case "XMR": return "Monero"
        case "WOW": return "Wownero"
        default: return Self.networks.first { $0.id == network }?.name ?? ""
        }
    }

    var body: some View {
        DisclosureGroup(L("Deposit address") + " · BTC, XMR, WOW, USDT") {
            VStack(alignment: .leading, spacing: 8) {
                Hint(L("Address retrieval has not been tested with a live exchange account. Check the address and network in OrkoSwap."))
                Picker(L("Asset"), selection: $asset) { ForEach(["BTC", "XMR", "WOW", "USDT"], id: \.self) { Text(verbatim: $0).tag($0) } }.pickerStyle(.segmented)
                if asset == "USDT" { Picker(L("Network"), selection: $network) { ForEach(Self.networks, id: \.id) { Text(verbatim: $0.name).tag($0.id) } } }
                Text(L("Send only {} on the {} network.", asset, name)).fixedSize(horizontal: false, vertical: true)
                if let found = status.depositAddress, found.query == model.query, found.asset == asset, found.network == wanted, let address = found.address {
                    if let least = found.minimum { Line(L("Minimum deposit"), least + " " + asset) }
                    Text(address).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                    CopyButton(text: address)
                } else {
                    WorkButton(model.query == nil ? L("Get address") : L("Loading…")) { await model.askAddress(session, asset: asset, network: wanted) }
                        .disabled(model.query != nil || !status.can("address") || status.busy)
                }
            }
            .padding(.top, 8)
        }
        // an address belongs to one coin and one network
        .onChange(of: asset) { model.forgetAddress() }
        .onChange(of: network) { model.forgetAddress() }
    }

    private var wanted: String { asset == "USDT" ? network : "" }
}

/// Signing in, and what the exchange is.
private struct AccountPart: View {
    @Environment(Session.self) private var session
    let model: ExchangeModel
    let status: Exchange
    @State private var name = ""
    @State private var password = ""
    @State private var code = ""
    @State private var remember = false
    @State private var turningOff = false

    private static let site = "http://orkoowht3omiom3pvfmsehmiqml5z6nmpo5htj66eozc7lpoomtzfhad.onion/"
    private static let webSite = "https://orkoswap.io/#register"

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !status.logout.isEmpty { Hint(logout) }
            if status.signedIn {
                Text(L("Signed in to OrkoSwap")).font(.headline)
                HStack {
                    WorkButton(L("Sign out of OrkoSwap"), prominent: false) { await model.act(session) { try await session.wallet.signOut() } }.disabled(status.busy)
                    if status.remembered { WorkButton(L("Forget exchange login"), prominent: false) { await model.act(session) { try await session.wallet.forgetSignIn() } }.disabled(status.busy) }
                }
            } else {
                Text(L("Sign in to OrkoSwap")).font(.headline)
                Hint(L("Create your exchange account, confirm email and enable 2FA on its website. Withdrawals require 2FA."))
                TextField(L("Exchange username"), text: $name).textFieldStyle(.roundedBorder).autocorrectionDisabled()
                PasswordField(L("Exchange password"), text: $password)
                PasswordField(L("2FA code"), text: $code)
                Toggle(L("Remember exchange login"), isOn: $remember)
                HStack {
                    WorkButton(L("Sign in")) { await signIn() }.disabled(!status.can("login") || status.busy || name.isEmpty || password.isEmpty || code.isEmpty)
                    if status.remembered { WorkButton(L("Forget exchange login"), prominent: false) { await model.act(session) { try await session.wallet.forgetSignIn() } }.disabled(status.busy) }
                }
                register
            }
            ForEach(status.assets) { asset in Line(asset.id, words(asset)) }
            Divider()
            Hint(L("During the deal, the funds are held by the exchange. This is not an atomic swap."))
            Hint(L("If OrkoSwap disappears, GrinSight cannot return funds held there."))
            Hint(L("Unfilled orders can be cancelled. Getting deposited funds back requires a withdrawal."))
            if turningOff {
                Hint(L("Open orders and funds stay at OrkoSwap. Only this wallet stops talking to it."))
                HStack {
                    WorkButton(L("Turn the exchange off")) {
                        session.forgetExchangeWish()
                        await model.act(session) { if let now = try await session.wallet.turn(.exchange, on: false, direct: false, from: session.connection) { session.changed(now) } }
                        turningOff = false
                    }
                    Button(L("Back")) { turningOff = false }
                }
            } else { Button(L("Turn the exchange off")) { turningOff = true } }
        }
    }

    @ViewBuilder private var register: some View {
        DisclosureGroup(L("Make an OrkoSwap account")) {
            VStack(alignment: .leading, spacing: 8) {
                if status.route == "direct", let page = URL(string: Self.webSite) {
                    Text(verbatim: Self.webSite).textSelection(.enabled)
                    Button(L("Register")) { Platform.open(page) }
                } else {
                    // a browser of the system would go around Tor
                    Hint(L("Open this address in Tor Browser, make the account there, confirm the email and switch on 2FA."))
                    Text(verbatim: Self.site).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    CopyButton(text: Self.site)
                }
            }
            .padding(.top, 8)
        }
    }

    private var logout: String {
        switch status.logout {
        case "confirmed": return L("OrkoSwap confirmed sign-out.")
        case "pending": return L("Waiting for OrkoSwap to confirm sign-out…")
        case "forgotten": return L("Exchange login removed from this device.")
        default: return L("OrkoSwap has not confirmed sign-out. Try again when connected.")
        }
    }

    private func words(_ asset: Exchange.Asset) -> String {
        let deposit = asset.deposit == "open" ? L("Deposits open") : asset.deposit == "closed" ? L("Deposits closed") : L("Deposit status unknown")
        let withdrawal = asset.withdrawal == "open" ? L("Withdrawals open") : asset.withdrawal == "closed" ? L("Withdrawals closed") : L("Withdrawal status unknown")
        let reserves = asset.reserves == "covered" ? L("Reserves covered, according to OrkoSwap") : asset.reserves == "short" ? L("Reserves short, according to OrkoSwap") : L("Reserve status unknown")
        return deposit + " · " + withdrawal + " · " + reserves
    }

    private func signIn() async {
        guard Rules.isCode(code) else {
            await model.act(session) { throw RuleError("characters") }
            return
        }
        let (user, secret, second) = (taken($name), taken($password), taken($code))
        defer { for bytes in [user, secret, second] { bytes.wipe() } }
        let keep = remember
        await model.act(session) { try await session.wallet.signIn(name: user, password: secret, code: second, remember: keep) }
    }
}

extension View {
    /// The frame of something that waits for the owner.
    func panelled() -> some View {
        padding(14).frame(maxWidth: .infinity, alignment: .leading).carded(radius: 12)
    }
}
