import GrinSightKit
import SwiftUI

extension Say {
    static func request(_ state: String) -> String {
        switch state {
        case "accepted": return L("Chat accepted")
        case "sent": return L("Accepted by relay")
        default: return L("Queued")
        }
    }

    static func mode(_ mode: String) -> String {
        switch mode {
        case "off": return L("Off")
        case "card": return L("By invitation")
        default: return L("Anyone")
        }
    }
}

/// A signed card that came, or the answer to one's own.
struct IntroductionRow: View {
    @Environment(Session.self) private var session
    let introduction: Requests.Introduction

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 4) {
                Text(introduction.name).fontWeight(.semibold)
                Hint(introduction.isReply ? L("Your card was answered") : L("Wants to be in your contacts"))
            }
            Spacer()
            WorkButton(L("Look")) { await session.open(introduction) }
        }
    }
}

struct RequestsRow: View {
    @Environment(Session.self) private var session
    let count: Int

    var body: some View {
        Card {
            Text(L("Chat requests") + " · " + String(count)).fontWeight(.semibold)
            Spacer()
            Button(L("Look")) { session.sheet = .requests }.buttonStyle(.main)
        }
    }
}

/// Who may ask for a chat, who did, and who is not heard.
/// A card with a code of its own for so many requests: for a page or a group
/// where the permanent code does not belong.
private struct LimitedCard: View {
    @Environment(Session.self) private var session
    @State private var typed = "1"
    @State private var unlimited = false
    @State private var withAddress = true
    @State private var link = ""
    @State private var error = ""

    private var count: UInt64? { UInt64(typed.trimmingCharacters(in: .whitespaces)).flatMap { (1...2_147_483_647).contains($0) ? $0 : nil } }

    var body: some View {
        DisclosureGroup(L("Request limit")) {
            VStack(alignment: .leading, spacing: 8) {
                if link.isEmpty {
                    TextField(L("Number of requests"), text: $typed).textFieldStyle(.roundedBorder).frame(maxWidth: 160).disabled(unlimited)
                    if !unlimited && count == nil { Hint(L("Enter a whole number from 1 to 2147483647.")) }
                    Toggle(L("Unlimited"), isOn: $unlimited)
                    Toggle(L("Include my Grin address"), isOn: $withAddress)
                    WorkButton(L("Create a card"), prominent: false) { await make() }.disabled((!unlimited && count == nil) || session.npub == nil)
                } else {
                    HStack {
                        Spacer()
                        QRCode(text: link).frame(width: 220, height: 220)
                        Spacer()
                    }
                    CopyButton(text: link)
                    Hint(L("Copies of this card use the same code. Reopen the card to create a new invitation."))
                }
                ErrorLine(text: error)
            }
            .padding(.top, 8)
        }
    }

    private func make() async {
        guard let npub = session.npub else { return }
        do {
            let own = try? await session.wallet.myCard(publicly: false)
            let name = session.cardName.isEmpty ? own?.name ?? "GrinSight" : session.cardName
            link = try await session.wallet.limitedCard(name: name.isEmpty ? "GrinSight" : name, npub: npub, address: withAddress ? session.address : nil,
                                                        requests: unlimited ? nil : count, network: session.network)
            error = ""
        } catch let rule as RuleError where rule.code == "cards_full" {
            error = L("All 128 codes are active. Wait for one to run out or revoke all invitations.")
        } catch { self.error = Say.error(error) }
        session.refresh()
    }
}

struct RequestsView: View {
    @Environment(Session.self) private var session
    @State private var asked: String?
    @State private var error = ""

