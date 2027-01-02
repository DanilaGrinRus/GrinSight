import GrinSightKit
import SwiftUI

struct PeopleView: View {
    @Environment(Session.self) private var session
    @State private var search = ""
    @State private var adding = false

    private static func way(of contact: Contact) -> String {
        let name = contact.isGlaux ? "GlauxMail" : "Nostr"
        return contact.level > 0 ? name + " · " + Say.trust(contact.level) : name
    }

    private var shown: [Contact] {
        session.contacts.filter { search.isEmpty || $0.name.text.localizedCaseInsensitiveContains(search) }
    }

    var body: some View {
        @Bindable var session = session
        SideBySide {
            VStack(spacing: 0) {
                ForEach(session.requests.newcomers) { NewcomerRow(newcomer: $0).padding(8) }
                List(shown, selection: $session.chosenContact) { contact in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 4) {
                                Text(contact.name.text).lineLimit(1)
                                if contact.level >= 2 { Image(systemName: "checkmark.shield").foregroundStyle(Paint.ok).accessibilityHidden(true) }
                            }
                            Text(Self.way(of: contact)).font(.caption).foregroundStyle(Paint.muted)
                        }
                        Spacer()
                        if let count = session.unread[contact.key], count > 0 { Text(verbatim: String(count)).font(.caption.bold()) }
                    }
                    .tag(contact.key)
                }
                .scrollContentBackground(.hidden)
                .searchable(text: $search, prompt: Text(L("Find")))
                Divider()
                VStack(alignment: .leading, spacing: 8) {
                    if session.npub == nil {
                        NeedsKey()
                    } else if let npub = session.npub {
                        HStack {
                            Text(L("Your message key")).font(.callout)
                            Spacer()
                            CopyButton(text: npub)
                        }
                    }
                    HStack {
                        Button(L("Add a contact")) { adding = true }.lineLimit(1).fixedSize()
                        Spacer(minLength: 0)
                        Menu(L("More")) {
                            Button(L("Share your contact")) { session.sheet = .meet }.disabled(session.npub == nil)
                            Button(L("Groups") + (session.groups.unread > 0 ? " · " + String(session.groups.unread) : "")) { session.sheet = .groups }
                            Divider()
                            Button(L("A card for everyone")) { session.sheet = .myCard }.disabled(session.npub == nil)
                            Button(L("Chat requests")) { session.sheet = .requests }.disabled(session.npub == nil)
                            Button(L("Saved cards")) { session.sheet = .people }
                            Button(L("Move identity")) { session.sheet = .move }
                            Button { session.sheet = .mail(nil) } label: { Text(verbatim: "GlauxMail") }
                        }
                        .menuButton()
                        .fixedSize()
                    }
                    if session.groups.unread > 0 {
                        Button(L("Groups") + " · " + String(session.groups.unread)) { session.sheet = .groups }
                    }
                    if !session.requests.incoming.isEmpty {
                        Button(L("Chat requests") + " · " + String(session.requests.incoming.count)) { session.sheet = .requests }
                    }
                }
                .padding(12)
            }
            .frame(minWidth: 220, idealWidth: 260, maxWidth: 340)
            if let contact = session.contact(session.chosenContact) {
                ConversationView(contact: contact).id(contact.key)
            } else {
                Text(session.contacts.isEmpty ? L("No contacts yet.") : L("Choose a contact")).foregroundStyle(Paint.muted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .sheet(isPresented: $adding) { ContactView(contact: nil) }
    }
}

/// Without a message key nobody can write or pay as a contact: it is made right
/// here, wherever it is missing.
struct NeedsKey: View {
    @Environment(Session.self) private var session
    @State private var error = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Hint(L("Create a message key to write to people and to be paid by contacts."))
            WorkButton(L("Create a message key"), prominent: false) {
                do {
                    try await session.wallet.createMessageKey()
                    error = ""
                } catch { self.error = Say.error(error) }
                session.refresh()
            }
            ErrorLine(text: error)
        }
    }
}

