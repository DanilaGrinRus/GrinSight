import GrinSightKit
import SwiftUI

extension Say {
    /// What a card would change in a contact already saved.
    static func update(_ update: ContactCard.Update, serial: String) -> String {
        switch update.order {
        case "same": return L("This card is already saved.")
        case "older": return L("This card is older than the saved one: issue #{} against #{}. The wallet will not accept it.", serial, update.serial)
        case "conflict": return L("A card with the same issue number and other contents is already saved. The wallet will not accept this one.")
        default: break
        }
        var lines = [L("An update of a saved contact: issue #{} replaces #{}.", serial, update.serial), L("It is signed by the same identity as the saved card.")]
        let changed = update.changed.map { item -> String in
            switch item {
            case "name": return L("the name")
            case "nostr": return L("the Nostr key")
            case "relays": return L("the delivery servers")
            case "glaux": return L("the GlauxMail keys")
            case "i2p": return L("the I2P address")
            case "i2p_absent": return L("no I2P address in this card")
            case "grin": return L("the Grin address")
            default: return L("no Grin address in this card")
            }
        }
        lines.append(changed.isEmpty ? L("The details are the same.") : L("What differs: {}.", changed.joined(separator: ", ")))
        if update.rekeyed { lines.append(L("A channel whose key changed is confirmed anew before it is used by itself.")) }
        lines.append(update.checked ? L("The six-word check of this contact stays.") : L("The identity of this contact is not compared yet."))
        return lines.joined(separator: "\n")
    }

    /// A lost answer may have saved the contact: that is said, not hidden.
    static func contact(_ error: any Error) -> String {
        if let error = error as? HostError {
            switch error {
            case .timeout, .gone: return L("Saving was not confirmed. Check the address book before retrying.")
            case .refused(let name, _, _): if name == "wrong_password" { return L("Wrong password") }
            }
            return L("The contact was not added. Check the card and try again.")
        }
        return Say.error(error)
    }
}

/// The signed details of a card, folded away by default.
struct CardDetails: View {
    let card: ContactCard

    var body: some View {
        DisclosureGroup(L("Show signed details")) {
            VStack(alignment: .leading, spacing: 8) {
                Line("ID", card.id)
                Line(L("Issue"), "#" + card.serial)
                Line("Nostr", card.npub)
                Line(card.i2p ? "GlauxMail · I2P" : "GlauxMail", card.glaux)
                ForEach(card.relays, id: \.self) { Text($0).font(.caption).textSelection(.enabled) }
                if let address = card.address { AddressView(address: address) }
            }
            .padding(.top, 8)
        }
    }
}

