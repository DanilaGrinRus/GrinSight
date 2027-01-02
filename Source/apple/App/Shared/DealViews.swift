import GrinSightKit
import SwiftUI

extension Say {
    /// Where a deal stands. "Paid" is said of confirmations in the chain.
    static func deal(_ deal: Deal) -> String {
        switch deal.standing.code {
        case "closed": return L("Closed with no payment")
        case "open": return L("No payment linked yet")
        case "reading": return L("The wallet is reading this payment")
        case "contested": return L("The outcome of this payment is not known yet. Do not pay again.")
        case "failed": return L("The linked payment did not come through. Unlink it.")
        case "on_its_way": return L("The payment is on its way, not in a block yet")
        default: return inBlock(deal.standing, deal.standing.count.map(spaced) ?? "—")
        }
    }

    static func offer(_ offer: Deal.Offer) -> String {
        let words: String
        if let block = offer.block {
            words = L("in block {}", spaced(block))
        } else if let made = offer.made {
            words = L("made at block {}, not in a block yet", spaced(made))
        } else {
            words = L("not in a block yet")
        }
        return words + " · " + String(offer.id.prefix(8)) + "…"
    }

    static func sum(_ deal: Deal) -> String { (deal.pays ? L("You pay") : L("You are paid")) + " " + deal.amountText + " GRIN" }

    static var beingLinked: String { L("The payment is made and is being linked to the deal. Do not pay again.") }
}

/// The deals of one conversation: make one, pay it, link its payment.
struct DealPanel: View {
    @Environment(Session.self) private var session
    let listing: Wallet.Listing
    let dialog: Wallet.Dialog
    /// Puts a line into the reply. It is sent by the owner's press only.
    let say: (String) -> Void
    @State private var making = false
    @State private var sum = ""
    @State private var terms = ""
    @State private var pays = false
    @State private var linking: String?
    /// Pay was held back once: the wallet has a payment of this very sum.
    @State private var warned: String?
    @State private var error = ""
    @State private var note = ""

