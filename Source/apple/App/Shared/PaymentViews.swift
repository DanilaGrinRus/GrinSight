import GrinSightKit
import SwiftUI

extension Session {
    /// Stops a payment that is not signed. A refusal keeps the reserve.
    func cancel(op: String) async {
        do {
            try await wallet.cancel(op: op)
            if case .confirm(let shown, _)? = sheet, shown == op { sheet = nil }
        } catch let error as HostError where error.name == "refused" {
            note = L("The wallet will not let this payment go: it is already confirmed, already cancelled, or locked after a restore. Look at it in the payments")
        } catch {
            note = Say.error(error)
        }
        refresh()
    }

    /// The text of a prepared payment again, with a place for the reply.
    func passOnAgain(op: String) async {
        let window = sheet?.id
        do {
            let texts = try await wallet.preparedText(op: op)
            turn(from: window, to: .passOn(PassOn(title: L("Pass on to the recipient"), note: L("The payment text, if the recipient lost it. Paste their reply below."),
                                   text: texts.slate, answer: .payment(op: op, slateID: texts.slateID), torOp: texts.canGoOverTor && onion.configured ? op : nil)))
        } catch { note = Say.error(error) }
    }
}

struct SendView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let start: Session.SendStart

    enum Way: String, CaseIterable, Identifiable {
        case contact, address, byHand
        var id: String { rawValue }
        @MainActor var title: String {
            switch self {
            case .contact: return L("To a contact")
            case .address: return L("To an address")
            case .byHand: return L("By hand")
            }
        }
    }

    @State private var way = Way.address
    @State private var contactKey: String?
    @State private var typedAddress = ""
    @State private var typedAmount = ""
    @State private var includesFee = false
    @State private var confirmsItself = true
    @State private var price: Wallet.Price?
    @State private var priced: Wallet.SendForm?
    @State private var priceNote = ""
    @State private var error = ""
    @State private var sending = false
    /// Tor instead of the contact's channel, for this payment only.
    @State private var overTor = false
    @State private var replacing: String?
    /// The price is asked for again after a refusal.
    @State private var round = 0
    /// The owner's own choice of coins; off: the wallet chooses.
    @State private var choosing = false
    @State private var coins: [Wallet.Coin] = []
    @State private var picked = Set<String>()
    @State private var spendKept = false
    /// What an exchange tells deposits apart by.
    @State private var memo = ""

    private var handOnly: Bool { session.byHandOnly && replacing == nil }
    private var usesMemo: Bool { way != .contact && !memo.isEmpty }
    private var payable: [Contact] { session.contacts.filter { $0.active && !$0.leftAddress && session.pays($0) } }
    private var withoutTor: Bool { session.torOff || session.connection?.isDirect == true }

    var body: some View {
        Panel(title: L("Send")) {
            if let deal = start.deal { Hint(L("Deal {}", String(deal.number)) + " · " + Say.sum(deal) + (deal.terms.isEmpty ? "" : " · " + deal.terms)) }
            if replacing != nil { Hint(L("The payment cut short is cancelled first, then the same sum goes to the same contact.")) }
            if handOnly {
                Hint(L("Delivery is set to “By hand” in Settings: contacts and Tor are not offered here."))
                Button(L("Allow delivery to contacts")) {
                    session.save("delivery", "tor")
                    fill()
                }
            } else { Picker(L("Send"), selection: $way) { ForEach(Way.allCases) { Text($0.title).tag($0) } }.pickerStyle(.segmented).labelsHidden().disabled(replacing != nil || sending) }
            recipient.disabled(replacing != nil || sending)
            // the sum of a deal is paid as it was agreed on
            TextField(L("Amount, GRIN"), text: $typedAmount)
                .textFieldStyle(.themed)
                .disabled(start.deal != nil)
                .onChange(of: typedAmount) { _, typed in
                    let limited = Rules.limited(typed: typed)
                    if limited != typed { typedAmount = limited }
                }
            HStack {
                ForEach(["25", "50", "100"], id: \.self) { percent in
                    Button(percent + " %") { share(percent) }.controlSize(.small)
                }
            }
            .disabled(usesMemo || start.deal != nil)
            Toggle(L("Fee from amount"), isOn: $includesFee).disabled(usesMemo || start.deal != nil)
            if way == .contact && !overTor { Toggle(L("Confirm the reply automatically"), isOn: $confirmsItself) }
            if !model.concealed, let reserved = session.home.balance?.reservedText { Hint(L("In reserve: {} GRIN, held by unfinished payments.", reserved)) }
            if let price, isPriced(form ?? textForm) {
                Line(L("The recipient gets"), price.amountText + " GRIN")
                Line(L("Network fee"), price.feeText + " GRIN")
                Line(L("Total debit"), price.debitText + " GRIN", strong: true)
                if price.lowered { Hint(L("Amount reduced to the maximum: {}. The fee is {}", price.enteredText, price.feeText)) }
            } else if !priceNote.isEmpty {
                Hint(priceNote)
            }
            DisclosureGroup(L("Choose the outputs to pay with"), isExpanded: $choosing) {
                CoinPicker(coins: coins, picked: $picked, spendKept: $spendKept).padding(.top, 8)
            }
            if way != .contact && replacing == nil && start.deal == nil { exchangeMemo }
            if !session.home.ready && !session.home.soon { Hint(Say.wait(session.home.wait)) }
            ErrorLine(text: error)
            HStack {
                if way != .byHand {
                    Button(sending ? L("Sending…") : L("Send")) { Task { await send(form) } }
                        .buttonStyle(.main)
                        .disabled(sending || !isPriced(form))
                        .keyboardShortcut(.defaultAction)
                }
                if replacing == nil {
                    Button(L("Copy the Slatepack")) { Task { await send(textForm) } }
                        .disabled(sending || !isPriced(textForm))
                }
            }
            .controlSize(.large)
            if replacing == nil && way != .byHand { Hint(L("A Slatepack is a text: pass it on in any chat, then paste the reply.")) }
        }
        .onAppear { fill() }
        .task(id: Question(form: form ?? textForm, ready: session.home.ready, round: round)) { await ask() }
        .task(id: choosing) {
            guard choosing else { return picked = [] }
            do { coins = try await session.wallet.coins().list } catch { self.error = Say.error(error) }
        }
        .interactiveDismissDisabled(sending)
    }

    /// What the price is asked for. A wallet that has just become ready may
    /// have one it could not give before.
    private struct Question: Equatable {
        let form: Wallet.SendForm?
        let ready: Bool
        let round: Int
    }

    /// An exchange that takes everybody's GRIN at one address knows whose it is
    /// by the decimals of the sum, so nothing may change that sum.
    private var exchangeMemo: some View {
        DisclosureGroup(L("How to send to Gate (MEMO)")) {
            VStack(alignment: .leading, spacing: 8) {
                Hint(L("Gate takes the GRIN of all its users at one address. It tells whose payment it is by the amount: its decimals must be your MEMO."))
                TextField(L("Your MEMO on Gate"), text: $memo).textFieldStyle(.themed)
                    .onChange(of: memo) {
                        let sum = Rules.amount(typedAmount, memo: memo)
                        if !sum.isEmpty { typedAmount = sum }
                        if usesMemo { includesFee = false }
                    }
                if usesMemo {
                    Hint(Rules.isMemo(memo, of: typedAmount) ? L("The decimals of {} GRIN are your MEMO.", typedAmount)
                        : L("The decimals of the amount are not your MEMO: Gate would not credit it to you. Correct the amount or the MEMO (up to 9 digits)."))
                }
                Hint(L("Decimals that do not match the MEMO reach the exchange but not your account; only Gate's support can return them. Gate may change its rules: check its deposit page before you send."))
            }
            .padding(.top, 8)
        }
    }

    @ViewBuilder private var recipient: some View {
        switch way {
        case .contact:
            if payable.isEmpty {
                Hint(L("There are no contacts with a working channel yet. Add one under People."))
            } else {
                Picker(L("Contact"), selection: $contactKey) {
                    Text(L("Choose a contact")).tag(String?.none)
                    ForEach(payable) { Text($0.name.text + " · " + ($0.isGlaux ? "GlauxMail" : "Nostr")).tag(Optional($0.key)) }
                    // one that was asked for from elsewhere and cannot be paid: the reason is said below
                    if let chosen = session.contact(contactKey), !payable.contains(where: { $0.key == chosen.key }) { Text(chosen.name.text).tag(Optional(chosen.key)) }
                }
                .onChange(of: contactKey) { overTor = false }
                if session.contact(contactKey)?.name.suspicious == true { Hint(L("Look-alike or hidden letters in this name: compare the address.")) }
                if let contact = session.contact(contactKey) { delivery(contact) }
            }
        case .address:
            if withoutTor {
                Hint(L("You work without Tor, so the payment is not carried to the address by itself. Choose “By hand” and pass the text on, or a contact."))
            }
            addressField
        case .byHand:
            Hint(L("The wallet gives you a text. Pass it to the recipient any way you like and paste their reply."))
            addressField
        }
    }

    /// How the payment travels, and who learns this computer's address from it.
    @ViewBuilder private func delivery(_ contact: Contact) -> some View {
        let seen = overTor ? "" : whoSees(contact)
        if !overTor, !session.pays(contact) { Hint(L("Payments are switched off in GlauxMail.")) }
        Hint((overTor ? L("The recipient's wallet must be open now.")
            : contact.isGlaux ? L("The payment goes straight from wallet to wallet.")
            : L("The payment waits for the recipient for up to 7 days.")) + (seen.isEmpty ? "" : " " + seen))
        if overTor, contact.addressClaimed { Hint(L("The address came with the link and is not confirmed by a reply yet. Ask the person before you pay to it.")) }
        if !seen.isEmpty, contact.address != nil, !withoutTor, session.receiving.address == .ready {
            Button(L("Send this one over Tor")) { overTor = true }.controlSize(.small).disabled(sending)
        }
    }

    private func whoSees(_ contact: Contact) -> String {
        // the route of a straight channel is not told to this window yet
        if contact.isGlaux { return L("This contact may see your IP address.") }
        return session.connection?.isDirect == true || session.connection?.nostrDirect == true ? L("The relay sees your IP address.") : ""
    }

    private var addressField: some View {
        TextField(way == .byHand ? L("Recipient's address (optional)") : L("Recipient's address"), text: $typedAddress)
            .textFieldStyle(.themed)
            .autocorrectionDisabled()
            .font(.system(.body, design: .monospaced))
    }

    /// The whole form when it can be priced.
    private var form: Wallet.SendForm? { (try? readRecipient()).flatMap { form(to: $0) } }

    /// The same payment as a text to pass on: to the one chosen, or to nobody by name.
    private var textForm: Wallet.SendForm? { replacing == nil ? textRecipient.flatMap { form(to: $0) } : nil }

    private var textRecipient: Wallet.Recipient? {
        if way == .contact {
            guard let contact = session.contact(contactKey) else { return .byHand(nil) }
            return contact.leftAddress ? nil : .byHand(contact.address)
        }
        if typedAddress.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return .byHand(nil) }
        return (try? addressToPay(typedAddress)).map { .byHand($0) }
    }

    /// The fee does not depend on whom the payment goes to: the price on the
    /// screen belongs to every form that differs only in that.
    private func isPriced(_ wanted: Wallet.SendForm?) -> Bool {
        guard price != nil, var asked = priced, let wanted else { return false }
        asked.recipient = wanted.recipient
        asked.confirmsItself = wanted.confirmsItself
        return asked == wanted
    }

    private func form(to recipient: Wallet.Recipient) -> Wallet.SendForm? {
        guard let amount = try? Rules.amount(typed: typedAmount) else { return nil }
        var toContact = false
        if case .contact = recipient { toContact = true }
        let chosen = choosing ? coins.filter { picked.contains($0.commit) } : []
        if chosen.contains(where: \.kept) && !spendKept { return nil }
        // a sum with a MEMO goes exactly as typed or not at all
        if usesMemo && (includesFee || !Rules.isMemo(memo, of: typedAmount)) { return nil }
        return Wallet.SendForm(amount: amount, includesFee: includesFee, lowerToFit: !usesMemo && start.deal == nil, recipient: recipient,
                               inputs: chosen.map(\.commit).sorted(), spendKept: spendKept,
                               confirmsItself: toContact && confirmsItself)
    }

    private func readRecipient() throws -> Wallet.Recipient {
        switch way {
        case .contact:
            guard let contact = session.contact(contactKey), contact.active else { throw RuleError("no_contact") }
            // its proof would name the address that was left
            if contact.leftAddress { throw RuleError("left_address") }
            if !overTor, !session.pays(contact) { throw RuleError("mail_payments_off") }
            if overTor {
                guard let address = contact.address else { throw RuleError("no_contact") }
                return .address(address)
            }
            return .contact(contact)
        case .address:
            return .address(try addressToPay(typedAddress))
        case .byHand:
            let typed = typedAddress.trimmingCharacters(in: .whitespacesAndNewlines)
            if typed.isEmpty { return .byHand(nil) }
            return .byHand(try addressToPay(typed))
        }
    }

    /// The old words of somebody who moved may be in other hands: nothing goes
    /// to that address, nor by hand.
    private func addressToPay(_ typed: String) throws -> Rules.Address {
        let address = try Rules.address(typed: typed, network: session.network)
        if Contact.onlyLeft(address, in: session.contacts) { throw RuleError("left_address") }
        return address
    }

    private func fill() {
        typedAmount = start.amount
        typedAddress = start.address
        contactKey = start.contact
        // kept away from GlauxMail, the payment goes to the other entry of the same person
        if let contact = session.contact(contactKey), !session.pays(contact), let other = session.contact(contact.linkedKey), other.active { contactKey = other.key }
        confirmsItself = session.confirmsItself
        replacing = start.replacing
        if handOnly {
            way = .byHand
            if let contact = session.contact(start.contact), let address = contact.address { typedAddress = address.full }
        } else if start.contact != nil { way = .contact } else if !start.address.isEmpty { way = .address } else { way = payable.isEmpty ? .address : .contact }
    }

    private func share(_ percent: String) {
        guard let available = session.home.balance?.spendable,
              let part = try? Rules.call("amount.share", ["available": .string(available), "percent": .string(percent)]) else { return }
        typedAmount = part["text"].string ?? ""
        if part["whole"].isTrue { includesFee = true }
    }

    private func ask() async {
        // a price on the screen does not change under the owner's hand: a new
        // block is no reason, a refusal takes it away before asking
        if isPriced(form ?? textForm) { return }
        price = nil
        priceNote = ""
        guard let form = form ?? textForm else {
            if !typedAmount.isEmpty {
                do { _ = try Rules.amount(typed: typedAmount) } catch { priceNote = Say.error(error) }
            }
            if way == .contact, session.contact(contactKey)?.leftAddress == true { priceNote = Say.leftAddress }
            if priceNote.isEmpty, way != .contact, !typedAddress.isEmpty {
                do { _ = try readRecipient() } catch { priceNote = Say.address(error) }
            }
            return
        }
        // the next letter comes sooner than an answer: ask for a form at rest
        do { try await Task.sleep(for: .milliseconds(300)) } catch { return }
        priceNote = L("Calculating network fee…")
        // A price only reads: after a refusal or a lost answer it is asked for
        // again, until it comes or the form changes.
        while !Task.isCancelled {
            do {
                let price = try await session.wallet.price(form, replacing: replacing)
                guard !Task.isCancelled else { return }
                self.price = price
                priced = form
                priceNote = ""
                return
            } catch {
                guard !Task.isCancelled else { return }
                priceNote = Say.error(error)
            }
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
        }
    }

    private func send(_ wanted: Wallet.SendForm?) async {
        guard !sending, let form = wanted, let price, isPriced(form) else { return }
        if case .address = form.recipient {
            if withoutTor {
                error = L("You work without Tor, so the payment is not carried to the address by itself. Choose “By hand” and pass the text on, or a contact.")
                return
            }
        }
        let window = session.sheet?.id
        // the person of this payment, whatever the window shows by the time it is made
        let person = way == .contact ? session.contact(contactKey) : nil
        sending = true
        error = ""
        defer { sending = false }
        switch await session.wallet.submit(form, price: price, replacing: replacing) {
        case .refusedAfterCancel(let why):
            replacing = nil
            error = session.told(L("The earlier payment is cancelled, its money is free. The new one was not made:") + " " + Say.error(why), in: window)
            askAgain()
        case .refused(let why):
            error = session.told(Say.error(why), in: window)
            askAgain()
        case .unknown:
            Troubles.command("payment", failed: true, now: Date())
            session.turn(from: window, to: nil)
            session.note = L("The payment result is unknown. Check All payments before sending again.")
        case .recovered(let op):
            session.turn(from: window, to: nil)
            session.note = L("Payment {} was already prepared. Check All payments before starting another one.", String(op.prefix(8)))
            await session.wallet.acknowledge(op: op)
        case .prepared(let op, let slate, let slateID, let tor):
            Troubles.command("payment", failed: false, now: Date())
            if let deal = start.deal, fits(deal, form, person: person) { session.paid(deal, op: op) }
            show(form, person: person, op: op, slate: slate, slateID: slateID, tor: tor, from: window)
            await session.wallet.acknowledge(op: op)
        }
        session.refresh()
    }

    private func askAgain() {
        price = nil
        priced = nil
        round += 1
    }

    /// Another person chosen in this window is not the one of the deal.
    private func fits(_ deal: Deal, _ form: Wallet.SendForm, person: Contact?) -> Bool {
        guard form.amount.nano == deal.amount.nano else { return false }
        // a text made for a person is judged by that person too
        if let person, let expected = start.contact { return person.key == expected || person.linkedKey == expected }
        return true
    }

    private func show(_ form: Wallet.SendForm, person: Contact?, op: String, slate: String, slateID: String?, tor: Result<Void, HostError>?, from window: String?) {
        let answer = Session.PassOn.Answer.payment(op: op, slateID: slateID)
        switch form.recipient {
        case .contact(let contact):
            session.turn(from: window, to: nil)
            session.note = form.confirmsItself
                ? L("Keep the wallet unlocked until {} replies: otherwise the payment cannot be confirmed.", contact.name.text)
                : L("Queued for {} via {}. Confirm the payment under Waiting for you once they reply.", contact.name.text, contact.isGlaux ? "GlauxMail" : "Nostr")
        case .byHand:
            // locked or turned to another window meanwhile: nothing is put on the clipboard unasked
            if session.sheet?.id == window { Platform.copy(slate) }
            session.turn(from: window, to: .passOn(Session.PassOn(
                title: L("Pass on to the recipient") + (person.map { " · " + $0.name.text } ?? ""),
                note: L("The text is copied. Send it to the recipient any way you like. They paste it into their wallet and send a reply — paste the reply below. The money is reserved until the payment is in a block or cancelled."),
                text: slate, answer: answer)))
        case .address:
            if case .success? = tor {
                session.turn(from: window, to: .passOn(Session.PassOn(
                    title: L("Payment sent over Tor"),
                    note: L("When the wallet at this address answers, the payment appears under “Waiting for you”, where you confirm it. If Tor does not reach it, pass this same text by hand."),
                    text: slate, answer: answer, waitsForTor: true, torOp: op)))
            } else {
                var why = ""
                if case .failure(let error)? = tor { why = Say.error(error) + " " }
                session.turn(from: window, to: .passOn(Session.PassOn(
                    title: L("Payment prepared — Tor did not take it"),
                    note: why + L("The payment is prepared and the money reserved. Send it over Tor again with the button below, or pass this text to the recipient by hand and paste their reply."),
                    text: slate, answer: answer, torOp: op)))
            }
        }
    }
}