/// A card somebody gave: a link, a request, or the answer to one's own. Opening
/// it changes nothing; the button is the owner's word.
struct CardReview: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let link: String
    let introduction: Requests.Introduction?
    @State private var card: ContactCard?
    /// No card says yet how the owner is called.
    @State private var asksName = false
    @State private var ownName = ""
    @State private var share = true
    @State private var met = false
    @State private var linking = false
    @State private var upgrade = false
    @State private var code = ""
    @State private var password = ""
    @State private var error = ""
    @State private var done = ""

    private var nostrOn: Bool { session.transport.configured && session.settings["nostr"] != "off" }
    /// A saved contact, or no Nostr: only what was exchanged in person counts.
    private func inPerson(_ card: ContactCard) -> Bool { introduction == nil && (card.update != nil || met || !nostrOn) }
    private func quick(_ card: ContactCard) -> Bool { introduction == nil && !inPerson(card) }
    /// Somebody asks: the answer is the owner's own card, which the wallet keeps.
    private var answering: Bool { introduction?.isReply == false }

    private var title: String {
        if let introduction { return introduction.isReply ? L("Your card was answered") : L("Wants to be in your contacts") }
        return card?.update == nil ? L("Add contact") : L("New card of a contact")
    }

    var body: some View {
        Panel(title: title) {
            if let card {
                Text(card.name).font(.title2.bold()).fixedSize(horizontal: false, vertical: true)
                if introduction != nil && done.isEmpty {
                    TrustMark(level: 1)
                    Hint(Say.trust(1, of: card.name))
                }
                if card.mixed { Hint(L("The name mixes alphabets. Check the identity carefully.")) }
                if done.isEmpty { questions(card) } else { Text(done).fixedSize(horizontal: false, vertical: true) }
                CardDetails(card: card)
            } else if error.isEmpty {
                ProgressView(L("Checking…"))
            } else {
                ErrorLine(text: error)
            }
        }
        .task { await read() }
    }

    @ViewBuilder private func questions(_ card: ContactCard) -> some View {
        if let update = card.update { Text(Say.update(update, serial: card.serial)).fixedSize(horizontal: false, vertical: true) }
        if quick(card) {
            Text(share ? L("You will be able to write and pay each other.") : L("This person will not know that you added them.")).fixedSize(horizontal: false, vertical: true)
            if share && !asksName { Hint(L("{} will get your contact card: your name, message key and Grin address.", card.name)) }
        }
        if asksName { NameQuestion(name: $ownName) }
        if answering && !nostrOn { Hint(L("Turn on Nostr to answer this request.")) }
        if introduction == nil && !nostrOn { Hint(L("Nostr is off. Exchange QR codes in person.")) }
        if !quick(card) { consents(card) }
        if inPerson(card) { Toggle(L("We scanned each other’s QR codes"), isOn: $met) }
        if needsPassword(card) { PasswordField(L("Wallet password"), text: $password) }
        ErrorLine(text: error)
        HStack {
            WorkButton(introduction == nil && card.update == nil ? L("Add") : L("Accept")) { await act(card) }.disabled(!ready(card))
            if introduction == nil { Button(L("Not now")) { dismiss() } } else { WorkButton(L("Decline"), prominent: false) { await decline(card) } }
        }
        if quick(card) {
            DisclosureGroup(L("More")) {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle(L("Send my card back"), isOn: $share)
                    Toggle(L("We scanned each other’s QR codes"), isOn: $met)
                    if share && !card.invited {
                        TextField(L("Invitation code (if required)"), text: $code).textFieldStyle(.roundedBorder).autocorrectionDisabled()
                    }
                }
                .padding(.top, 8)
            }
        }
    }

    @ViewBuilder private func consents(_ card: ContactCard) -> some View {
        if !card.legacy.isEmpty {
            let names = card.legacy.map { $0.channel + " · " + $0.name }.joined(separator: "\n")
            Hint(card.same ? L("This completes your contact: {}", names) : L("Existing contacts") + "\n" + names)
            if !card.same {
                Hint(L("Finish pending exchanges first. Older clients cannot guarantee delivery of messages in transit."))
                Toggle(L("Join these contacts into one person"), isOn: $linking)
            }
        }
        if card.upgrade {
            Hint(L("Saving this card permanently upgrades your profile. GrinSight 0.5.5 will no longer open it. Cancel to leave it unchanged."))
            Toggle(L("I agree to upgrade this profile"), isOn: $upgrade)
        }
    }

    /// Only where the book of contacts could not be made at the door.
    private func needsPassword(_ card: ContactCard) -> Bool { card.upgrade && !quick(card) }

    private func ready(_ card: ContactCard) -> Bool {
        if needsPassword(card) && (password.isEmpty || !upgrade) { return false }
        if card.update?.refused == true || (asksName && !NameQuestion.fits(ownName)) { return false }
        if quick(card) { return true }
        if introduction == nil && !met { return false }
        if answering && !nostrOn { return false }
        return card.legacy.isEmpty || card.same || linking
    }

    private func read() async {
        ownName = session.cardName
        do { card = try await session.wallet.review(card: link, network: session.network) } catch { self.error = Say.error(error) }
    }

    private func decline(_ card: ContactCard) async {
        guard let introduction else { return }
        error = ""
        do {
            _ = try await session.wallet.decide(introduction, card: card, name: nil, accept: false, upgrade: false, linking: false, password: nil)
            done = L("Request declined.")
        } catch { self.error = Say.contact(error) }
        session.refresh()
    }

    private func act(_ card: ContactCard) async {
        let secret = needsPassword(card) ? taken($password) : nil
        defer { secret?.wipe() }
        error = ""
        let called = asksName ? ownName.trimmingCharacters(in: .whitespacesAndNewlines) : nil
        let invitation = code.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let added: Wallet.Added
            if let introduction {
                added = try await session.wallet.decide(introduction, card: card, name: called, accept: true, upgrade: upgrade,
                                                        linking: card.same || linking, password: secret)
            } else if inPerson(card) {
                added = try await session.wallet.acceptInPerson(card, upgrade: upgrade, linking: card.same || linking, password: secret)
            } else {
                guard !share || invitation.isEmpty || (invitation.count == 32 && invitation.allSatisfy { $0.isHexDigit && !$0.isUppercase }) else {
                    error = L("Check the 32-character invitation code.")
                    return
                }
                added = try await session.wallet.add(card, sharing: share, name: called, code: card.invited ? "" : invitation)
            }
            asksName = added.asksName
            if added.asksName { return }
            if introduction != nil || inPerson(card) { done = said(added) } else {
                done = !share ? L("Contact added. This person does not know about you until you send your card.")
                    : added.queued ? L("Contact added. As soon as this person is online, you can pay each other. You have nothing more to do.")
                    : L("Contact added, but your card was not sent. Check Nostr and open the card again.")
            }
        } catch { self.error = Say.contact(error) }
        session.refresh()
    }

    private func said(_ added: Wallet.Added) -> String {
        if added.addressBehind {
            return L("The card is saved, but your address book still has another Grin address for this contact. Do not pay yet: open the contact, save the new address there and compare the six words with the person in a call or face to face.")
        }
        if added.checked { return L("The contact is updated. The six-word check of this contact stays.") }
        return added.connected ? L("Done: you can write and pay each other.") : L("Contact saved.")
    }
}