    var body: some View {
        let requests = session.requests
        Panel(title: L("Chat requests")) {
            if !requests.ready || session.requestsStale {
                Hint(session.npub == nil ? L("Create a message key first") : L("Checking…"))
            } else {
                mode(requests)
                if requests.mode == "card" { LimitedCard() }
                ErrorLine(text: error)
                Divider()
                Text(L("Incoming") + " · " + String(requests.incoming.count)).font(.headline)
                if requests.incoming.isEmpty { Hint(L("No incoming requests")) } else { Hint(L("Names are unverified. Check the key before accepting. Accepting adds a contact.")) }
                ForEach(requests.incoming) { incoming($0) }
                if !requests.outgoing.isEmpty {
                    Text(L("Outgoing")).font(.headline)
                    ForEach(requests.outgoing) { row in Line(row.npub, Say.request(row.state)) }
                }
                blocked(requests)
            }
        }
    }

    @ViewBuilder private func mode(_ requests: Requests) -> some View {
        Text(L("Who can request a chat?")).font(.headline)
        Picker(L("Who can request a chat?"), selection: Binding(get: { asked ?? requests.mode ?? "" }, set: { asked = $0 == requests.mode ? nil : $0 })) {
            ForEach(["off", "card", "any"], id: \.self) { Text(Say.mode($0)).tag($0) }
        }
        .pickerStyle(.segmented).labelsHidden()
        if let asked {
            if !requests.incoming.isEmpty { Hint(L("This will clear pending incoming requests.")) }
            HStack {
                WorkButton(L("Confirm")) {
                    // only the requests on the page are agreed to
                    let shown = requests.incoming
                    await act { try await session.wallet.setRequests(asked, clearing: shown) }
                    self.asked = nil
                }
                Button(L("Cancel")) { self.asked = nil }
            }
        }
    }

    private func incoming(_ row: Requests.Incoming) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(row.name.text).fontWeight(.semibold)
            if row.name.suspicious { Hint(L("Look-alike or hidden letters in this name: compare the address.")) }
            Text(row.npub).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
            if !row.text.isEmpty { Text(row.text).fixedSize(horizontal: false, vertical: true) }
            if let address = row.address { AddressView(address: address) } else { Hint(L("Chat only, no address")) }
            HStack {
                WorkButton(L("Accept")) { await act { try await session.wallet.answer(row, .accept) } }
                WorkButton(L("Decline"), prominent: false) { await act { try await session.wallet.answer(row, .decline) } }
                WorkButton(L("Block sender"), prominent: false) { await act { try await session.wallet.answer(row, .block) } }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .carded(radius: 12)
    }

    @ViewBuilder private func blocked(_ requests: Requests) -> some View {
        let contacts = requests.blockedContacts.sorted()
        if !contacts.isEmpty { Text(L("Blocked contacts")).font(.headline) }
        ForEach(contacts, id: \.self) { key in
            HStack {
                Text(session.contact(key)?.name.text ?? key).lineLimit(1).truncationMode(.middle)
                Spacer()
                WorkButton(L("Unblock"), prominent: false) { await act { try await session.wallet.block(contact: key, peer: session.contact(key)?.linkedKey, false) } }
            }
        }
        if !requests.blocked.isEmpty { Text(L("Blocked senders")).font(.headline) }
        ForEach(requests.blocked, id: \.self) { npub in
            HStack {
                Text(npub).font(.system(.caption, design: .monospaced)).lineLimit(1).truncationMode(.middle)
                Spacer()
                WorkButton(L("Unblock"), prominent: false) { await act { try await session.wallet.unblock(sender: npub) } }
            }
        }
    }

    private func act(_ action: @MainActor () async throws -> Requests) async {
        do {
            session.took(try await action())
            error = ""
        } catch {
            self.error = L("Could not complete the action. Check the contact details and chat requests.")
            session.refresh()
        }
    }
}

/// A blocked contact stays in the list; their messages are not taken.
struct BlockButton: View {
    @Environment(Session.self) private var session
    let contact: Contact
    @State private var error = ""