    private var deals: [Deal] { session.dealBook?.deals.filter { $0.listing == listing.id && $0.thread == dialog.id } ?? [] }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(deals) { deal($0).panelled() }
            if making { form.panelled() } else { Button(L("Make a deal")) { start() }.disabled(session.dealBook == nil) }
            if !note.isEmpty { Hint(note) }
            ErrorLine(text: error)
        }
    }

    private func deal(_ deal: Deal) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(L("Deal {}", String(deal.number))).font(.headline)
                Spacer()
                Text(Say.sum(deal)).fontWeight(.semibold)
            }
            if !deal.terms.isEmpty { Hint(deal.terms) }
            Text(session.made[deal.id] == nil ? Say.deal(deal) : Say.beingLinked).font(.callout)
            if linking == deal.id { offers(deal) } else if deal.standing.code != "closed" { actions(deal) }
        }
    }

    @ViewBuilder private func actions(_ deal: Deal) -> some View {
        if deal.payment != nil {
            WorkButton(L("Unlink the payment"), prominent: false) { await change { try await session.wallet.unlink(deal) } }
        } else {
            HStack {
                WorkButton(deal.pays ? L("Pay") : L("Ask for the payment")) { if deal.pays { await pay(deal) } else { await ask(deal) } }
                    .disabled(session.made[deal.id] != nil)
                Menu(L("More options")) {
                    Button(L("Link the payment")) { linking = deal.id }
                    Button(L("Put the terms into the reply")) { say(proposal(deal)) }
                    Button(L("Close the deal")) { Task { await change { try await session.wallet.close(deal) } } }
                }
                .menuButton()
                .fixedSize()
            }
        }
    }

    @ViewBuilder private func offers(_ deal: Deal) -> some View {
        Hint(!deal.offers.isEmpty ? L("Which of your payments is it? The sum fits exactly.")
            : deal.pays ? L("You have no payment of exactly this sum yet. Pay as usual, then come back here.") : L("No payment of exactly this sum has come yet."))
        ForEach(deal.offers) { offer in
            WorkButton(Say.offer(offer), prominent: false) {
                await change { try await session.wallet.link(deal: deal.id, payment: offer.id) }
                linking = nil
            }
        }
        Button(L("Not now")) { linking = nil }
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L("New deal")).font(.headline)
            Hint(L("It is kept on this device only. The other side sees nothing until you send them the terms."))
            Picker(L("Who pays"), selection: $pays) {
                Text(L("I pay")).tag(true)
                Text(L("I am paid")).tag(false)
            }
            .pickerStyle(.segmented).labelsHidden()
            TextField(L("Sum, GRIN"), text: $sum).textFieldStyle(.themed)
            TextField(L("What you agreed on (optional)"), text: $terms).textFieldStyle(.themed)
            HStack {
                WorkButton(L("Save the deal")) { await make() }.disabled(sum.isEmpty)
                Button(L("Cancel")) { making = false }
            }
        }
    }

    private func start() {
        sum = listing.priceText ?? ""
        terms = ""
        pays = Rules.pays(listing)
        error = ""
        making = true
    }

    private func make() async {
        let amount: Rules.Amount
        do { amount = try Rules.amount(typed: sum) } catch { return self.error = Say.error(error) }
        if await change({ try await session.wallet.makeDeal(listing: listing, dialog: dialog, amount: amount, terms: terms, pays: pays) }) { making = false }
    }

    /// The ordinary send window opens with the sum; it is reviewed and paid
    /// there as any other payment.
    private func pay(_ given: Deal) async {
        error = ""
        // the list on the screen may be older than the last payment
        await session.readDeals()
        let deal = deals.first { $0.id == given.id } ?? given
        guard deal.payment == nil, session.made[deal.id] == nil else { return }
        // An answer lost on the way, or a lock in between, leaves a payment
        // that the deal does not know of: the wallet's own list is asked first.
        if !deal.offers.isEmpty && warned != deal.id {
            warned = deal.id
            return error = L("The wallet already has a payment of this sum that belongs to no deal. If it is for this deal, link it. If not, press Pay again.")
        }
        warned = nil
        let person = session.contact(dialog.person)
        session.sheet = .send(Session.SendStart(contact: person?.active == true ? person?.key : nil, amount: deal.amountText.replacingOccurrences(of: "\u{202F}", with: ""), deal: deal))
    }

    private func ask(_ deal: Deal) async {
        guard let contact = session.contact(dialog.person), contact.active else {
            return error = L("To ask for the payment, exchange contact cards first: send yours and accept theirs.")
        }
        guard let payer = contact.payee(in: session.contacts, mailPays: session.mailPays) else { return error = L("Payments are switched off in GlauxMail.") }
        if await change({ try await session.wallet.ask(payer, for: deal.amount) }) { note = L("The request is sent. It is in the conversation with this contact.") }
    }

    private func proposal(_ deal: Deal) -> String {
        let who = deal.pays ? L("I pay {} GRIN", deal.amountText) : L("You pay {} GRIN", deal.amountText)
        return [deal.title, who, deal.terms].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    @discardableResult
    private func change(_ action: @MainActor () async throws -> Void) async -> Bool {
        error = ""
        note = ""
        var done = false
        do {
            try await action()
            done = true
        } catch { self.error = Say.board(error) }
        await session.readDeals()
        return done
    }
}

/// Every deal of the wallet, and a table of them.
struct AllDealsView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let open: (Deal) -> Void
    @State private var error = ""

    private var deals: [Deal] { session.dealBook?.deals ?? [] }

    var body: some View {
        Panel(title: L("All deals") + " · " + String(deals.count)) {
            Hint(L("The deals are kept on this device only. “Paid” is said by the chain."))
            ForEach(deals) { deal in
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(deal.title.isEmpty ? L("Deal {}", String(deal.number)) : deal.title).font(.headline).lineLimit(1)
                        Spacer()
                        Text(Say.sum(deal)).fontWeight(.semibold)
                    }
                    Hint(L("Deal {}", String(deal.number)) + " · " + Words.date(deal.at, time: false))
                    if !deal.terms.isEmpty { Text(deal.terms) }
                    Text(session.made[deal.id] == nil ? Say.deal(deal) : Say.beingLinked).font(.callout)
                    Button(L("Open the conversation")) {
                        dismiss()
                        open(deal)
                    }
                }
                .panelled()
            }
            if !deals.isEmpty { WorkButton(L("Save the deals to a file"), prominent: false) { await save() } }
            ErrorLine(text: error)
        }
        .task { await session.readDeals() }
    }

    private func save() async {
        let head = [L("Deal No."), L("Made (UTC)"), L("Listing"), L("Terms"), L("Who pays"), L("Sum, GRIN"), L("State"), L("Payment ID")]
        let rows = deals.map { deal in
            [String(deal.number), Words.utc(deal.at), deal.title, deal.terms, deal.pays ? L("I pay") : L("I am paid"), deal.amountText, Say.deal(deal), deal.payment ?? ""]
        }
        await saveTable([head] + rows, sums: [5], name: "grinsight-deals.csv", error: $error)
    }
}