/// The review before a payment is confirmed: whom, how much, what it costs.
struct ConfirmView: View {
    @Environment(Session.self) private var session
    let op: String
    let reply: String?
    @State private var review: Wallet.Review?
    @State private var error = ""
    @State private var working = false
    /// The answer was lost: neither a second confirmation nor a cancel.
    @State private var unsure = false

    var body: some View {
        Panel(title: L("Confirm the payment")) {
            if let review {
                who(review.who)
                Line(L("The recipient gets"), review.amountText + " GRIN")
                Line(L("Network fee"), review.feeText + " GRIN")
                Line(L("Total debit"), review.totalText + " GRIN", strong: true)
                Hint(L("Once you confirm, the payment cannot be cancelled. Keep the wallet unlocked until then."))
                if let doubt { torDoubt(doubt) }
                if !session.home.ready { Hint(Say.wait(session.home.wait)) }
                ErrorLine(text: error)
                if !unsure {
                    HStack {
                        Button(working ? L("Confirming…") : L("Confirm and send")) { Task { await confirm() } }
                            .buttonStyle(.main)
                            .controlSize(.large)
                            .disabled(working || !session.home.ready)
                        if review.canCancel { WorkButton(L("Cancel the payment"), prominent: false) { await cancel() }.disabled(working) }
                    }
                }
            } else if error.isEmpty {
                ProgressView(L("Checking…"))
            } else {
                ErrorLine(text: error)
            }
        }
        .task { await read() }
        .interactiveDismissDisabled(working)
    }

