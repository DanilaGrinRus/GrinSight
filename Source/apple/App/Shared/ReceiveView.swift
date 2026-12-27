import GrinSightKit
import SwiftUI

/// The address, whether a payment to it can come right now, and the other
/// ways to be paid.
struct ReceiveView: View {
    @Environment(Session.self) private var session
    @State private var typedAmount = ""
    @State private var payer: String?
    @State private var error = ""
    @State private var asking = false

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
            state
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
        let color: Color
        switch session.receiving.address {
        case .ready: (words, symbol, color) = (L("Waiting for a payment. Keep the wallet open."), "checkmark.circle.fill", Color.green)
        case .connecting: (words, symbol, color) = (L("Connecting… Payments to the address will arrive once Tor is ready."), "clock", Color.secondary)
        case .failed: (words, symbol, color) = (L("Payments to the address are not arriving right now."), "exclamationmark.triangle", Color.orange)
        case .withoutTor: (words, symbol, color) = (L("Without Tor, payments to the address do not arrive. You can ask a contact for GRIN instead."), "circle", Color.secondary)
        case .notChosen: (words, symbol, color) = (L("Choose how to connect first: then payments can come to the address."), "circle", Color.secondary)
        case .unknown: (words, symbol, color) = (L("Whether payments to the address arrive is not known yet."), "circle", Color.secondary)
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
        .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))
        .accessibilityElement(children: .contain)
    }

    private var ask: some View {
        VStack(alignment: .leading, spacing: 10) {
            TextField(L("Amount, GRIN"), text: $typedAmount)
                .textFieldStyle(.roundedBorder)
                .onChange(of: typedAmount) { _, typed in
                    let limited = Rules.limited(typed: typed)
                    if limited != typed { typedAmount = limited }
                }
            Picker(L("From"), selection: $payer) {
                Text(L("Anyone: an invoice as a Slatepack")).tag(String?.none)
                ForEach(session.contacts.filter { $0.address != nil && !$0.leftAddress }) { Text($0.name.text).tag(Optional($0.key)) }
            }
            ErrorLine(text: error)
            WorkButton(L("Create")) { await create() }
        }
    }

    private func create() async {
        error = ""
        do {
            let amount = try Rules.amount(typed: typedAmount)
            if let contact = session.contact(payer), let address = contact.address {
                let request = try await session.wallet.issueRequest(amount, payer: address)
                session.sheet = .passOn(Session.PassOn(title: L("Payment request"), note: L("Send this request to the payer. Paste their payment text in Receive."), text: request))
            } else {
                let invoice = try await session.wallet.issueInvoice(amount)
                session.sheet = .passOn(Session.PassOn(title: L("Invoice for {} GRIN", amount.text),
                                                       note: L("Pass this text to whoever pays you. Paste their answer below: the wallet checks it against this invoice and completes the payment. The money is yours when the payment is in a block."),
                                                       text: invoice.slate, answer: .invoice(slateID: invoice.slateID)))
            }
        } catch { self.error = Say.error(error) }
        session.refresh()
    }
}