/// A place to paste a card, on the page of a new contact.
struct CardField: View {
    @Environment(Session.self) private var session
    let opened: () -> Void
    @State private var text = ""
    @State private var error = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            TextField(L("Paste contact card"), text: $text, axis: .vertical).lineLimit(1...4).textFieldStyle(.roundedBorder).autocorrectionDisabled()
            ErrorLine(text: error)
            Button(L("Look")) {
                do {
                    switch try Rules.card(text, network: session.network) {
                    case .signed(let link): show(.card(link, nil))
                    case .plain(let card):
                        guard card.npub != session.npub else { throw RuleError("own_card") }
                        show(.plainCard(card))
                    }
                } catch { self.error = Say.error(error) }
            }
            .disabled(text.isEmpty)
        }
    }

    /// The page of the new contact closes first: two windows over one page
    /// would hide each other.
    private func show(_ sheet: Session.Sheet) {
        opened()
        Task {
            try? await Task.sleep(for: .milliseconds(400))
            session.sheet = sheet
        }
    }
}

/// An old card, or a key and an address: a contact to save, and a chat to ask for.
struct PlainCardView: View {
    @Environment(Session.self) private var session
    let card: PlainCard
    @State private var name = ""
    @State private var sender = ""
    @State private var message = ""
    @State private var asking = false
    @State private var error = ""
    @State private var done = ""

    private var saved: Contact? { session.contact(card.key) }
    private var asked: String? { session.requests.outgoing.first { $0.npub == card.npub }?.state }