    /// Why a payment confirmed now may not go out at once. No doubt here is
    /// no proof: the Tor of the chain program starts only with a payment.
    private var doubt: String? {
        guard !session.torOff, let connection = session.connection, !connection.isDirect else { return nil }
        if session.home.notSent { return L("An earlier payment could not be sent through Tor and is still waiting") }
        let relaysDown = !connection.nostrDirect && session.transport.configured && session.transport.phase == "down"
        return relaysDown || session.receiving.address == .failed ? L("Tor is not working on this device now") : nil
    }

    /// The wallet sends every payment by its chosen way and no other: a way
    /// around Tor is a choice for the whole wallet, made on its own page.
    private func torDoubt(_ doubt: String) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Hint(doubt + ". " + L("A payment confirmed now waits until Tor works again. To send it now, choose another connection for the wallet first."))
            Button(L("Choose the connection")) {
                session.sheet = nil
                session.page = .connection
            }
        }
    }

    @ViewBuilder private func who(_ who: Wallet.Review.Who) -> some View {
        switch who {
        case .contact(let name, let address):
            Line(L("Recipient"), name.text, strong: true)
            if name.suspicious { Hint(L("Look-alike or hidden letters in this name: compare the address.")) }
            if let address { AddressView(address: address) }
        case .unknown(let address):
            Line(L("Recipient"), L("Not an address of your contacts"), strong: true)
            if let address { AddressView(address: address) }
            Hint(L("Check the address with the recipient another way."))
        case .noAddress:
            Line(L("Recipient"), L("A recipient without an address"), strong: true)
            Hint(L("The payment will have no payment proof."))
        case .broken:
            ErrorLine(text: L("Broken address"))
        }
    }

    private func read() async {
        do { review = try await session.wallet.review(op: op, reply: reply, contacts: session.contacts) } catch { self.error = Say.error(error) }
    }

    private func cancel() async {
        session.note = ""
        await session.cancel(op: op)
        error = session.note
    }

    private func confirm() async {
        guard !working, !unsure else { return }
        let window = session.sheet?.id
        working = true
        error = ""
        defer { working = false }
        switch await session.wallet.confirm(op: op) {
        case .done:
            session.turn(from: window, to: nil)
        case .waits:
            error = session.told(Say.wait("catch_up"), in: window)
        case .refused(let why):
            error = session.told(Say.error(why), in: window)
        case .unknown:
            unsure = true
            error = session.told(L("The wallet did not answer in time. It is not known whether the payment is confirmed: look at its state in the payments. Do not send it again."), in: window)
            if let state = await session.wallet.state(op: op), ["finalized", "confirmed"].contains(state) { session.turn(from: window, to: nil) }
        }
        session.refresh()
    }
}

