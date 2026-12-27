import GrinSightKit
import SwiftUI

/// The contact book as a file, and its sealed copy on Nostr. Both stand on the
/// page of copies.
struct BookSections: View {
    @Environment(Session.self) private var session
    @State private var withTalks = false
    @State private var withOwn = true
    @State private var password = ""
    @State private var note = ""
    @State private var error = ""
    @State private var text = ""
    @State private var sealed = false
    @State private var filePassword = ""
    @State private var walletPassword = ""

    var body: some View {
        Section(L("Save the address book")) {
            Toggle(L("With the conversations (messages and the payments among them)"), isOn: $withTalks)
            Toggle(L("Include my own contact card"), isOn: $withOwn)
            PasswordField(L("Password of the file (optional)"), text: $password)
            Hint(L("Any password will do, even a simple one, or none at all. Without a password the file is plain text: whoever gets it reads everything in it. The password is the file’s own, not the wallet’s."))
            if withTalks && password.isEmpty { Hint(L("Without a password anyone who gets the file reads the conversations.")) }
            WorkButton(L("Save to a file")) { await save() }.disabled(session.contacts.isEmpty && !withOwn)
        }
        .onDisappear { forget() }
        Section(L("Bring an address book")) {
            Hint(L("Contacts the wallet has stay as they are; messages come back marked “from the archive”."))
            HStack {
                Button(L("Choose the file")) { Task { await choose() } }
                if !text.isEmpty { Text(L("The file is read.")).foregroundStyle(Paint.muted) }
            }
            if !text.isEmpty {
                if sealed {
                    PasswordField(L("File password"), text: $filePassword)
                    PasswordField(L("Wallet password, to take the message key of the file (optional)"), text: $walletPassword)
                    Hint(L("If the file holds a message key and you give the wallet's password, that key takes the place of the one here."))
                }
                WorkButton(L("Bring a book")) { await bring() }.disabled(sealed && filePassword.isEmpty)
            }
        }
        NostrCopySection()
        if !note.isEmpty || !error.isEmpty {
            Section {
                if !note.isEmpty { Text(note).fixedSize(horizontal: false, vertical: true) }
                ErrorLine(text: error)
            }
        }
    }

    private func forget() {
        password = ""
        filePassword = ""
        walletPassword = ""
        text = ""
    }

    /// The payments of a conversation, in the words they are shown with.
    private var payments: [String: [ContactBook.Line]] {
        var lines: [String: [ContactBook.Line]] = [:]
        for payment in session.history.payments where !payment.cancelled {
            guard let key = payment.contact else { continue }
            let words = payment.incoming ? L("You received {} GRIN", payment.amountText) : L("You sent {} GRIN", payment.amountText)
            lines[key, default: []].append(ContactBook.Line(out: !payment.incoming, at: payment.around ?? Date(), text: words + " · " + Say.state(payment)))
        }
        return lines
    }

    private func save() async {
        note = ""
        error = ""
        let secret = password.isEmpty ? nil : taken($password)
        defer { secret?.wipe() }
        do {
            var own: (name: String, npub: String, address: String)?
            if withOwn, let npub = session.npub {
                let card = try? await session.wallet.myCard(publicly: false)
                own = (name: session.cardName.isEmpty ? card?.name ?? "GrinSight" : session.cardName, npub: npub, address: session.address?.full ?? "")
            }
            let file = try await session.wallet.book(contacts: session.contacts, own: own, payments: withTalks ? payments : nil, network: session.network, password: secret)
            guard file.utf8.count <= ContactBook.most else { return error = L("The book is too large") }
            error = await Platform.save(Data(file.utf8), name: "grinsight-contacts.txt") ?? ""
        } catch { self.error = Self.words(error) }
    }

    private func choose() async {
        note = ""
        error = ""
        switch await Platform.readText(most: ContactBook.most) {
        case .text(let read):
            guard let isSealed = ContactBook.isSealed(read) else { return error = L("The file could not be read.") }
            sealed = isSealed
            text = read
        case .cancelled: break
        case .unreadable: error = L("The file could not be read.")
        }
    }

    private func bring() async {
        note = ""
        error = ""
        let (file, own) = (taken($filePassword), taken($walletPassword))
        defer {
            file.wipe()
            own.wipe()
        }
        let paid = Set(session.history.payments.compactMap(\.contact))
        do {
            let came = try await session.wallet.take(book: text, password: file.isEmpty ? nil : file, walletPassword: own.isEmpty ? nil : own, shown: Array(paid),
                                                     network: session.network, unnamed: L("Contact {}", "{}"))
            note = Self.words(came)
            text = ""
        } catch let stopped as ContactBook.Stopped {
            note = Self.words(stopped.taken)
            error = Self.words(stopped.why)
        } catch { self.error = Self.words(error) }
        session.refresh()
    }