struct ConversationView: View {
    @Environment(Session.self) private var session
    let contact: Contact
    @State private var messages: [Wallet.Message] = []
    @State private var draft = ""
    @State private var error = ""
    @State private var editing = false
    /// The same words wait for the wallet's answer: they are not sent twice.
    @State private var sending = false
    /// The request whose second Pay is on the owner's word.
    @State private var warned: String?
    @State private var unanswered: (text: String, since: Date)?

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading) {
                    Text(contact.name.text).font(.title3.bold()).accessibilityAddTraits(.isHeader)
                    if contact.name.suspicious { Hint(L("Look-alike or hidden letters in this name: compare the address.")) }
                    if contact.leftAddress { Hint(Say.leftAddress) }
                }
                Spacer()
                Button(L("Send GRIN")) { session.sheet = .send(Session.SendStart(contact: contact.key)) }.disabled(!contact.active || contact.leftAddress)
                Button { session.sheet = contact.isGlaux ? .mail(contact) : .mailOffer(contact, nil) } label: { Text(verbatim: "GlauxMail") }
                Button(L("Contact")) { editing = true }
            }
            .padding(12)
            if let other = contact.alike(in: session.contacts) { join(other) }
            Divider()
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) { ForEach(messages) { bubble($0).id($0.id) } }.padding(12)
                }
                .onChange(of: messages.last?.id) { _, last in if let last { reader.scrollTo(last, anchor: .bottom) } }
            }
            Divider()
            VStack(alignment: .leading, spacing: 6) {
                ErrorLine(text: error)
                HStack(alignment: .bottom) {
                    TextField(L("Message"), text: $draft, axis: .vertical).lineLimit(1...5).textFieldStyle(.themed)
                        .onSubmit { Task { await send() } }
                    WorkButton(L("Send")) { await send() }.disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !contact.active)
                }
            }
            .padding(12)
        }
        .frame(minWidth: 320, maxWidth: .infinity, maxHeight: .infinity)
        .task { await follow() }
        .sheet(isPresented: $editing) { ContactView(contact: contact) }
    }

    /// Two entries that look like one person: only the owner can tell.
    private func join(_ other: Contact) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Hint(L("There is another “{}” among your contacts. Join them only if it is the same person: messages and payments will be one.", other.name.text))
                Text([contact, other].map { ($0.isGlaux ? "GlauxMail" : "Nostr") + " · " + String($0.key.prefix(8)) + "…" }.joined(separator: "  +  "))
                    .font(.system(.caption, design: .monospaced)).foregroundStyle(Paint.muted)
            }
            Spacer()
            WorkButton(L("Join them"), prominent: false) {
                do {
                    try await session.wallet.link(contact.isGlaux ? other : contact, contact.isGlaux ? contact : other, true)
                    error = ""
                } catch { self.error = Say.error(error) }
                session.refresh()
            }
        }
        .padding(.horizontal, 12).padding(.bottom, 10)
    }

    private func bubble(_ message: Wallet.Message) -> some View {
        HStack {
            if message.mine { Spacer(minLength: 60) }
            VStack(alignment: .leading, spacing: 4) {
                if let invitation = message.invitation {
                    Text(L("A GlauxMail invitation"))
                    if !message.mine { Button(L("Review…")) { session.sheet = .mailOffer(contact, invitation) } }
                } else if let ask = message.ask {
                    card(ask, mine: message.mine)
                } else {
                    Text(message.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                }
                if let payment = message.payment { WorkButton(L("Look"), prominent: false) { await session.open(text: payment) } }
                Text(Words.date(message.at, time: true) + state(message)).font(.caption2).foregroundStyle(Paint.muted)
            }
            .padding(10)
            .background(message.mine ? Paint.mine : Paint.card, in: RoundedRectangle(cornerRadius: 12))
            if !message.mine { Spacer(minLength: 60) }
        }
        .accessibilityElement(children: .contain)
    }

    /// The card finds a payment by the channel it went through. One made by hand, over
    /// Tor or through the person's other channel is told of before a second one is made.
    private func pay(_ ask: ChatAsk) {
        let week = Date().addingTimeInterval(-7 * 86_400)
        let other = session.history.payments.contains { payment in
            !payment.incoming && payment.op != nil && !payment.cancelled && payment.amountText == ask.amountText
                && (payment.contact == nil || payment.contact == contact.linkedKey) && (payment.around ?? .distantFuture) >= week
        }
        if other && warned != ask.link {
            warned = ask.link
            error = L("The wallet already has a payment of this sum. If it was for this request, do not pay again. If not, press Pay once more.")
            return
        }
        warned = nil
        error = ""
        session.sheet = .send(Session.SendStart(contact: contact.key, amount: ask.exact))
    }

    /// A request for GRIN. It is paid in the ordinary send window.
    @ViewBuilder private func card(_ ask: ChatAsk, mine: Bool) -> some View {
        Text(mine ? L("You asked for {} GRIN", ask.amountText) : L("Asks you for {} GRIN", ask.amountText)).fontWeight(.semibold)
        switch ask.stand {
        case "open":
            if mine {
                Hint(L("waiting for payment"))
                WorkButton(L("Cancel the request"), prominent: false) { await answer(ask, "cancelled") }
            } else {
                HStack {
                    Button(L("Pay")) { pay(ask) }.disabled(!contact.active || contact.leftAddress)
                    WorkButton(L("Decline"), prominent: false) { await answer(ask, "declined") }
                }
            }
        case "cancelled": Hint(L("cancelled"))
        case "declined": Hint(L("declined"))
        case "matched": Hint(L("Matching transfer confirmed"))
        case "archived": Hint(L("from the archive"))
        default: Hint(L("Review payment"))
        }
    }

    private func answer(_ ask: ChatAsk, _ said: String) async {
        do {
            try await session.wallet.answer(ask, said, to: contact)
            error = ""
        } catch { self.error = Say.error(error) }
        messages = (try? await session.wallet.messages(with: contact, history: session.history)) ?? messages
    }

    private func state(_ message: Wallet.Message) -> String {
        guard message.mine else { return "" }
        switch message.state {
        case "waiting": return " · " + L("waiting to be delivered")
        case "relay_accepted": return " · " + L("taken by the relay")
        case "expired": return " · " + L("not delivered")
        default: return ""
        }
    }

    private func follow() async {
        while !Task.isCancelled && !session.ended {
            if let read = try? await session.wallet.messages(with: contact, history: session.history) {
                if read != messages { messages = read }
                session.read(messagesOf: contact)
            }
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
        }
    }

    private func send() async {
        let typed = draft
        let text = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, contact.active, !sending else { return }
        if contact.isGlaux, session.settings["mail-messages"] == "off" { return error = L("Messages are switched off in GlauxMail") }
        sending = true
        defer { sending = false }
        error = ""
        // the answer to the same words was lost: they may be there already
        if let unanswered, unanswered.text == text, let read = try? await session.wallet.messages(with: contact, history: session.history),
           read.contains(where: { $0.mine && $0.text == text && $0.at >= unanswered.since.addingTimeInterval(-60) }) {
            messages = read
            draft = ""
            self.unanswered = nil
            return
        }
        let pressed = Date()
        do {
            try await session.wallet.send(message: text, to: contact)
            Troubles.command("message", failed: false, now: Date())
            // what was typed meanwhile stays
            if draft == typed { draft = "" }
            unanswered = nil
            messages = (try? await session.wallet.messages(with: contact, history: session.history)) ?? messages
        } catch HostError.timeout {
            Troubles.command("message", failed: true, now: Date())
            unanswered = (text, unanswered?.text == text ? unanswered?.since ?? pressed : pressed)
            error = L("The wallet did not answer in time. The message may be on its way: look at the conversation before sending it again.")
        } catch {
            self.error = Say.error(error)
        }
    }
}