/// A text for somebody else, as text, QR code and file.
struct PassOnView: View {
    @Environment(Session.self) private var session
    let text: Session.PassOn
    @State private var answer = ""
    @State private var error = ""
    @State private var torNote = ""
    @State private var showCode = false

    var body: some View {
        Panel(title: text.title) {
            if text.waitsForTor {
                HStack {
                    ProgressView().controlSize(.small)
                    Hint(L("Waiting for the wallet at this address to answer — this can take up to two minutes. The window to confirm opens by itself."))
                }
            }
            Hint(text.note)
            ScrollView {
                Text(text.text).font(.system(.caption, design: .monospaced)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 130)
            .padding(8)
            .carded(radius: 8)
            HStack {
                CopyButton(text: text.text)
                Button(L("Save to a file")) { Task { await save() } }
                Button(showCode ? L("Hide the QR code") : L("Show the QR code")) { showCode.toggle() }
            }
            if showCode { QRCode(text: text.text).frame(maxWidth: 320) }
            if let op = text.torOp {
                WorkButton(L("Send over Tor to the address"), prominent: false) { await overTor(op) }
                if !torNote.isEmpty { Hint(torNote) }
            }
            if let slateID = text.senderSlateID { WorkButton(L("Show the payment as it came"), prominent: false) { await sender(slateID) } }
            if text.answer != .none {
                Divider()
                TextField(answerTitle, text: $answer, axis: .vertical)
                    .lineLimit(3...6).textFieldStyle(.themed).font(.system(.caption, design: .monospaced)).autocorrectionDisabled()
                ErrorLine(text: error)
                WorkButton(L("Next")) { await take() }
            }
        }
        .onChange(of: session.history.needs) { opened() }
    }

    private var answerTitle: String {
        if case .invoice = text.answer { return L("Paste the payer's answer") }
        return L("The recipient's reply")
    }

    /// The reply came by itself while this window was open.
    private func opened() {
        guard text.waitsForTor, case .payment(let op, _) = text.answer,
              session.history.needs.contains(where: { $0.op == op && $0.code == "confirm" }) else { return }
        session.sheet = .confirm(op: op, reply: nil)
    }

    private func take() async {
        let pack = Rules.recognise(answer).text
        guard !pack.isEmpty else {
            error = L("Paste the recipient's reply")
            return
        }
        error = ""
        let window = session.sheet?.id
        do {
            let read = try await session.wallet.read(slate: pack, from: nil)
            switch text.answer {
            case .none: break
            case .payment(let op, let slateID):
                guard read.stage == "S2" else {
                    error = L("This is not the recipient's reply to a payment")
                    return
                }
                guard slateID == nil || read.slateID == slateID else {
                    error = L("This replies to another payment")
                    return
                }
                session.turn(from: window, to: .confirm(op: op, reply: pack))
            case .invoice(let slateID):
                guard read.stage == "I2" else {
                    error = L("This is not a payer's answer to an invoice")
                    return
                }
                guard read.slateID == slateID else {
                    error = L("This answers another invoice")
                    return
                }
                try await session.wallet.finishInvoice(slateID: slateID, answer: pack)
                session.turn(from: window, to: nil)
                session.note = L("The invoice payment is complete and goes to the network. Track it and its block confirmations in Payments.")
                session.refresh()
            }
        } catch {
            self.error = Say.error(error)
        }
    }

    private func overTor(_ op: String) async {
        do {
            try await session.wallet.sendOverTor(op: op)
            torNote = L("Sent over Tor. The wallet at the address has to answer.")
        } catch { torNote = Say.error(error) }
    }

    private func sender(_ slateID: String) async {
        let window = session.sheet?.id
        do {
            let came = try await session.wallet.senderText(slateID: slateID)
            session.turn(from: window, to: .passOn(Session.PassOn(title: L("The payment as it came"), note: L("The sender's text of this payment, as your wallet got it. It is kept with the payment."), text: came)))
        } catch { self.error = Say.error(error) }
    }

    private func save() async {
        if let why = await Platform.save(Data(text.text.utf8), name: "grinsight.slatepack") { error = why }
    }
}

/// Somebody's payment: who, how much, and a yes or a no.
struct IncomingView: View {
    @Environment(Session.self) private var session
    let incoming: Wallet.Incoming
    let approval: Approval?
    @State private var error = ""

