import GrinSightKit
import SwiftUI

/// Orders with a sum of their own, paid to the wallet's address.
struct TillView: View {
    @Environment(Session.self) private var session
    @State private var orders: [Wallet.Order] = []
    @State private var typedAmount = ""
    @State private var comment = ""
    @State private var error = ""
    @State private var loaded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .bottom) {
                TextField(L("Amount, GRIN"), text: $typedAmount).textFieldStyle(.roundedBorder).frame(maxWidth: 180)
                TextField(L("What for"), text: $comment).textFieldStyle(.roundedBorder)
                WorkButton(L("Order")) { await make() }
            }
            if session.receiving.address != .ready { Hint(L("The buyer pays to your address over Tor. It is not ready now.")) }
            if session.tillAuto == true { Hint(L("Payments of open orders are accepted by themselves.")) }
            ErrorLine(text: error)
            List(orders) { order in
                OrderRow(order: order, state: state(order), ask: ask(order), change: { await change($0) })
            }
            .overlay { if loaded && orders.isEmpty { Text(L("No orders yet.")).foregroundStyle(.secondary) } }
        }
        .padding(16)
        .task { await follow() }
    }

    private func ask(_ order: Wallet.Order) -> UInt64? {
        guard order.slateID == nil, !order.cancelled else { return nil }
        return session.tillAsks[order.amount]
    }

    /// The state of an order is the state of its payment, as the history has it.
    private func state(_ order: Wallet.Order) -> String {
        if order.cancelled { return L("Closed with no payment") }
        guard let slate = order.slateID else { return ask(order) == nil ? L("Waiting for the payment") : L("The payment is here: accept it") }
        guard let payment = session.history.payments.first(where: { $0.incoming && $0.slate == slate }) else { return L("The payment is being taken") }
        guard payment.amountText == order.amountText else { return L("The payment did not come through.") }
        return Say.state(payment)
    }

    private func follow() async {
        while !Task.isCancelled && !session.ended {
            do {
                orders = try await session.wallet.orders()
                loaded = true
            } catch { if !loaded { self.error = Say.error(error) } }
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
        }
    }

    private func make() async {
        await change {
            try await session.wallet.openOrder(try Rules.amount(typed: typedAmount), comment: comment)
            typedAmount = ""
            comment = ""
        }
    }

    private func change(_ action: @MainActor () async throws -> Void) async {
        error = ""
        do { try await action() } catch { self.error = Say.error(error) }
        if let read = try? await session.wallet.orders() { orders = read }
        session.refresh()
    }
}

private struct OrderRow: View {
    @Environment(Session.self) private var session
    let order: Wallet.Order
    let state: String
    let ask: UInt64?
    let change: @MainActor (@MainActor () async throws -> Void) async -> Void

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(L("Order {}", String(order.number)) + (order.comment.isEmpty ? "" : " · " + order.comment)).lineLimit(1)
                Text(state).font(.callout).foregroundStyle(.secondary)
            }
            Spacer()
            Text(order.amountText + " GRIN").monospacedDigit()
            if let ask { WorkButton(L("Accept")) { await change { try await session.wallet.acceptOrder(order, ask: ask) } } }
            if order.slateID == nil && !order.cancelled {
                WorkButton(L("Close"), prominent: false) { await change { try await session.wallet.closeOrder(order) } }
            }
        }
    }
}