/// Adds a contact, or changes one that is there.
struct ContactView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let contact: Contact?
    @State private var name = ""
    @State private var npub = ""
    @State private var address = ""
    @State private var words: [String] = []
    @State private var error = ""
    @State private var removing = false

    var body: some View {
        Panel(title: contact == nil ? L("New contact") : L("Contact")) {
            TextField(L("Name"), text: $name).textFieldStyle(.themed)
            if contact == nil {
                CardField { dismiss() }
                Divider()
                TextField(L("Message key"), text: $npub).textFieldStyle(.themed).autocorrectionDisabled()
            } else if let npub = contact?.npub {
                HStack {
                    Text(npub).font(.system(.caption, design: .monospaced)).lineLimit(1).truncationMode(.middle)
                    CopyButton(text: npub)
                }
            }
            TextField(L("Wallet address (optional)"), text: $address).textFieldStyle(.themed).autocorrectionDisabled()
            ErrorLine(text: error)
            WorkButton(L("Save")) { await save() }
            if let contact {
                Divider()
                check(contact)
                Divider()
                if !contact.isGlaux {
                    if unchanged(contact) { LinkedChannels(contact: contact) } else if contact.linkedKey != nil { Hint(L("Save changes first. Changing the address separates the contacts.")) }
                }
                BlockButton(contact: contact)
                if removing {
                    Hint(L("The conversation with this contact is deleted too."))
                    HStack {
                        WorkButton(L("Delete the contact")) { await remove(contact) }
                        Button(L("Back")) { removing = false }
                    }
                } else {
                    Button(L("Delete the contact")) { removing = true }
                }
            }
        }
        .onAppear {
            name = contact?.name.text ?? ""
            address = contact?.address?.full ?? ""
        }
    }

    private func unchanged(_ contact: Contact) -> Bool {
        name == contact.name.text && address.trimmingCharacters(in: .whitespacesAndNewlines) == contact.address?.full ?? ""
    }

    /// Six words, read aloud by both. A changed address takes the mark off.
    @ViewBuilder private func check(_ contact: Contact) -> some View {
        TrustMark(level: contact.level)
        Hint(Say.trust(contact.level, of: contact.name.text))
        if contact.automatic && session.receiving.auto == true { Hint(L("Payments from them are accepted without a question.")) }
        if !contact.checked { Hint(L("If you want to be sure: by phone or in person")) }
        if words.isEmpty {
            WorkButton(L("Show six words"), prominent: false) { await show(contact) }
        } else {
            Text(words.joined(separator: " – ")).font(.title3.bold()).textSelection(.enabled)
            HStack {
                WorkButton(L("Six words match")) { await mark(contact, true) }
                WorkButton(L("They differ"), prominent: false) { await mark(contact, false) }
            }
        }
    }

    private func save() async {
        error = ""
        let given = self.name.trimmingCharacters(in: .whitespacesAndNewlines)
        let typed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !given.isEmpty else {
            error = L("Type a name")
            return
        }
        var checked: Rules.Address?
        if !typed.isEmpty {
            do { checked = try Rules.address(typed: typed, network: session.network) } catch {
                self.error = Say.address(error)
                return
            }
        }
        do {
            if let contact {
                // an unchanged name is given back as it was written, not as it is shown
                try await session.wallet.changeContact(contact, name: given == contact.name.text ? contact.rawName : given, address: checked)
            } else {
                let key = npub.trimmingCharacters(in: .whitespacesAndNewlines)
                guard key.hasPrefix("npub1") else {
                    error = L("A message key starts with npub1")
                    return
                }
                guard try await session.wallet.addContact(npub: key, name: given, address: checked) else {
                    error = L("This contact is in the list already.")
                    return
                }
            }
            dismiss()
        } catch let error as HostError where error.name == "invalid_params" {
            self.error = L("Broken message key")
        } catch { self.error = Say.error(error) }
        session.refresh()
    }

    private func show(_ contact: Contact) async {
        do { words = try await session.wallet.checkWords(contact) } catch { self.error = Say.error(error) }
    }

    private func mark(_ contact: Contact, _ on: Bool) async {
        do {
            try await session.wallet.markChecked(contact, on)
            words = []
            if on { dismiss() } else { error = L("The words differ: do not pay to this address. Ask the contact for their card again, another way.") }
        } catch {
            // the warning about the address does not depend on whether the mark could be taken off
            self.error = (on ? "" : L("The words differ: do not pay to this address. Ask the contact for their card again, another way.") + " ") + Say.error(error)
        }
        session.refresh()
    }

    private func remove(_ contact: Contact) async {
        do {
            try await session.wallet.removeContact(contact)
            dismiss()
        } catch { self.error = Say.error(error) }
        session.refresh()
    }
}