    private var addressNote: String {
        switch incoming.addressNote {
        case "none": return L("The sender named no address.")
        case "checked": return L("The address of the payment is the one you checked with this contact")
        case "differs": return L("The payment names another address than the one saved for this contact")
        case "differs_from_checked": return L("Careful: the payment names another address than the one you checked with this contact")
        default: return L("Address declared in the payment")
        }
    }

    var body: some View {
        Panel(title: L("Incoming payment")) {
            Line(L("Amount"), (incoming.amountText ?? "—") + " GRIN", strong: true)
            Line(L("From"), incoming.name?.text ?? L("Sender unverified"))
            Hint(addressNote)
            if let address = incoming.address { AddressView(address: address) }
            if session.wordsDue { Hint(L("The payment waits. First write down the words that bring your money back.")) }
            Hint(L("Accepting costs nothing. The money arrives when the sender confirms the payment and it is in a block."))
            ErrorLine(text: error)
            HStack {
                if session.wordsDue {
                    Button(L("Write down the words")) { session.sheet = .receive }.buttonStyle(.main)
                } else {
                    WorkButton(L("Accept")) { await accept() }
                }
                if let approval { WorkButton(L("Decline"), prominent: false) { await decline(approval) } }
            }
        }
    }

    private func accept() async {
        let window = session.sheet?.id
        error = ""
        if let approval, !session.approvals.contains(where: { $0.id == approval.id }) {
            error = session.told(L("This request is no longer waiting for approval."), in: window)
            return
        }
        do {
            switch try await session.wallet.accept(incoming, way: approval?.way) {
            case .sent:
                finish()
                session.turn(from: window, to: nil)
                session.note = L("Payment accepted.")
            case .expired:
                finish()
                error = session.told(L("The reply window has expired. Delivery was not confirmed."), in: window)
            case .unconfirmed:
                error = session.told(L("Reply delivery and queuing are unconfirmed. Retry to send the same saved reply."), in: window)
            case .kept(let slate, let retried):
                finish()
                show(slate, from: window, note: retried
                    ? L("The reply is saved. Delivery is unconfirmed. The wallet can retry or you can pass this same reply to the sender.")
                    : L("The reply was saved. Tor did not confirm it queued the reply. Pass this Slatepack to the sender by hand."))
            case .byHand(let slate):
                show(slate, from: window, note: L("Pass this text to the sender. The money arrives when they confirm the payment and it is in a block."))
            }
        } catch {
            self.error = session.told(Say.error(error), in: window)
        }
        session.refresh()
    }