struct BoardView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var board: Wallet.Board?
    @State private var shelf = Wallet.Shelf.all
    @State private var others = false
    @State private var rows: [Wallet.Listing] = []
    @State private var chosen: String?
    @State private var search = ""
    @State private var writing = false
    @State private var error = ""

    private var shown: [Wallet.Listing] {
        rows.filter { row in search.isEmpty || [row.title, row.text, row.place].contains { $0.localizedCaseInsensitiveContains(search) } }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let board {
                if !board.available {
                    Hint(L("This copy of the program has no board."))
                } else if !board.enabled {
                    off(board)
                } else {
                    head(board)
                    SideBySide {
                        List(shown, selection: $chosen) { row in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(row.title).lineLimit(1)
                                Text([row.priceText.map { $0 + " GRIN" }, row.place.isEmpty ? nil : row.place].compactMap { $0 }.joined(separator: " · "))
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                            .badge(Int(clamping: row.unseen))
                            .tag(row.id)
                        }
                        .overlay { if rows.isEmpty { Text(board.phase == "ready" ? L("No listings to show.") : L("The board is starting…")).foregroundStyle(.secondary) } }
                        .searchable(text: $search, prompt: Text(L("Find")))
                        .frame(minWidth: 240)
                        if let listing = rows.first(where: { $0.id == chosen }) {
                            ListingView(listing: listing, board: board, reload: { await read(refresh: false) }).id(listing.id)
                        } else {
                            Text(L("Choose a listing")).foregroundStyle(.secondary).frame(maxWidth: .infinity, maxHeight: .infinity)
                        }
                    }
                }
            } else if error.isEmpty {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            ErrorLine(text: error)
        }
        .padding(16)
        .task(id: "\(shelf.rawValue)\(others)") { await follow() }
        .sheet(isPresented: $writing) { if let board { DraftView(board: board, language: model.language.rawValue) } }
    }

    private func head(_ board: Wallet.Board) -> some View {
        HStack {
            Picker(L("Show"), selection: $shelf) {
                Text(L("All")).tag(Wallet.Shelf.all)
                Text(L("Mine")).tag(Wallet.Shelf.mine)
                Text(L("Saved")).tag(Wallet.Shelf.bookmarks)
                Text(L("Replies")).tag(Wallet.Shelf.dialogs)
            }
            .pickerStyle(.segmented).labelsHidden().frame(maxWidth: 360)
            if shelf == .all { Toggle(L("Other programs too"), isOn: $others) }
            Spacer()
            Button(L("New listing")) { writing = true }.disabled(board.phase != "ready" || board.agreement == nil)
            WorkButton(L("Refresh"), prominent: false) { await read(refresh: true) }
        }
    }

    private func off(_ board: Wallet.Board) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L("the board is off")).font(.title3.bold())
            if board.route == "direct" { Hint(L("Relays will see the address of this computer.")) }
            WorkButton(L("Turn on the board")) {
                do {
                    try await session.wallet.enableBoard(true, direct: board.route == "direct")
                    error = ""
                } catch { self.error = Say.error(error) }
                await read(refresh: true)
            }
        }
    }

    private func follow() async {
        rows = []
        var refresh = true
        while !Task.isCancelled && !session.ended {
            await read(refresh: refresh)
            refresh = false
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
        }
    }

    private func read(refresh: Bool) async {
        do {
            let now = try await session.wallet.board()
            board = now
            error = ""
            guard now.enabled else { return }
            let read = try await session.wallet.listings(shelf, others: others, refresh: refresh)
            if !Task.isCancelled, read != rows { rows = read }
        } catch { if board == nil { self.error = Say.error(error) } }
    }
}