    var body: some View {
        Panel(title: L("New contact")) {
            if let saved { Text(L("Already in contacts: {}", saved.name.text)) } else { TextField(L("Name"), text: $name).textFieldStyle(.roundedBorder) }
            CopyLine(L("Message key"), card.npub)
            if let address = card.address { AddressView(address: address) }
            if let saved, let address = card.address, saved.address != address {
                Hint(L("Current address") + ": " + (saved.address?.full ?? L("Missing")))
                Hint(L("Updating the address clears the contact’s check mark."))
                WorkButton(L("Update address")) { await run { try await session.wallet.changeContact(saved, name: saved.rawName, address: address) } }
            }
            if done.isEmpty {
                if saved == nil {
                    WorkButton(L("Save contact")) {
                        await run {
                            guard try await session.wallet.addContact(npub: card.npub, name: name.trimmingCharacters(in: .whitespacesAndNewlines), address: card.address) else {
                                throw RuleError("unconfirmed_contact")
                            }
                        }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                if let asked { Hint(Say.request(asked)) } else { ask }
            } else { Text(done).fixedSize(horizontal: false, vertical: true) }
            ErrorLine(text: error)
        }
        .onAppear { name = card.name }
    }

    private var ask: some View {
        DisclosureGroup(L("Request a chat"), isExpanded: $asking) {
            VStack(alignment: .leading, spacing: 8) {
                if card.invite == nil { Hint(L("This card has no invitation. The recipient must allow requests from anyone.")) }
                TextField(L("Name on the card"), text: $sender).textFieldStyle(.roundedBorder)
                TextField(L("Message (up to 200 characters)"), text: $message, axis: .vertical).lineLimit(1...4).textFieldStyle(.roundedBorder)
                // no address is given away before the words are written down
                if !session.wordsDue { Hint(L("Both options send your name and Nostr key. Include your Grin address to compare the phrase after acceptance.")) }
                HStack {
                    if !session.wordsDue { WorkButton(L("Send with my Grin address")) { await request(sharing: true) } }
                    WorkButton(L("Chat only, no address"), prominent: session.wordsDue) { await request(sharing: false) }
                }
                .disabled(sender.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || sender.utf8.count > 64 || message.count > 200)
            }
            .padding(.top, 8)
        }
    }

    private func request(sharing: Bool) async {
        await run {
            session.took(try await session.wallet.askForChat(card, alias: name.trimmingCharacters(in: .whitespacesAndNewlines),
                                                             name: sender.trimmingCharacters(in: .whitespacesAndNewlines),
                                                             text: message.trimmingCharacters(in: .whitespacesAndNewlines), sharingAddress: sharing))
        }
    }

    private func run(_ action: @MainActor () async throws -> Void) async {
        error = ""
        do {
            try await action()
            done = L("Done")
        } catch { self.error = Say.contact(error) }
        session.refresh()
    }
}

/// The owner's own signed card. It is read anew before it leaves the window,
/// and nothing of it is kept here once the window closes.
struct MyCardView: View {
    @Environment(Session.self) private var session
    @State private var publicly = false
    @State private var card: MyCard?
    @State private var relays: [String] = []
    @State private var form = Wallet.CardForm()
    @State private var editing = false
    @State private var upgrade = false
    @State private var asking = ""
    @State private var password = ""
    @State private var error = ""
    @State private var note = ""

    var body: some View {
        Panel(title: L("My contact card")) {
            Picker(L("My contact card"), selection: $publicly) {
                Text(L("With a permanent code")).tag(false)
                Text(L("For publication")).tag(true)
            }
            .pickerStyle(.segmented).labelsHidden()
            Hint(publicly ? L("No I2P address or invitation code. Nothing is posted automatically.") : L("Your personal card includes a permanent code when you require an invitation."))
            if let card {
                if card.mode == "off" { Hint(L("Chat requests will not arrive.")) }
                if card.state == "ready" && !editing { ready(card) } else { other(card) }
            } else if error.isEmpty && note.isEmpty { ProgressView() }
            if !note.isEmpty { Hint(note) }
            ErrorLine(text: error)
        }
        .task(id: publicly) { await read() }
    }

    @ViewBuilder private func ready(_ card: MyCard) -> some View {
        if let link = card.link {
            Text(card.name).font(.title2.bold())
            HStack {
                Spacer()
                QRCode(text: link).frame(width: 260, height: 260)
                Spacer()
            }
            if card.previousInvalid { Hint(L("The previous QR code no longer works for new requests.")) }
            Hint(L("If your card is forwarded, a stranger can request a chat. The chat starts only if you agree."))
            HStack {
                WorkButton(L("Copy the card")) { await copy(link) }
                Button(L("Edit")) { edit(card) }
            }
            if !publicly {
                if asking.isEmpty {
                    HStack {
                        if card.handle != nil { Button(L("Change code")) { asking = "code" } }
                        Button(L("Revoke all invitations")) { asking = "all" }
                    }
                } else {
                    Hint(asking == "code" ? L("The old QR code will stop working for new requests. Your other invitations will still work.")
                        : L("All issued invitations will stop working. Pending requests will stay in your inbox."))
                    HStack {
                        WorkButton(L("Confirm")) { await replace(card) }
                        Button(L("Cancel")) { asking = "" }
                    }
                }
            }
        }
    }

    @ViewBuilder private func other(_ card: MyCard) -> some View {
        switch card.state {
        case "revoked": Hint(L("Invitations revoked. Reopen your card to get a new code."))
        case "full":
            Hint(L("All 128 codes are active. Wait for one to run out or revoke all invitations."))
            WorkButton(L("Try again")) { await read() }
        default:
            if card.state == "changed" { Hint(L("Details changed. Update your card.")) }
            TextField(L("Name"), text: $form.name).textFieldStyle(.roundedBorder)
            if relays.isEmpty { Hint(L("Choose Nostr relays in the connection settings first.")) }
            ForEach(relays, id: \.self) { relay in
                Toggle(relay, isOn: Binding(get: { form.relays.contains(relay) }, set: { on in
                    // the wallet wants them in the order of its own list
                    form.relays = relays.filter { $0 == relay ? on : form.relays.contains($0) }
                }))
            }
            Toggle(L("Include my GRIN address"), isOn: $form.grin)
            if !publicly {
                Toggle(L("Include my I2P address"), isOn: $form.i2p)
                if form.i2p { Hint(L("This address can reveal when you are online.")) }
            }
            if card.upgrade {
                Hint(L("Saving this card permanently upgrades your profile. GrinSight 0.5.5 will no longer open it. Cancel to leave it unchanged."))
                Toggle(L("I agree to upgrade this profile"), isOn: $upgrade)
            }
            if card.upgrade { PasswordField(L("Wallet password"), text: $password) }
            HStack {
                WorkButton(L("Sign my contact card")) { await issue(card) }
                    .disabled(form.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || form.relays.isEmpty || (card.upgrade && (!upgrade || password.isEmpty)))
                if editing { Button(L("Cancel")) { editing = false } }
            }
        }
    }

    private func edit(_ card: MyCard) {
        form.name = card.name
        form.grin = card.grin
        form.i2p = card.i2p
        form.relays = relays.filter { card.relays.contains($0) }
        editing = true
        note = ""
    }

    private func read() async {
        card = nil
        error = ""
        note = ""
        asking = ""
        editing = false
        do {
            relays = try await session.wallet.cardRelays()
            let read = try await session.wallet.myCard(publicly: publicly)
            card = read
            form = Wallet.CardForm()
            form.name = read.name
            form.grin = read.state == "changed" ? read.grin : !publicly
            form.relays = read.state == "changed" ? relays.filter { read.relays.contains($0) } : relays
        } catch { self.error = Say.error(error) }
    }

    /// What is copied is asked for once more: a code may have run out since.
    private func copy(_ shown: String) async {
        do {
            let fresh = try await session.wallet.myCard(publicly: publicly)
            card = fresh
            guard fresh.link == shown else {
                error = L("The QR code changed. Review the card and try again.")
                return
            }
            error = ""
            Platform.copy(shown)
            note = L("Copied")
        } catch { self.error = Say.error(error) }
    }

    private func replace(_ card: MyCard) async {
        do {
            if asking == "code", let handle = card.handle {
                self.card = try await session.wallet.newInvitation(replacing: handle)
            } else {
                session.took(try await session.wallet.revokeInvitations())
                note = L("Invitations revoked. Reopen your card to get a new code.")
                self.card = nil
            }
            error = ""
        } catch { self.error = Say.error(error) }
        asking = ""
    }

    private func issue(_ card: MyCard) async {
        let secret = card.upgrade ? taken($password) : nil
        defer { secret?.wipe() }
        do {
            self.card = try await session.wallet.issueCard(form, publicly: publicly, upgrade: card.upgrade && upgrade, password: secret)
            editing = false
            error = ""
        } catch let error as HostError where error.name == "wrong_password" {
            self.error = L("Wrong password")
        } catch {
            self.error = L("Could not issue the card. Check the verified time and selected channels. Try a shorter name or fewer relays.")
        }
    }
}

/// People saved by a signed card: the six words, and which channels work.
struct SavedPeopleView: View {
    @Environment(Session.self) private var session
    @State private var password = ""
    @State private var people: [SavedPerson]?
    @State private var truncated = false
    @State private var routes: PersonRoutes?
    @State private var words: [String] = []
    @State private var differ = false
    @State private var read = false
    @State private var error = ""

    var body: some View {
        Panel(title: routes == nil ? L("Saved v2 contacts") : L("Compare six words")) {
            if let routes { person(routes) } else if let people {
                if people.isEmpty { Text(L("No saved v2 contacts.")) }
                if truncated { Hint(L("Showing 512 contacts.")) }
                if !people.isEmpty { PasswordField(L("Wallet password"), text: $password) }
                ForEach(people) { person in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(person.name).lineLimit(1)
                            Text(person.id).font(.caption).foregroundStyle(Paint.muted).lineLimit(1).truncationMode(.middle)
                        }
                        Spacer()
                        WorkButton(L("Look"), prominent: false) { await open(person.id) }.disabled(password.isEmpty)
                    }
                }
            } else {
                PasswordField(L("Wallet password"), text: $password)
                WorkButton(L("Load saved contacts")) { await load() }.disabled(password.isEmpty)
            }
            ErrorLine(text: error)
        }
    }