    private func finish() { if let approval { session.settled(approval) } }

    private func show(_ slate: String, from window: String?, note: String) {
        session.turn(from: window, to: .passOn(Session.PassOn(title: L("Reply to the sender"), note: note, text: slate)))
    }

    private func decline(_ approval: Approval) async {
        let window = session.sheet?.id
        do {
            try await session.wallet.decline(approval.way)
            session.settled(approval)
            session.turn(from: window, to: nil)
        } catch {
            self.error = session.told(L("Decline was not confirmed. Check the request and retry."), in: window)
        }
    }
}

/// An invoice or a signed request, with the wallet's own numbers.
struct BillView: View {
    @Environment(Session.self) private var session
    let bill: Wallet.Bill
    @State private var error = ""
    @State private var working = false
    @State private var unsure = false

    var body: some View {
        Panel(title: bill.isRequest ? L("Payment request") : L("Pay the invoice")) {
            if let address = bill.address {
                Text(L("Recipient")).foregroundStyle(Paint.muted)
                AddressView(address: address)
            }
            Line(L("The recipient gets"), bill.amountText + " GRIN")
            Line(L("Network fee"), bill.feeText + " GRIN")
            Line(L("Total debit"), bill.totalText + " GRIN", strong: true)
            if let block = bill.untilBlock { Hint(L("The invoice can be paid before block {}.", spaced(block))) }
            if bill.finished {
                Hint(L("This request already has a payment. Check its status in Payments."))
            } else {
                Hint(bill.isRequest
                    ? L("The wallet prepares the payment and gives you its text. You confirm it when the recipient has replied.")
                    : L("Once you confirm, the payment cannot be cancelled. You pass the reply to whoever issued the invoice; they complete the payment and send it to the network."))
                if !session.home.ready { Hint(Say.wait(session.home.wait)) }
                ErrorLine(text: error)
                if !unsure {
                    Button(working ? L("Confirming…") : L("Confirm the payment")) { Task { await pay() } }
                        .buttonStyle(.main)
                        .controlSize(.large)
                        .disabled(working || !session.home.ready)
                }
            }
        }
        .interactiveDismissDisabled(working)
    }

    private func pay() async {
        guard !working, !unsure else { return }
        let window = session.sheet?.id
        working = true
        error = ""
        defer { working = false }
        switch await session.wallet.pay(bill) {
        case .invoice(let slate):
            session.turn(from: window, to: .passOn(Session.PassOn(title: L("Reply ready — send it to the invoice issuer"), note: Session.invoiceReplyNote, text: slate)))
        case .request(let op, let slate, let slateID):
            session.turn(from: window, to: .passOn(Session.PassOn(title: L("Payment text"), note: L("Send the payment text to the recipient, then paste their reply to confirm the payment."),
                                                   text: slate, answer: .payment(op: op, slateID: slateID))))
        case .waits:
            error = session.told(Say.wait("catch_up"), in: window)
        case .refused(let why):
            error = session.told(Say.error(why), in: window)
        case .unknown:
            unsure = true
            error = session.told(L("The wallet did not answer in time, so the result is unknown. Read the same invoice again: the wallet gives the same reply and pays nothing twice."), in: window)
        }
        session.refresh()
    }
}

/// A payment that cannot be signed any more: what giving its reserve up means.
struct ReleaseView: View {
    @Environment(Session.self) private var session
    let need: Need
    @State private var understood = false
    @State private var error = ""

    var body: some View {
        Panel(title: L("Review payment")) {
            Text(need.sessionEnded
                ? L("The wallet closed before the result of the payment of {} GRIN was saved in this profile. This Slatepack can no longer be used. Check the original payment and its reserve before starting another exchange.", need.amountText)
                : L("A payment of {} GRIN was prepared before this wallet was restored from an older copy. The wallet no longer knows whether it was confirmed after that copy was taken, so it will not confirm it again and keeps the money in reserve.", need.amountText))
                .fixedSize(horizontal: false, vertical: true)
            Hint(L("If you release the reserve and the payment had already been confirmed, by you or automatically by the wallet, whoever has it can still send it to the network, and the money leaves anyway. Release it only if you know that neither you nor the wallet confirmed it, or after asking the recipient."))
            Toggle(L("I am sure this payment was not confirmed"), isOn: $understood)
            ErrorLine(text: error)
            WorkButton(L("Release the reserve"), prominent: false) { await release() }.disabled(!understood)
        }
    }