    private static func words(_ taken: ContactBook.Taken) -> String {
        var words = [L("Contacts added: {}. Already in the wallet: {}. Messages from the archive: {}.", String(taken.added), String(taken.had), String(taken.messages))]
        if taken.key == true { words.append(L("The message key from the book is in this wallet now. Do not keep using it on the other device.")) }
        if taken.key == false { words.append(L("The book carries a message key: to put it into this wallet, bring the book again with the wallet's password.")) }
        if taken.settings > 0 { words.append(L("The settings in the file were not taken.")) }
        return words.joined(separator: " ")
    }

    private static func words(_ error: any Error) -> String {
        if let rule = error as? RuleError {
            switch rule.code {
            case "book_line": return L("This is not a contact book")
            case "book_empty": return L("There is no contact card in the text")
            case "book_full": return L("At most 500 contacts at once")
            case "book_password": return L("This book is sealed: enter the password of the file")
            case "book_open_key": return L("A message key may only come in a sealed book")
            case "contact", "own_card": return L("A contact could not be saved. Check the names and addresses.")
            default: return Say.error(error)
            }
        }
        switch (error as? HostError)?.name ?? "" {
        case "book_password": return L("The password of the file did not fit, or the file was changed")
        case "book_file": return L("This is not a sealed contact book")
        case "wrong_password": return L("Wrong password")
        default: return Say.error(error)
        }
    }
}

/// The sealed copy of the cards on Nostr. It is off until the owner turns it on.
private struct NostrCopySection: View {
    @Environment(Session.self) private var session
    @State private var copy: NostrCopy?
    @State private var failed = false
    @State private var asking = false
    @State private var leaving = false
    @State private var error = ""

    var body: some View {
        Section(L("A copy on Nostr")) {
            Hint(L("A sealed copy of the contact cards on Nostr relays: after a restore from the words, they come back. No messages, no message key."))
            if let copy {
                if copy.isOn { on(copy) } else { off }
                if !state(copy).isEmpty { Hint(state(copy)) }
                if copy.found > 0 {
                    Text(L("The copy holds contacts that are not in the book: {}.", String(copy.found)))
                    WorkButton(L("Bring them back")) { await run(.restore) }
                }
                WorkButton(L("Look for a copy on Nostr"), prominent: false) { await run(.look) }
                Hint(L("After a restore from the words: the wallet asks the relays for the copy through Tor and offers what the book lacks. A contact removed from the book stays in the copy and can be offered again."))
            } else {
                Hint(failed ? L("Unavailable") : L("Checking…"))
                if failed { WorkButton(L("Try again"), prominent: false) { await run(.status) } }
            }
            ErrorLine(text: error)
        }
        .task { await follow() }
    }

    @ViewBuilder private var off: some View {
        if asking {
            Hint(L("The copy is sealed with keys made from your words and goes through Tor. Relays see one key that now and then writes one sealed record of one size; they cannot read it. Whoever has your words can read it, as they can take your money."))
            HStack {
                WorkButton(L("Turn the copy on")) { await run(.on) }
                Button(L("Cancel")) { asking = false }
            }
        } else { Button(L("Turn the copy on")) { asking = true } }
    }

    @ViewBuilder private func on(_ copy: NostrCopy) -> some View {
        if leaving {
            Hint(L("Turning the copy off replaces it on the relays with an empty one and asks them to delete it. The book on this device stays as it is."))
            if copy.found > 0 { Hint(L("The copy holds contacts that are not in the book: they will be gone with it.")) }
            HStack {
                WorkButton(L("Turn the copy off")) { await run(.off) }
                Button(L("Cancel")) { leaving = false }
            }
        } else { Button(L("Turn the copy off")) { leaving = true } }
    }

    private func day(_ at: Date?) -> String { at.map { Words.date($0, time: true) } ?? "—" }

    private func state(_ copy: NostrCopy) -> String {
        switch copy.state {
        case "idle", "saved": return copy.savedAt == nil ? L("No copy written yet.") : L("The copy was last written {}.", day(copy.savedAt))
        case "waiting": return L("The book changed: the copy is written within a few hours.")
        case "looking": return L("Looking for a copy…")
        case "writing": return L("Writing the copy…")
        case "erasing": return L("Replacing the copy on the relays with an empty one…")
        case "found": return L("A copy written {} was found.", day(copy.foundAt))
        case "none": return L("No copy was found on the relays.")
        case "unreadable": return L("A copy was found, but it does not open with these words.")
        case "failed": return L("The relays did not answer: the wallet tries again later.")
        case "tor": return L("The copy goes through Tor only: switch the connection back to Tor.")
        case "too_many": return L("Too many contacts for one copy.")
        default: return ""
        }
    }

