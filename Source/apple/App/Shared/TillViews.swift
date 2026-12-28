import GrinSightKit
import SwiftUI

extension Say {
    /// The state of an order. "Paid" is said of confirmations in the chain.
    static func order(_ order: TillOrder) -> String {
        let count = order.standing.count.map(spaced) ?? "—"
        let words: String
        switch order.standing.code {
        case "closed": return order.late ? L("Closed, but its payment came later") : L("Closed with no payment")
        case "open": words = L("Waiting for the payment")
        case "reading": words = L("The payment is being taken")
        case "on_its_way": words = L("Accepted. Waiting for the buyer's wallet to confirm and send it")
        case "failed", "contested": words = L("The payment did not come through.")
        default: words = inBlock(order.standing, count)
        }
        return order.late ? words + " · " + L("one more payment came for it") : words
    }

    static func inBlock(_ standing: Standing, _ count: String) -> String {
        switch standing.code {
        case "paid": return L("Paid · block {}", count)
        case "paid_by": return L("Paid · in the chain by block {}", count)
        case "gaining": return L("In a block · confirmations: {} of {}", count, standing.of.map(spaced) ?? "—")
        default: return L("In a block, being checked")
        }
    }

    /// Why payments are not taken by themselves.
    static func taking(_ error: any Error) -> String {
        guard case .refused(let name, _, let reason)? = error as? HostError else { return Say.error(error) }
        if name == "wrong_password" { return L("Wrong password") }
        guard name == "refused" else { return Say.error(error) }
        if reason.contains("till") { return L("The orders of the point of sale cannot be read. Payouts stay off so that no order is taken for a payout.") }
        if reason.contains("range proofs") { return L("The wallet has not checked the chain yet. Try again in a few minutes.") }
        return Say.error(error)
    }
}

/// A price in the money of the exchange, by its last trade.
@MainActor
@Observable
final class TillRate {
    private(set) var markets: [Exchange.Market] = []
    /// The market the price is typed in; `nil`: in GRIN.
    var market: Exchange.Market?
    private(set) var rate: (rate: String, at: Date)?

    /// The rate counts for a quarter of an hour. The exchange is asked for the
    /// chosen market once a minute and no more often.
    func follow(_ session: Session) async {
        rate = nil
        while !Task.isCancelled && !session.ended {
            if let status = try? await session.wallet.exchange(market: market?.name ?? "", query: nil, now: Date()), status.enabled, status.phase == "ready" {
                if status.markets != markets { markets = status.markets }
                if let market, status.can("market") { try? await session.wallet.readMarket(market.name) }
            }
            for _ in 0..<(markets.isEmpty ? 2 : 12) {
                if let market {
                    let read: (rate: String, at: Date)? = try? await session.wallet.rate(market: market.name, now: Date())
                    // an answer about the money chosen before does not price in this one
                    guard !Task.isCancelled, self.market?.name == market.name else { return }
                    rate = read
                }
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
    }
}

/// Orders with a sum of their own, paid to the wallet's address.
struct TillView: View {
    enum Page { case order, sales }

    @Environment(Session.self) private var session
    @State private var page = Page.order
    @State private var orders: [TillOrder] = []
    @State private var strange = false
    @State private var shown: String?
    @State private var typed = ""
    @State private var comment = ""
    @State private var error = ""
    @State private var note = ""
    @State private var loaded = false
    @State private var working = false
    @State private var asking = false
    @State private var password = ""
    @State private var rates = TillRate()

    private var current: TillOrder? { orders.first { $0.id == shown } }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Picker(L("Point of sale"), selection: $page) {
                    Text(L("Current order")).tag(Page.order)
                    Text(L("Sales")).tag(Page.sales)
                }
                .pickerStyle(.segmented).labelsHidden().frame(maxWidth: 360)
                if page == .order && session.receiving.address != .ready {
                    Hint(L("Your address is not reachable over Tor yet: a buyer's payment will not arrive."))
                }
                switch page {
                case .order: if let current { order(current) } else { fresh }
                case .sales: sales
                }
                if !note.isEmpty { Hint(note) }
                ErrorLine(text: error)
            }
            .frame(maxWidth: 620, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(16)
        }
        .disabled(working)
        .task { await follow() }
        .task(id: rates.market?.name) { await rates.follow(session) }
        .onDisappear { password = "" }
    }

    // ----- a new order