    var body: some View {
        let blocked = session.requests.blockedContacts.contains(contact.key)
        VStack(alignment: .leading, spacing: 6) {
            WorkButton(blocked ? L("Unblock") : L("Block the contact"), prominent: false) {
                do {
                    session.took(try await session.wallet.block(contact: contact.key, peer: contact.linkedKey, !blocked))
                    error = ""
                } catch { self.error = Say.error(error) }
            }
            .disabled(!session.requests.ready || session.requestsStale)
            ErrorLine(text: error)
        }
    }
}

/// The key the owner writes and is written to by: seen with the password, or
/// taken from another wallet. Neither is ever put on the clipboard.
struct MessageKeyView: View {
    @Environment(Session.self) private var session
    @State private var password = ""
    @State private var shown = ""
    @State private var brought = ""
    @State private var second = ""
    @State private var error = ""
    @State private var note = ""

    var body: some View {
        Panel(title: L("Message key")) {
            Hint(L("Your name for messages and contact cards (npub). The recovery words do not bring it back: to keep it in another wallet, carry it there. It moves no money, but whoever has it reads and writes messages as you."))
            if let npub = session.npub {
                Line("npub", npub)
                if shown.isEmpty {
                    PasswordField(L("Password"), text: $password)
                    WorkButton(L("Show the message key")) { await show() }.disabled(password.isEmpty)
                } else {
                    Hint(L("Type it into the other wallet. Whoever has this key reads and writes messages as you; it moves no money. It is not copied to the clipboard."))
                    Text(shown).font(.system(.title3, design: .monospaced)).fixedSize(horizontal: false, vertical: true)
                    Button(L("Hide key")) { shown = "" }
                }
            } else {
                WorkButton(L("Create a message key")) {
                    do {
                        try await session.wallet.createMessageKey()
                        error = ""
                    } catch { self.error = Self.words(error) }
                    session.refresh()
                }
            }
            Divider()
            Text(L("Bring a key from another wallet")).font(.headline)
            Hint(L("The key of this wallet is replaced by the one you bring. Contacts see you under it, and the check code has to be compared with each of them again. Do not keep using it in the other wallet."))
            PasswordField(L("Message key of the other wallet (nsec1…)"), text: $brought)
            PasswordField(L("Password of this wallet"), text: $second)
            WorkButton(L("Use this key"), prominent: false) { await bring() }.disabled(brought.isEmpty || second.isEmpty)
            if !note.isEmpty { Text(note).fixedSize(horizontal: false, vertical: true) }
            ErrorLine(text: error)
        }
        .privateScreen()
        .onDisappear { shown = "" }
    }

    private func show() async {
        let secret = taken($password)
        defer { secret.wipe() }
        do {
            shown = try await session.wallet.messageKey(password: secret)
            error = ""
        } catch { self.error = Self.words(error) }
    }

    private func bring() async {
        let (key, secret) = (taken($brought), taken($second))
        defer { for bytes in [key, secret] { bytes.wipe() } }
        note = ""
        shown = ""
        let before = session.npub
        do {
            let now = try await session.wallet.bringMessageKey(key, password: secret)
            error = ""
            note = now != nil && now == before ? L("This wallet already uses this key")
                : L("The key is in this wallet. Compare the check code with each contact again, and do not keep using the key in the other wallet.")
        } catch HostError.timeout {
            error = L("The wallet did not answer in time. Look at the npub above before trying again.")
        } catch { self.error = Self.words(error) }
        session.refresh()
    }

    private static func words(_ error: any Error) -> String {
        guard let error = error as? HostError, case .refused(let name, _, let reason) = error else { return Say.error(error) }
        switch name {
        case "invalid_params": return L("This is not a message key: it begins with nsec1")
        case "conflict": return L("This wallet already uses this key")
        case "not_found": return L("This wallet has no message key yet")
        case "refused" where reason.contains("waits for its reply"):
            return L("A payment sent through messages still waits for its reply. Change the key when it has come back or was cancelled.")
        case "refused" where reason.contains("belongs to a contact"): return L("This key belongs to one of your contacts")
        default: return Say.error(error)
        }
    }
}