    private func release() async {
        let window = session.sheet?.id
        do {
            try await session.wallet.release(op: need.op)
            session.turn(from: window, to: nil)
        } catch { self.error = session.told(Say.error(error), in: window) }
        session.refresh()
    }
}

/// A place for any text somebody gave: the wallet says what it is.
struct ReadView: View {
    @Environment(Session.self) private var session
    @State var text: String
    /// Why the window is empty, when something was pasted.
    var why = ""
    /// The line below is about this text, not about something said before.
    @State private var asked = false

    var body: some View {
        Panel(title: L("Paste a text")) {
            Hint(L("A Slatepack, a payment request, an invoice or an address. The wallet reads it and shows the payment before you confirm anything."))
            TextField(L("paste the BEGINSLATEPACK… ENDSLATEPACK. text here"), text: $text, axis: .vertical)
                .lineLimit(6...14).textFieldStyle(.themed).font(.system(.caption, design: .monospaced)).autocorrectionDisabled()
            HStack {
                WorkButton(L("Next")) {
                    session.note = ""
                    asked = true
                    await session.open(text: text)
                }.disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                Button(L("Paste")) { if let pasted = Platform.pasted() { text = pasted } }
                Button(L("From a file")) { Task { if let read = await Platform.readText() { text = read } } }
            }
            ErrorLine(text: asked ? session.note : text.isEmpty ? why : "")
        }
    }
}

/// What is done, what is happening now, and whose move it is.
struct StepsView: View {
    @Environment(Session.self) private var session
    let way: Payment.Way

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(way.steps.enumerated()), id: \.offset) { _, step in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: symbol(step.stand)).foregroundStyle(color(step.stand)).accessibilityLabel(stand(step.stand))
                    Text(Say.step(step)).foregroundStyle(step.stand == .ahead ? Paint.muted : Paint.text)
                        .fontWeight(step.stand == .yours ? .semibold : .regular)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityElement(children: .combine)
            }
        }
    }

    private func symbol(_ stand: Payment.Way.Step.Stand) -> String {
        switch stand {
        case .ahead: return "circle"
        case .done: return "checkmark.circle.fill"
        case .yours: return "hand.point.right.fill"
        case .waiting: return "clock"
        case .stopped: return "exclamationmark.triangle"
        }
    }

    private func color(_ stand: Payment.Way.Step.Stand) -> Paint {
        switch stand {
        case .ahead, .waiting: return Paint.muted
        case .done: return Paint.ok
        case .yours, .stopped: return Paint.warn
        }
    }

    private func stand(_ stand: Payment.Way.Step.Stand) -> String {
        switch stand {
        case .ahead: return L("still ahead")
        case .done: return L("done")
        case .yours: return L("your move")
        case .waiting: return L("under way")
        case .stopped: return L("stopped here")
        }
    }
}

/// Everything known about one payment, and what can still be done with it.
struct PaymentView: View {
    @Environment(Session.self) private var session
    let id: String
    @State private var note = ""
    @State private var asked = ""
    @State private var plan: Wallet.ReturnPlan?
    @State private var warned = false

    // the row is found again at every refresh: its state may have changed
    private var payment: Payment? { session.history.payments.first { $0.id == id } }

    var body: some View {
        Panel(title: L("Payment details")) {
            if let payment {
                Line(Say.who(payment), payment.sumText + " GRIN", strong: true)
                if let way = payment.way { StepsView(way: way) } else { Text(Say.state(payment)).fixedSize(horizontal: false, vertical: true) }
                if !payment.incoming && payment.kind == "sent" { Line(L("The recipient gets"), payment.amountText + " GRIN") }
                if let way = payment.way, !way.note.isEmpty { Hint(Say.note(way.note, reserved: payment.reservedText)) }
                if let fee = payment.feeText { Line(L("Network fee"), fee + " GRIN") }
                if let reserved = payment.reservedText { Line(L("in reserve"), reserved + " GRIN") }
                if let block = payment.block { Line(L("Block"), spaced(block)) }
                if let block = payment.byBlock { Line(L("In the chain by block"), spaced(block)) }
                if let around = payment.around { Line(L("About when (UTC)"), Words.date(around, time: false)) }
                actions(payment)
                if !note.isEmpty { Hint(note) }
                DisclosureGroup(L("Technical details")) {
                    VStack(alignment: .leading, spacing: 8) {
                        if let op = payment.op { CopyLine(L("Payment ID"), op) }
                        if !payment.slate.isEmpty { CopyLine("Slate ID", payment.slate) }
                        if let excess = payment.excess { CopyLine(L("Kernel ID (excess)"), excess) }
                    }
                    .padding(.top, 8)
                }
            } else {
                Hint(L("This payment is no longer in the list."))
            }
        }
    }