    private var price: Rules.Amount? {
        guard rates.market != nil else { return try? Rules.amount(typed: typed) }
        return rates.rate.flatMap { Rules.price(typed, rate: $0.rate) }
    }

    private var worth: String {
        guard let market = rates.market, let rate = rates.rate else { return "" }
        return "\(typed.trimmingCharacters(in: .whitespaces)) \(market.asset) · 1 GRIN ≈ \(rate.rate) \(market.asset) · OrkoSwap · \(Words.date(rate.at, time: true))"
    }

    @ViewBuilder private var fresh: some View {
        if !rates.markets.isEmpty {
            Picker(L("Price"), selection: Binding(get: { rates.market?.name }, set: { name in rates.market = rates.markets.first { $0.name == name } })) {
                Text(verbatim: "GRIN").tag(String?.none)
                ForEach(rates.markets) { Text(verbatim: $0.asset).tag(Optional($0.name)) }
            }
            .pickerStyle(.segmented)
        }
        TextField(rates.market.map { L("Price, {}", $0.asset) } ?? L("Sum, GRIN"), text: $typed).amountField().textFieldStyle(.roundedBorder).font(.title2)
        if rates.market != nil && !typed.isEmpty { Hint(price.map { $0.text + " GRIN · " + worth } ?? L("There is no fresh rate for this sum.")) }
        TextField(L("What for (the buyer sees it)"), text: $comment).textFieldStyle(.roundedBorder)
        WorkButton(L("Show to the buyer")) { await make() }.disabled(typed.isEmpty || session.address == nil)
        Divider()
        byItself
    }

    @ViewBuilder private var byItself: some View {
        if session.taking?.till == true {
            Hint(session.taking?.ready == true ? L("Payments of open orders are accepted by themselves.") : L("The point of sale will accept payments after the chain check"))
            WorkButton(L("Turn off"), prominent: false) { await turn { try await session.wallet.endTillByItself() } }
        } else if asking {
            VStack(alignment: .leading, spacing: 10) {
                Text(L("Accept without pressing")).font(.headline)
                Hint(L("A payment of exactly the sum of an open order will be accepted at once. Other sums still wait for you. Once the wallet is locked, turn this on again."))
                if session.taking?.payouts == true { Hint(L("Only one can be on, miner payouts or the point of sale. Turning this on turns the other one off.")) }
                PasswordField(L("Wallet password"), text: $password)
                Row {
                    WorkButton(L("Turn on")) {
                        let secret = taken($password)
                        defer { secret.wipe() }
                        await turn { try await session.wallet.tillByItself(password: secret) }
                    }
                    .disabled(password.isEmpty)
                    Button(L("Cancel")) {
                        password = ""
                        asking = false
                    }
                }
            }
            .panelled()
        } else {
            Button(L("Accept without pressing…")) { asking = true }.disabled(session.taking == nil)
        }
    }

    // ----- the order the buyer looks at

    @ViewBuilder private func order(_ order: TillOrder) -> some View {
        VStack(spacing: 12) {
            Text(L("Order {}", String(order.number)) + (order.comment.isEmpty ? "" : " · " + order.comment)).foregroundStyle(Paint.muted)
            Text(order.amountText + " GRIN").font(.system(size: 40, weight: .bold)).monospacedDigit().minimumScaleFactor(0.5).lineLimit(1)
            if !order.worth.isEmpty { Hint(order.worth) }
            if let ask = order.ask {
                // right under the sum: the buyer's wallet waits for less than a minute
                WorkButton(L("Payment arrived: accept {} GRIN", order.amountText)) {
                    await change {
                        if !(try await session.wallet.acceptOrder(order, ask: ask)) {
                            note = L("The reply is saved, but Tor did not take it. Give it to the buyer from “All payments”.")
                        }
                    }
                }
                .controlSize(.large)
            } else {
                Text(Say.order(order)).font(order.standing.isPaid ? .title2.bold() : .body.bold())
                    .foregroundStyle(order.standing.isPaid ? Paint.ok : Paint.text).multilineTextAlignment(.center)
            }
            if order.standing.code == "open" && order.ask == nil, let address = session.address {
                QRCode(text: address.full).frame(width: 280, height: 280)
                Hint(L("Send exactly this sum to this address from a Grin wallet with Tor. The code holds the address only: the sum is typed by hand."))
                if order.moved { Hint(L("A tiny part is added to the sum: another open order asks for the same one.")) }
                AddressView(address: address)
                if strange { Hint(L("A payment of another sum has come to your address. It is not of this order: look at it on the main screen.")) }
            }
            if order.canReopen {
                WorkButton(L("Open the order again"), prominent: false) { await change { try await session.wallet.reopenOrder(order) } }
                Hint(L("If the buyer has not paid, open the order again. A payment that comes late is not lost."))
            }
            Row {
                if order.standing.code == "open" { WorkButton(L("Close with no payment"), prominent: false) { await change { try await session.wallet.closeOrder(order) } } }
                Button(L("Next order")) {
                    shown = nil
                    typed = ""
                    comment = ""
                    error = ""
                    note = ""
                }
                .buttonStyle(.main)
            }
        }
        .frame(maxWidth: .infinity)
    }