    private func follow() async {
        while !Task.isCancelled && !session.ended {
            if let read = try? await session.wallet.nostrCopy(.status) {
                copy = read
                failed = false
            } else if copy == nil { failed = true }
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
        }
    }

    private func run(_ action: Wallet.CopyAction) async {
        error = ""
        do {
            copy = try await session.wallet.nostrCopy(action)
            failed = false
            asking = false
            leaving = false
        } catch { self.error = Say.error(error) }
        if action == .restore { session.refresh() }
    }
}

/// The GlauxMail contact of the same person: put together, or apart again.
struct LinkedChannels: View {
    @Environment(Session.self) private var session
    let contact: Contact
    @State private var chosen: String?
    @State private var error = ""

    private var linked: Contact? { session.contact(contact.linkedKey) }
    private var free: [Contact] { session.contacts.filter { $0.isGlaux && $0.linkedKey == nil && $0.active } }

    var body: some View {
        if let linked {
            Text(L("Linked GlauxMail contact")).font(.headline)
            channel(linked)
            WorkButton(L("Separate contacts"), prominent: false) { await change(linked, false) }
            ErrorLine(text: error)
        } else if !free.isEmpty {
            Text(L("Link a GlauxMail contact")).font(.headline)
            Hint(L("Choose the same person. Verify their GlauxMail key separately. Older versions may not open this wallet after linking."))
            Picker(L("Contact"), selection: $chosen) {
                Text(L("Choose a contact")).tag(String?.none)
                ForEach(free) { Text($0.name.text + " · " + String($0.key.prefix(8)) + "…").tag(Optional($0.key)) }
            }
            if let other = session.contact(chosen) {
                channel(other)
                let differ = contact.addressKey != nil && other.addressKey != nil && contact.addressKey != other.addressKey
                if differ { Hint(L("The Grin addresses differ.")) }
                WorkButton(L("Link contacts"), prominent: false) { await change(other, true) }.disabled(differ)
            }
            ErrorLine(text: error)
        }
    }

    private func channel(_ other: Contact) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(other.name.text + " · GlauxMail").fontWeight(.semibold)
            Text(other.key).font(.system(.caption, design: .monospaced)).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            if let address = other.address { AddressView(address: address) }
        }
    }

    private func change(_ other: Contact, _ together: Bool) async {
        do {
            try await session.wallet.link(contact, other, together)
            chosen = nil
            error = ""
        } catch { self.error = Say.error(error) }
        session.refresh()
    }
}

/// A picture of a listing, out of the fixed set both windows have.
struct ListingIcon: View {
    let name: String
    @MainActor private static var drawn: [String: Path] = [:]

    private static func path(_ name: String) -> Path {
        if let path = drawn[name] { return path }
        var path = Path()
        for run in Rules.listingIcon(name) { path.addRect(CGRect(x: run.from, y: run.row, width: run.length, height: 1)) }
        drawn[name] = path
        return path
    }

    var body: some View {
        Self.path(name).foregroundStyle(Paint.accent).frame(width: 20, height: 20).accessibilityLabel(Say.icon(name))
    }
}

extension Say {
    static func icon(_ name: String) -> String {
        switch name {
        case "phone": return L("Phone")
        case "laptop": return L("Laptop")
        case "computer": return L("Computer")
        case "parts-pc": return L("Computer parts")
        case "camera": return L("Camera")
        case "audio": return L("Audio")
        case "games": return L("Games")
        case "tv": return L("Television")
        case "clothes": return L("Clothing")
        case "shoes": return L("Shoes")
        case "jewelry": return L("Jewelry")
        case "watch": return L("Watch")
        case "glasses": return L("Glasses")
        case "bag": return L("Bags")
        case "furniture": return L("Furniture")
        case "lamp": return L("Household goods")
        case "tools": return L("Tools")
        case "plants": return L("Plants")
        case "pets": return L("Pets")
        case "kids": return L("Children’s goods")
        case "toys": return L("Toys")
        case "books": return L("Books")
        case "art": return L("Art")
        case "music": return L("Music")
        case "sport": return L("Sport")
        case "bike": return L("Bicycle")
        case "car": return L("Car")
        case "moto": return L("Motorcycle")
        case "parts-auto": return L("Vehicle parts")
        case "home": return L("Housing")
        case "food": return L("Food")
        case "gift": return L("Gifts")
        case "repair": return L("Repair")
        case "beauty": return L("Beauty")
        case "delivery": return L("Delivery")
        case "code": return L("Code and websites")
        case "lessons": return L("Lessons")
        case "translate": return L("Translation")
        case "job": return L("Jobs")
        default: return L("Other")
        }
    }
}