    @ViewBuilder private func actions(_ payment: Payment) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if payment.actions.contains("confirm"), let op = payment.op {
                Button(L("Review and confirm")) { session.sheet = .confirm(op: op, reply: nil) }.buttonStyle(.main)
            }
            if payment.actions.contains("show_request"), let op = payment.op {
                WorkButton(L("Show the Slatepack text"), prominent: false) { await session.passOnAgain(op: op) }
            }
            if payment.actions.contains("tor_retry"), let op = payment.op {
                WorkButton(L("Send over Tor again"), prominent: false) { await run { try await session.wallet.sendOverTor(op: op) } }
            }
            if payment.actions.contains("show_signed"), let op = payment.op {
                WorkButton(L("Show the Slatepack text"), prominent: false) {
                    await text(L("Final text of the payment"), L("The final text of this payment.")) { try await session.wallet.signedText(op: op) }
                }
            }
            if payment.actions.contains("resend"), let op = payment.op {
                WorkButton(L("Send to the network again"), prominent: false) { await resend(op) }
            }
            if payment.actions.contains("send_again"), let op = payment.op {
                Hint(L("The wallet does not send this payment by itself. Its money is free in the chain again, although the payment had failed or had already been paid. Ask the recipient first: if they have the money, they would get it twice. Then send it, or send the money back to yourself from the payment's details."))
                WorkButton(L("Send to the network again"), prominent: false) {
                    if warned { await resend(op, again: true) } else {
                        warned = true
                        note = L("Press once more to send it. If the recipient already has this money, from this payment or from another one, they will get it twice.")
                    }
                }
            }
            if payment.actions.contains("show_invoice") {
                WorkButton(L("Show the Slatepack text"), prominent: false) { await invoice(payment.slate) }
            }
            if payment.actions.contains("show_reply") {
                WorkButton(L("Show the Slatepack text"), prominent: false) { await reply(payment) }
            }
            if payment.actions.contains("return"), let op = payment.op { returning(op) }
            if payment.actions.contains("cancel"), let op = payment.op {
                sure("cancel", L("Cancel the payment"), L("The reserve is released and the recipient's reply will no longer be taken.")) {
                    session.note = ""
                    await session.cancel(op: op)
                    // the page with this line is under this window
                    note = session.note
                }
            }
            if payment.actions.contains("give_up") {
                sure("give_up", L("Stop waiting"), L("The wallet stops waiting for this payment. If the sender completes it anyway, the money is still found in the chain.")) {
                    await run { try await session.wallet.abandonIncoming(slateID: payment.slate) }
                }
            }
            if payment.actions.contains("close") {
                sure("close", L("Close the interrupted payment"), L("The payment was interrupted before it was confirmed. Nothing went out.")) {
                    await run { try await session.wallet.closeInterrupted(payment) }
                }
            }
            if payment.actions.contains("retry"), let op = payment.op, let contact = session.contact(payment.contact) {
                Button(L("Send again")) { session.sheet = .send(Session.SendStart(contact: contact.key, amount: payment.amountText, replacing: op)) }
                    // it goes by the contact's channel, which "by hand" rules out
                    .disabled(!contact.active || contact.leftAddress || session.byHandOnly)
            }
            if payment.actions.contains("release"), let need = session.history.needs.first(where: { $0.op == payment.op && $0.code == "locked" }) {
                Button(L("Review payment")) { session.sheet = .release(need) }
            }
        }
    }

    /// An action that cannot be taken back is asked twice.
    @ViewBuilder private func sure(_ key: String, _ title: String, _ why: String, _ action: @escaping @MainActor () async -> Void) -> some View {
        if asked == key {
            VStack(alignment: .leading, spacing: 8) {
                Hint(why)
                HStack {
                    WorkButton(title) {
                        await action()
                        asked = ""
                    }
                    Button(L("Back")) { asked = "" }
                }
            }
        } else {
            Button(title) { asked = key }
        }
    }

    @ViewBuilder private func returning(_ op: String) -> some View {
        if let plan {
            Hint(L("being taken back — one of the two will be in a block"))
            Line(L("Comes back"), plan.amountText + " GRIN")
            Line(L("Network fee"), plan.feeText + " GRIN")
            WorkButton(L("Confirm self-payment")) {
                await run { try await session.wallet.confirmReturn(op: op, plan: plan) }
                self.plan = nil
            }
        } else {
            WorkButton(L("Send the money back to yourself…"), prominent: false) {
                do { plan = try await session.wallet.planReturn(op: op) } catch { note = Say.error(error) }
            }
        }
    }

    private func run(_ action: @MainActor () async throws -> Void) async {
        note = ""
        do { try await action() } catch HostError.timeout {
            note = L("The wallet did not answer in time, so the result is unknown. Look at the payment's state before trying again.")
        } catch { note = Say.error(error) }
        session.refresh()
    }

    private func text(_ title: String, _ about: String, _ read: @MainActor () async throws -> String) async {
        let window = session.sheet?.id
        do { session.turn(from: window, to: .passOn(Session.PassOn(title: title, note: about, text: try await read()))) } catch { note = Say.error(error) }
    }

    private func reply(_ payment: Payment) async {
        let window = session.sheet?.id
        do {
            let slate = try await session.wallet.replyText(slateID: payment.slate)
            session.turn(from: window, to: .passOn(Session.PassOn(title: L("Reply to the sender"), note: L("The reply you made to this payment, if the sender lost it."), text: slate,
                                                   senderSlateID: payment.actions.contains("show_sender") ? payment.slate : nil)))
        } catch { note = Say.error(error) }
    }

    private func invoice(_ slateID: String) async {
        let window = session.sheet?.id
        do {
            let slate = try await session.wallet.invoiceText(slateID: slateID)
            session.turn(from: window, to: .passOn(Session.PassOn(title: L("Invoice to pass on"),
                                                   note: L("The invoice as you issued it. Pass it to whoever pays you and paste their answer below; or cancel it in the payments while it is not paid."),
                                                   text: slate, answer: .invoice(slateID: slateID))))
        } catch { note = Say.error(error) }
    }

    private func resend(_ op: String, again: Bool = false) async {
        do {
            switch try await session.wallet.broadcast(op: op, again: again) {
            case .accepted: note = L("The network took it. It will show as in a block once it is.")
            case .rejected: note = L("The network refused it. Look at the payment's state in the payments.")
            case .unknown: note = L("Handed over; the answer is not known yet. The wallet keeps trying.")
            }
        } catch { note = again ? Say.error(error) : L("Could not be sent now. The wallet keeps trying.") }
        session.refresh()
    }
}