    // ----- the sales

    @ViewBuilder private var sales: some View {
        if loaded && orders.isEmpty { Text(L("No orders yet.")).foregroundStyle(Paint.muted) }
        ForEach(orders.prefix(50)) { order in
            Button {
                shown = order.id
                page = .order
                error = ""
                note = ""
            } label: {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L("Order {}", String(order.number)) + (order.comment.isEmpty ? "" : " · " + order.comment)).lineLimit(1)
                        Text(Say.order(order)).font(.caption).foregroundStyle(Paint.muted)
                    }
                    Spacer()
                    VStack(alignment: .trailing, spacing: 2) {
                        Text(order.amountText + " GRIN").monospacedDigit()
                        Text(Words.date(order.at, time: false)).font(.caption).foregroundStyle(Paint.muted)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .combine)
        }
        if orders.count > 50 { Hint(L("Earlier orders: {}. They are in the file.", String(orders.count - 50))) }
        if !orders.isEmpty {
            WorkButton(L("Save the sales to a file"), prominent: false) { await save() }
            Hint(L("The file holds the orders and their payments. Your balance, keys and messages are not in it."))
        }
    }

    private func save() async {
        let head = [L("Order No."), L("Made (UTC)"), L("Sum, GRIN"), L("Price and rate"), L("What for"), L("State"), L("Block"), L("Payment ID")]
        let rows = orders.map { order in
            [String(order.number), Words.utc(order.at), order.amountText, order.worth, order.comment, Say.order(order), order.block.map { String($0) } ?? "", order.payment ?? ""]
        }
        await saveTable([head] + rows, sums: [2], name: "grinsight-sales.csv", error: $error)
    }

    // ----- the host

    private func follow() async {
        while !Task.isCancelled && !session.ended {
            await read()
            do { try await Task.sleep(for: .seconds(2)) } catch { return }
        }
    }

    private func read() async {
        do {
            let read = try await session.wallet.orders(history: session.history, waiting: session.waiting)
            if read.orders != orders { orders = read.orders }
            strange = read.strange
            loaded = true
        } catch { if !loaded { self.error = Say.error(error) } }
    }

    private func make() async {
        guard comment.trimmingCharacters(in: .whitespaces).unicodeScalars.count <= 200 else { return error = L("The note is longer than 200 characters.") }
        var amount: Rules.Amount?
        if rates.market == nil {
            do { amount = try Rules.amount(typed: typed) } catch { return self.error = Say.error(error) }
        } else { amount = price }
        guard let amount else { return error = L("There is no fresh rate for this sum. Type the sum in GRIN.") }
        let said = rates.market == nil ? "" : worth
        await change { shown = try await session.wallet.openOrder(amount, comment: comment.trimmingCharacters(in: .whitespaces), worth: said) }
    }

    private func change(_ action: @MainActor () async throws -> Void) async {
        error = ""
        note = ""
        working = true
        do { try await action() } catch { self.error = Say.error(error) }
        await read()
        working = false
        session.refresh()
    }

    private func turn(_ action: @MainActor () async throws -> Void) async {
        error = ""
        do {
            try await action()
            asking = false
        } catch { self.error = Say.taking(error) }
        session.refresh()
    }
}

/// Saves a table where the owner says; `error` gets the words of a failure.
@MainActor
func saveTable(_ rows: [[String]], sums: [UInt64], name: String, error: Binding<String>) async {
    do { error.wrappedValue = await Platform.save(try Rules.table(rows, sums: sums), name: name) ?? "" } catch let failure { error.wrappedValue = Say.error(failure) }
}