    @ViewBuilder private func person(_ shown: PersonRoutes) -> some View {
        Text(shown.person.name).font(.title2.bold())
        Text(shown.checked ? L("Verified by six words") : L("Identity not verified"))
        if shown.moved { Hint(L("Identity moved. Verify again.")) }
        if shown.conflict { Hint(L("An existing contact conflicts with this card. Nothing will be overwritten.")) }
        Line("Nostr", shown.nostrActive ? L("Active") : L("Inactive"))
        Text(shown.nostr).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
        Line("GlauxMail", shown.glauxActive ? L("Active") : L("Inactive"))
        Text(shown.glaux).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
        if differ { ErrorLine(text: L("Possible address substitution. Do not pay. Ask for a fresh card another way.")) }
        PasswordField(L("Wallet password"), text: $password)
        if words.isEmpty {
            WorkButton(L("Show six words"), prominent: false) { await run { words = try await session.wallet.personWords(shown.person.id, password: $0) } }.disabled(password.isEmpty)
        } else {
            Text(words.joined(separator: " – ")).font(.title3.bold()).textSelection(.enabled)
            Hint(L("Compare in person or by a trusted call. Do not send the words in this chat."))
            HStack {
                WorkButton(L("All match")) { await verdict(shown, true) }
                WorkButton(L("Different"), prominent: false) { await verdict(shown, false) }
            }
            .disabled(password.isEmpty)
        }
        if !shown.conflict && words.isEmpty && !differ && ((shown.checked && !shown.nostrActive) || shown.canAddGlaux) {
            Toggle(L("I checked the name and the key above"), isOn: $read)
            if shown.checked && !shown.nostrActive {
                WorkButton(L("Add Nostr to active contacts"), prominent: false) { await enable(shown, glaux: false) }.disabled(!read || password.isEmpty)
            }
            if shown.canAddGlaux { WorkButton(L("Add GlauxMail to active contacts"), prominent: false) { await enable(shown, glaux: true) }.disabled(!read || password.isEmpty) }
        }
        Button(L("Back")) {
            routes = nil
            words = []
            differ = false
            error = ""
        }
    }

