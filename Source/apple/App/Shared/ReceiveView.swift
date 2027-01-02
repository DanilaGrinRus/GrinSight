import GrinSightKit
import SwiftUI

/// The address, whether a payment to it can come right now, and the other
/// ways to be paid.
struct ReceiveView: View {
    @Environment(Session.self) private var session
    @State private var typedAmount: String
    @State private var payer: String?
    @State private var error = ""
    @State private var asking: Bool

    /// With a payer or an amount the page opens on asking for it.
    init(payer: String? = nil, amount: String = "") {
        _payer = State(initialValue: payer)
        _typedAmount = State(initialValue: amount)
        _asking = State(initialValue: payer != nil || !amount.isEmpty)
    }

    var body: some View {
        Panel(title: L("Receive")) {
            if let address = session.address {
                HStack {
                    Spacer()
                    QRCode(text: address.full).frame(width: 220, height: 220)
                    Spacer()
                }
                AddressView(address: address)
            } else {
                Hint(L("address unavailable"))
            }
            // without an address nothing can be said to wait for a payment
            if session.address != nil || session.receiving.address != .ready { state }
            HStack {
                Button(L("Ask for GRIN")) { asking.toggle() }
                Button(L("Payment text")) { session.sheet = .read("") }
            }
            if asking { ask }
        }
    }

    /// The true state, in calm words: working without Tor is a choice.
    private var state: some View {
        let words: String
        let symbol: String
        let color: Paint
        switch session.receiving.address {
        case .ready: (words, symbol, color) = (L("Waiting for a payment. Keep the wallet open."), "checkmark.circle.fill", Paint.ok)
        case .connecting: (words, symbol, color) = (L("Connecting… Payments to the address will arrive once Tor is ready."), "clock", Paint.muted)
        case .failed: (words, symbol, color) = (L("Payments to the address are not arriving right now."), "exclamationmark.triangle", Paint.warn)
        case .withoutTor: (words, symbol, color) = (L("Without Tor, payments to the address do not arrive. You can ask a contact for GRIN instead."), "circle", Paint.muted)
        case .notChosen: (words, symbol, color) = (L("Choose how to connect first: then payments can come to the address."), "circle", Paint.muted)
        case .unknown: (words, symbol, color) = (L("Whether payments to the address arrive is not known yet."), "circle", Paint.muted)
        }
        return HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: symbol).foregroundStyle(color).accessibilityHidden(true)
            Text(words).fixedSize(horizontal: false, vertical: true)
            if session.receiving.address == .failed {
                Spacer()
                Button(L("Check the connection")) {
                    session.sheet = nil
                    session.page = .connection
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .carded(radius: 10)
        .accessibilityElement(children: .contain)
    }

    private var ask: some View {
        VStack(alignment: .leading, spacing: 10) {
            TextField(L("Amount, GRIN"), text: $typedAmount)
                .textFieldStyle(.themed)
                .onChange(of: typedAmount) { _, typed in
                    let limited = Rules.limited(typed: typed)
                    if limited != typed { typedAmount = limited }
                }
            Picker(L("From"), selection: $payer) {
                Text(L("Anyone: an invoice as a Slatepack")).tag(String?.none)
                ForEach(session.contacts.filter { $0.active || ($0.address != nil && !$0.leftAddress) }) { Text($0.name.text).tag(Optional($0.key)) }
            }
            ErrorLine(text: error)
            WorkButton(L("Create")) { await create() }
        }
    }

    private func create() async {
        let window = session.sheet?.id
        error = ""
        do {
            let amount = try Rules.amount(typed: typedAmount)
            if let contact = session.contact(payer), contact.active, !session.pays(contact), contact.address == nil { throw RuleError("mail_payments_off") }
            if let contact = session.contact(payer), contact.active, session.pays(contact) {
                // the request is a card in the conversation; it is paid from there
                try await session.wallet.ask(contact, for: amount)
                session.turn(from: window, to: nil)
                session.note = L("The request is sent. It is in the conversation with this contact.")
            } else if let contact = session.contact(payer), let address = contact.address {
                let request = try await session.wallet.issueRequest(amount, payer: address)
                session.turn(from: window, to: .passOn(Session.PassOn(title: L("Payment request"), note: L("Send this request to the payer. Paste their payment text in Receive."), text: request, isKept: false)))
            } else {
                let invoice = try await session.wallet.issueInvoice(amount)
                session.turn(from: window, to: .passOn(Session.PassOn(title: L("Invoice for {} GRIN", amount.text),
                                                       note: L("Pass this text to whoever pays you. Paste their answer below: the wallet checks it against this invoice and completes the payment. The money is yours when the payment is in a block."),
                                                       text: invoice.slate, answer: .invoice(slateID: invoice.slateID))))
            }
        } catch { self.error = session.told(Say.error(error), in: window) }
        session.refresh()
    }
}