struct ListingView: View {
    @Environment(Session.self) private var session
    let listing: Wallet.Listing
    let board: Wallet.Board
    let reload: @MainActor () async -> Void
    @State private var dialogs: [Wallet.Dialog] = []
    @State private var dialog: String?
    @State private var draft = ""
    @State private var error = ""
    @State private var agreed = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text(listing.title).font(.title2.bold()).accessibilityAddTraits(.isHeader)
                if let price = listing.priceText { Text(price + " GRIN").font(.title3) }
                if !listing.place.isEmpty { Hint(listing.place) }
                Text(listing.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                HStack {
                    if listing.own {
                        if !listing.archived { WorkButton(L("Withdraw"), prominent: false) { await act { try await session.wallet.withdraw(listing, agreed: agreement) } }.disabled(!mayPublish) }
                    } else {
                        WorkButton(listing.bookmarked ? L("Remove from saved") : L("Save"), prominent: false) { await act { try await session.wallet.bookmark(listing, !listing.bookmarked) } }
                        WorkButton(L("Hide this author"), prominent: false) { await act { try await session.wallet.hide(listing) } }
                    }
                }
                if listing.pending { Hint(L("The publication is under way.")) }
                Divider()
                if dialogs.count > 1 {
                    Picker(L("Conversation"), selection: $dialog) { ForEach(dialogs) { Text($0.name.isEmpty ? L("Conversation") : $0.name).tag(Optional($0.id)) } }
                }
                ForEach(current?.lines ?? []) { line in
                    HStack {
                        if line.mine { Spacer(minLength: 40) }
                        VStack(alignment: .leading, spacing: 2) {
                            if line.isCard { Hint(L("A contact card. Open it in the previous version of the window for now.")) } else { Text(line.text).textSelection(.enabled) }
                            if line.mine, line.accepted != true { Text(line.accepted == false ? L("Relay refused the reply") : L("Relay acknowledgement is missing")).font(.caption2).foregroundStyle(.secondary) }
                        }
                        .padding(8)
                        .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))
                        if !line.mine { Spacer(minLength: 40) }
                    }
                }
                if current != nil, !listing.external {
                    TextField(L("Reply"), text: $draft, axis: .vertical).lineLimit(1...5).textFieldStyle(.roundedBorder)
                    if board.route == "direct" { Toggle(L("Send directly: relays see the address of this computer"), isOn: $agreed) }
                    WorkButton(L("Send")) { await reply() }.disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !mayPublish)
                }
                ErrorLine(text: error)
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minWidth: 320)
        .task(id: dialog) { await read() }
    }

    private var current: Wallet.Dialog? { dialogs.first { $0.id == dialog } ?? dialogs.first }

    /// A direct publication needs the owner's word; over Tor none is given.
    private var mayPublish: Bool { board.phase == "ready" && (board.route == "tor" || (board.agreement == true && agreed)) }
    private var agreement: Bool { board.agreement == true && agreed }

    private func read() async {
        while !Task.isCancelled && !session.ended {
            if let read = try? await session.wallet.dialogs(listing, selected: dialog) {
                dialogs = read
            }
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
        }
    }

    private func reply() async {
        guard let current else { return }
        await act {
            try await session.wallet.reply(draft.trimmingCharacters(in: .whitespacesAndNewlines), listing: listing, dialog: current, agreed: agreement)
            draft = ""
        }
    }

    private func act(_ action: @MainActor () async throws -> Void) async {
        error = ""
        do { try await action() } catch HostError.timeout {
            error = L("The wallet did not answer in time. Look at the board before trying again.")
        } catch { self.error = Say.error(error) }
        await reload()
        if let read = try? await session.wallet.dialogs(listing, selected: dialog) { dialogs = read }
    }
}

struct DraftView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let board: Wallet.Board
    let language: String
    @State private var draft = Wallet.Draft()
    @State private var price = ""
    @State private var agreed = false
    @State private var error = ""

    var body: some View {
        Panel(title: L("New listing")) {
            Picker(L("Category"), selection: $draft.category) {
                Text(L("Selling")).tag("sell")
                Text(L("Buying")).tag("buy")
                Text(L("Trading")).tag("swap")
                Text(L("Services")).tag("services")
                Text(L("Jobs")).tag("work")
            }
            TextField(L("Listing title"), text: $draft.title).textFieldStyle(.roundedBorder)
            TextField(L("Description"), text: $draft.text, axis: .vertical).lineLimit(3...8).textFieldStyle(.roundedBorder)
            TextField(L("Price, GRIN (optional)"), text: $price).textFieldStyle(.roundedBorder)
            TextField(L("Place (optional)"), text: $draft.place).textFieldStyle(.roundedBorder)
            Hint(L("Everyone can read a listing. Do not write your words, passwords or your home address in it."))
            if board.route == "direct" { Toggle(L("Send directly: relays see the address of this computer"), isOn: $agreed) }
            ErrorLine(text: error)
            WorkButton(L("Publish")) { await publish() }.disabled(draft.title.isEmpty || draft.text.isEmpty || (board.route == "direct" && !agreed))
        }
    }

    private func publish() async {
        error = ""
        do {
            draft.price = nil
            if !price.trimmingCharacters(in: .whitespaces).isEmpty { draft.price = try Rules.amount(typed: price) }
            try await session.wallet.publish(draft, language: language, agreed: board.agreement == true && agreed)
            dismiss()
        } catch HostError.timeout {
            error = L("The wallet did not answer in time. Look at the board before trying again.")
        } catch { self.error = Say.error(error) }
    }
}

/// The exchange has not come to this window yet. What it was set to stays.
struct ExchangeView: View {
    @Environment(Session.self) private var session
    @State private var on: Bool?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(L("The exchange is not in this window yet.")).font(.title3.bold())
            Hint(L("Orders, deposits and withdrawals on OrkoSwap are made in the previous version of the window for now. Your account and your orders are not changed. The version with the previous window opens the same wallet."))
            if on == true { Hint(L("The exchange module of this wallet is on.")) }
        }
        .padding(24)
        .frame(maxWidth: 560, maxHeight: .infinity, alignment: .topLeading)
        .frame(maxWidth: .infinity)
        .task { on = try? await session.wallet.exchangeOn() }
    }
}