    private func run(_ action: @MainActor (SecretBytes) async throws -> Void) async {
        let secret = taken($password)
        defer { secret.wipe() }
        error = ""
        do { try await action(secret) } catch let error as HostError where error.name == "wrong_password" {
            self.error = L("Wrong password")
        } catch { self.error = error is RuleError ? Say.error(error) : L("Check the password, identity and signed data.") }
        session.refresh()
    }

    private func load() async {
        await run { secret in
            let read = try await session.wallet.savedPeople(password: secret)
            people = read.people
            truncated = read.truncated
        }
    }

    private func open(_ id: String) async {
        read = false
        await run { routes = try await session.wallet.routes(of: id, password: $0) }
    }

    private func verdict(_ shown: PersonRoutes, _ match: Bool) async {
        let compared = words
        await run { secret in
            try await session.wallet.compared(shown.person.id, words: compared, match: match, password: secret)
            words = []
            differ = !match
            routes = try await session.wallet.routes(of: shown.person.id, password: secret)
        }
    }

    private func enable(_ shown: PersonRoutes, glaux: Bool) async {
        await run { secret in
            try await session.wallet.enable(shown.person, glaux: glaux, password: secret)
            read = false
            routes = try await session.wallet.routes(of: shown.person.id, password: secret)
        }
    }
}

/// An identity goes to another wallet: the new one is named, the old one
/// offers, the new one signs too, and contacts take both signatures.
struct MoveView: View {
    @Environment(Session.self) private var session

    enum Step: String, CaseIterable, Identifiable {
        case mine, old, new, contact
        var id: String { rawValue }
        @MainActor var title: String {
            switch self {
            case .mine: return L("My ID")
            case .old: return L("Old wallet")
            case .new: return L("New wallet")
            case .contact: return L("Contact")
            }
        }
    }

    @State private var step = Step.mine
    @State private var first = ""
    @State private var second = ""
    @State private var password = ""
    @State private var move: Wallet.Move?
    @State private var agreed = false
    @State private var out = ""
    @State private var applied = false
    @State private var error = ""

    var body: some View {
        Panel(title: L("Move identity")) {
            Picker(L("Move identity"), selection: $step) { ForEach(Step.allCases) { Text($0.title).tag($0) } }.pickerStyle(.segmented).labelsHidden()
            if applied {
                Text(L("Identity moved. Compare six words again before paying.")).fixedSize(horizontal: false, vertical: true)
            } else if !out.isEmpty { result } else {
                fields
                if let move { review(move) }
                if step != .contact || move != nil { PasswordField(L("Wallet password"), text: $password) }
                ErrorLine(text: error)
                WorkButton(move == nil ? L("Review") : step == .contact ? L("Apply move") : L("Sign move")) { await act() }.disabled(!ready)
            }
        }
        .onChange(of: step) { reset() }
    }

    @ViewBuilder private var fields: some View {
        switch step {
        case .mine: Hint(L("Start in the new wallet. Take its ID to the old wallet."))
        case .old: TextField(L("New wallet ID"), text: $first).textFieldStyle(.roundedBorder).autocorrectionDisabled().disabled(move != nil)
        case .new: TextField(L("Signed offer"), text: $first, axis: .vertical).lineLimit(2...5).textFieldStyle(.roundedBorder).autocorrectionDisabled().disabled(move != nil)
        case .contact:
            TextField(L("New signed card"), text: $first, axis: .vertical).lineLimit(2...5).textFieldStyle(.roundedBorder).autocorrectionDisabled().disabled(move != nil)
            TextField(L("Both signatures"), text: $second, axis: .vertical).lineLimit(2...5).textFieldStyle(.roundedBorder).autocorrectionDisabled().disabled(move != nil)
        }
    }

    @ViewBuilder private func review(_ move: Wallet.Move) -> some View {
        if let contact = move.contact, let card = move.card {
            Text(L("This moves your saved contact “{}”.", contact)).fontWeight(.semibold).fixedSize(horizontal: false, vertical: true)
            Text(L("The name in the new card: {}.", card.name)).fixedSize(horizontal: false, vertical: true)
            if move.compared { Hint(L("You compared the six words with this contact. After the move compare them again.")) }
            CardDetails(card: card)
        }
        Line(L("Old ID"), move.from)
        Line(L("New wallet ID"), move.to)
        Hint(step == .contact ? L("Anyone with the old recovery words can claim a move. Check independently. Verification will be reset.")
            : L("Only the identity moves. Coins, contacts and history stay behind. Never enter old recovery words here."))
        Toggle(L("I checked both IDs and agree to the move"), isOn: $agreed)
        Button(L("Back")) { reset() }
    }

    @ViewBuilder private var result: some View {
        if step == .old { Hint(L("Take the signed offer to the new wallet.")) }
        if step == .new { Hint(L("Share both signatures and your new signed card with your contacts.")) }
        Text(out).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
        CopyButton(text: out)
    }

    private var ready: Bool {
        if move != nil { return agreed && !password.isEmpty }
        switch step {
        case .mine: return !password.isEmpty
        case .old, .new: return !password.isEmpty && !first.isEmpty
        case .contact: return !first.isEmpty && !second.isEmpty
        }
    }

    private func reset() {
        first = ""
        second = ""
        password = ""
        move = nil
        agreed = false
        out = ""
        applied = false
        error = ""
    }

    private func act() async {
        let secret = taken($password)
        defer { secret.wipe() }
        error = ""
        let (one, two) = (first.trimmingCharacters(in: .whitespacesAndNewlines), second.trimmingCharacters(in: .whitespacesAndNewlines))
        let (wallet, network, asked) = (session.wallet, session.network, step)
        do {
            if let move {
                guard agreed else { return }
                if asked == .contact {
                    try await wallet.apply(move, password: secret)
                    applied = true
                    session.refresh()
                } else {
                    let text = try await wallet.sign(move, password: secret)
                    if step == asked { out = text }
                }
                return
            }
            var read: Wallet.Move?
            switch asked {
            case .mine:
                let own = try await wallet.identity(password: secret, network: network)
                if step == asked { out = own }
            case .old: read = try await wallet.reviewMove(to: one, password: secret, network: network)
            case .new: read = try await wallet.review(offer: one, password: secret, network: network)
            case .contact: read = try await wallet.review(movedCard: one, record: two, network: network)
            }
            if step == asked { move = read }
        } catch let error as HostError {
            // a lost answer may have moved the contact already
            let lost = move != nil && asked == .contact && (error == .timeout || error == .gone)
            self.error = lost ? L("Saving was not confirmed. Check the address book before retrying.") : L("Check the password, identity and signed data.")
        } catch { self.error = Say.error(error) }
    }
}
