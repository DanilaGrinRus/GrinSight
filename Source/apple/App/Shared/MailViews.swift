import GrinSightKit
import SwiftUI

extension Say {
    static func route(_ route: Mail.Route) -> String {
        switch route {
        case .auto: return L("I2P, then direct")
        case .i2p: return L("I2P only")
        case .direct: return L("Direct only")
        }
    }

    static func i2p(_ mail: Mail) -> String {
        switch mail.i2pState {
        case "ready": return L("Listening")
        case "starting": return L("Connecting…")
        case "off": return L("Off")
        case "error", "key_error": return L("Check status")
        default: return L("Unavailable")
        }
    }

    static func i2pNote(_ mail: Mail) -> String {
        switch mail.i2pState {
        case "key_error": return L("Cannot read or save the local I2P key. Check file access, then turn reception off and on. Do not delete the key.")
        case "error": return L("The built-in I2P router reported a protocol error.")
        case "unavailable": return L("The built-in router could not connect to I2P. Check your internet connection.")
        default: return L("When enabled, the built-in router connects to I2P without Tor. The first connection may take a while.")
        }
    }

    static func mail(_ error: any Error) -> String {
        if let error = error as? RuleError {
            switch error.code {
            case "addresses": return L("Enter numeric IP:port addresses. A wildcard listener needs a reachable invitation address.")
            case "unsigned": return refusal("unsigned", "")
            case "invitation": return L("Invitation could not be verified.")
            case "not_confirmed": return L("Contact save could not be confirmed")
            case "unreadable": return L("GlauxMail is unavailable")
            default: return Say.error(error)
            }
        }
        guard case .refused(let name, _, let reason)? = error as? HostError, name != "locked", !reason.isEmpty else { return Say.error(error) }
        return refusal(Mail.refusal(reason), Rules.clean(reason, as: .line).text)
    }

    private static func refusal(_ code: String, _ words: String) -> String {
        switch code {
        case "journal_full": return L("The invitation journal is full. Try again after an active invitation expires.")
        case "invalid": return L("Invitation could not be verified.")
        case "expired": return L("The invitation has expired, ask for a new one")
        case "other_key": return L("This invitation belongs to a different contact.")
        case "existing": return L("Open the saved contact and choose Edit to update its invitation.")
        case "other_network": return L("This invitation is for another Grin network.")
        case "stun": return L("Give up to three STUN servers as host:port.")
        case "looking": return L("The wallet is still looking for an address your contact can reach. Try again in a few seconds.")
        case "own": return L("This is your own invitation.")
        case "key_changed": return L("This contact’s encryption key changed. The wallet kept the saved key.")
        case "reception_off": return L("Turn on GlauxMail reception first: an invitation holds the address at which your wallet answers.")
        case "addresses": return L("Give the listen address as IP:port and an invitation address your contact can reach.")
        case "permission": return L("GlauxMail needs your permission for a direct connection: turn on reception in the GlauxMail window.")
        case "settings": return L("The GlauxMail settings file could not be read or saved. Check that the wallet’s folder can be written to.")
        case "key_used": return L("This invitation’s encryption key already belongs to another of your contacts.")
        case "unsigned": return L("Ask your contact for a new signed GlauxMail invitation (glaux3).")
        case "lifetime": return L("Choose an invitation lifetime of 1, 7 or 30 days.")
        default: return L("GlauxMail refused: {}", words)
        }
    }
}

/// GlauxMail in three steps: reception, one's own invitation, the contact's.
struct MailView: View {
    @Environment(Session.self) private var session
    /// The contact whose invitation is renewed.
    let contact: Contact?
    @State private var mail: Mail?
    @State private var step = Step.reception
    @State private var error = ""

    enum Step: Hashable { case reception, mine, theirs }

    private var paused: Bool { session.connection?.isPending == true || session.connection?.mailPaused == true }

    var body: some View {
        Panel(title: "GlauxMail") {
            Picker(L("Show"), selection: $step) {
                Text(L("1 · Reception")).tag(Step.reception)
                Text(L("2 · My invitation")).tag(Step.mine)
                Text(L("3 · Contact’s invitation")).tag(Step.theirs)
            }
            .pickerStyle(.segmented).labelsHidden()
            ErrorLine(text: error)
            if let mail {
                switch step {
                case .reception: MailReception(mail: mail, paused: paused) { self.mail = $0 }
                case .mine: MailInvitation(mail: mail, paused: paused)
                case .theirs: MailContact(contact: contact)
                }
            } else if error.isEmpty { Hint(L("Listener state unknown")) }
        }
        .task {
            if contact != nil { step = .theirs }
            while !Task.isCancelled && !session.ended {
                do {
                    let read = try await session.wallet.mail()
                    if read != mail { mail = read }
                    error = ""
                } catch { if mail == nil { self.error = Say.mail(error) } }
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
            }
        }
    }
}

private struct MailReception: View {
    @Environment(Session.self) private var session
    let mail: Mail
    let paused: Bool
    let took: (Mail) -> Void
    @State private var route = Mail.Route.direct
    @State private var byHand = false
    @State private var listen = ""
    @State private var advertise = ""
    @State private var stun = ""
    @State private var agreed = false
    @State private var error = ""

    private var usesIP: Bool { route != .i2p }
    private var needsConsent: Bool { usesIP && mail.torRoute && !mail.besideTor }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if paused { pause } else {
                Picker(L("Route"), selection: $route) { ForEach(Mail.Route.allCases, id: \.self) { Text(Say.route($0)).tag($0) } }
                switch route {
                case .i2p: Hint(L("Both wallets need I2P. They will never connect to each other directly by IP."))
                case .auto: Hint(L("Direct fallback can reveal your IP. Invitations can include your IP even when I2P is ready."))
                case .direct: Hint(L("GlauxMail connects directly. Contacts with an invitation can see your IP."))
                }
                if usesIP { Hint(L("The wallet may open a port on your router. Both wallets must be online and unlocked.")) }
                state
                if usesIP { addresses }
                if needsConsent { Toggle(L("I agree: contacts with my invitation see my IP address"), isOn: $agreed) }
                ErrorLine(text: error)
                HStack {
                    if !mail.enabled || route != mail.route || byHand || needsConsent {
                        WorkButton(mail.enabled ? L("Apply listener settings") : L("Enable listener")) { await set(true) }.disabled(needsConsent && !agreed)
                    }
                    if mail.enabled || mail.configured { WorkButton(L("Stop listener"), prominent: false) { await set(false) } }
                }
                if mail.enabled || mail.configured { carried }
            }
            if mail.damaged {
                Hint(L("Some inbox files could not be verified. Archiving keeps a copy outside the delivery queue."))
                WorkButton(L("Archive damaged messages"), prominent: false) {
                    do { try await session.wallet.archiveDamagedMail() } catch { self.error = Say.mail(error) }
                }
            }
        }
        .onAppear {
            route = mail.enabled || mail.configured ? mail.route : .auto
            byHand = !mail.auto && !mail.listen.isEmpty
            listen = mail.listen
            advertise = mail.advertise
            stun = mail.stun
        }
        .onChange(of: route) { agreed = false }
    }

    /// What the owner sends through it; either may go the spare way instead.
    private var carried: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("What goes through GlauxMail")).font(.headline)
            Toggle(L("Payments to contacts"), isOn: carries("mail-payments"))
            Toggle(L("Messages"), isOn: carries("mail-messages"))
            if session.settings["mail-payments"] == "off" || session.settings["mail-messages"] == "off" {
                Hint(L("What is off goes over Nostr, if the contact has it. Whatever others send you through GlauxMail still arrives."))
            }
        }
    }

    private func carries(_ key: String) -> Binding<Bool> {
        Binding(get: { session.settings[key] != "off" }, set: { session.save(key, $0 ? "on" : "off") })
    }

    /// The chosen route keeps it from connecting; only the owner lets it.
    @ViewBuilder private var pause: some View {
        if session.connection?.isPending == true { Hint(L("Offline")) } else {
            Hint(L("GlauxMail is paused. Resuming allows connections outside Tor."))
            WorkButton(L("Allow GlauxMail outside Tor"), prominent: false) {
                guard let connection = session.connection else { return }
                do {
                    session.changed(try await session.wallet.resumeMail(from: connection))
                    error = ""
                } catch { self.error = Say.mail(error) }
            }
            ErrorLine(text: error)
        }
    }

    @ViewBuilder private var state: some View {
        if mail.configured && !mail.enabled { Hint(L("Reception is enabled but inactive.")) } else if !mail.enabled { Hint(L("Listener off")) }
        if mail.enabled {
            if mail.route != .direct {
                Line("I2P", Say.i2p(mail))
                if mail.i2pState != "ready" { Hint(Say.i2pNote(mail)) }
            }
            if mail.route != .i2p { Line("IP", reach) }
            if mail.reach == "ipv6" { Hint(L("Your router may still block calls from outside: try it with a contact.")) }
            if mail.reach == "local" { Hint(L("Contacts outside your network cannot reach you: allow UPnP or NAT-PMP on your router, or set the address by hand.")) }
            if mail.route != .i2p, mail.carrierNat { Hint(L("Your provider shares one outside address among many customers, so a port on your router does not help.")) }
            if mail.punch == "no_stun", mail.route != .i2p, let punch { Hint(punch) }
            if mail.inbox == "inbox_read_retry" { Hint(L("GlauxMail could not read an inbox file. It will retry.")) }
            if mail.sharedKey { Hint(L("Two contacts name the same GlauxMail encryption key, so only one of them can be reached. Ask both for a new card.")) }
            switch mail.problem {
            case "no_connection": Hint(L("The connection is unavailable."))
            case "no_receipt": Hint(L("Waiting for delivery confirmation. Check the connection."))
            case "other": Hint(mail.detail)
            default: EmptyView()
            }
        }
    }

    private var reach: String {
        guard mail.auto else { return mail.listen }
        switch mail.reach {
        case "searching": return L("Looking for an address your contact can reach…")
        case "public": return L("Your address is open to contacts") + ": " + mail.advertise
        case "router": return L("Your router opened a port") + ": " + mail.advertise
        case "ipv6": return L("Public IPv6 address") + ": " + mail.advertise
        case "local": return L("Only your local network") + ": " + mail.advertise
        default: return L("No address found. Set the address by hand.")
        }
    }

    private var punch: String? {
        switch mail.punch {
        case "ready": return L("NAT punching is ready: when no address answers, the wallets agree over Nostr and connect directly over UDP")
        case "no_contacts": return L("NAT punching is ready for contacts whose invitation was made by version 0.5.1 or later.")
        case "no_signal": return L("NAT punching waits for the Nostr connection.")
        case "no_stun": return L("No STUN server answered, so NAT punching is not available now.")
        case "unavailable": return L("NAT punching needs Nostr, which is switched off.")
        default: return nil
        }
    }

    private var addresses: some View {
        VStack(alignment: .leading, spacing: 8) {
            Toggle(L("Set the address by hand"), isOn: $byHand)
            if byHand {
                TextField(L("Listen address (numeric IP:port)"), text: $listen, prompt: Text(verbatim: "0.0.0.0:3418")).textFieldStyle(.themed).autocorrectionDisabled()
                TextField(L("Invitation address (required for a wildcard listen address)"), text: $advertise, prompt: Text(verbatim: "203.0.113.5:3418")).textFieldStyle(.themed).autocorrectionDisabled()
                TextField(L("Your STUN servers, host:port, comma-separated (empty: public ones)"), text: $stun, prompt: Text(verbatim: "stun.example.org:3478")).textFieldStyle(.themed).autocorrectionDisabled()
                if stun != mail.stun {
                    WorkButton(L("Save STUN servers"), prominent: false) {
                        do {
                            took(try await session.wallet.saveStun(stun))
                            error = ""
                        } catch { self.error = Say.mail(error) }
                    }
                }
            }
        }
    }

    private func set(_ on: Bool) async {
        do {
            let hand = byHand && usesIP
            // stopping keeps the route it had
            took(try await session.wallet.configureMail(on, route: on ? route : mail.route, listen: hand ? listen : "", advertise: hand ? advertise : "", besideTor: on && needsConsent && agreed))
            agreed = false
            error = ""
        } catch { self.error = Say.mail(error) }
        session.refresh()
    }
}

/// The owner's own invitation: what is in it stands above its text.
private struct MailInvitation: View {
    @Environment(Session.self) private var session
    let mail: Mail
    let paused: Bool
    @State private var days: Int64 = 7
    @State private var issued: Mail.Issued?
    @State private var given: [Mail.Given]?
    @State private var error = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Hint(L("GlauxMail: exchange invitations to connect over I2P or directly."))
            if !mail.enabled || paused { Hint(L("Reception is off: turn it on in step 1 first.")) } else {
                MailWarning(mail: mail)
                Picker(L("Invitation validity"), selection: $days) {
                    Text(L("1 day")).tag(Int64(1))
                    Text(L("7 days")).tag(Int64(7))
                    Text(L("30 days")).tag(Int64(30))
                }
                .fixedSize()
                if !mail.canInvite { Hint(mail.route == .direct ? L("Looking for an address your contact can reach…") : Say.i2pNote(mail)) }
                WorkButton(L("Create invitation")) {
                    do {
                        issued = try await session.wallet.issueInvitation(days: days, route: mail.route)
                        error = ""
                    } catch { self.error = Say.mail(error) }
                }
                .disabled(!mail.canInvite)
                ErrorLine(text: error)
                if let card = issued?.card ?? mail.invite {
                    if let destinations = issued?.destinations ?? mail.destinations { Line(L("Address in the signed invitation"), destinations) }
                    if let expires = issued?.expires ?? mail.expires { Line(L("Expires"), Words.date(expires, time: true)) }
                    Text(card).font(.system(.caption, design: .monospaced)).lineLimit(4).textSelection(.enabled)
                    CopyButton(text: card)
                }
            }
            if let given {
                if given.isEmpty { Hint(L("No invitations to show.")) }
                ForEach(Array(given.enumerated()), id: \.offset) { _, one in
                    Line(Words.date(one.issued, time: true) + " → " + Words.date(one.expires, time: true), one.fromBoard ? L("Listing conversation") : L("Manual invitation"))
                }
            } else {
                WorkButton(L("My invitations"), prominent: false) {
                    do { given = try await session.wallet.invitations() } catch { self.error = Say.mail(error) }
                }
            }
        }
        // one made for another route is not shown under this one
        .onChange(of: mail.route) { issued = nil }
    }
}

/// Who will see the address of this computer, said before an invitation goes.
private struct MailWarning: View {
    let mail: Mail

    var body: some View {
        if mail.route == .auto { Hint(L("Direct fallback can reveal your IP. Invitations can include your IP even when I2P is ready.")) }
        if mail.route != .i2p, !mail.advertise.isEmpty { Hint(L("The contact will see the address of your computer") + ": " + mail.advertise) }
    }
}

/// The addresses and the code of a reviewed invitation.
private struct MailReview: View {
    let review: Mail.Review

    var body: some View {
        if let previous = review.previous { Line(L("Saved contact address"), previous + (review.previousDirect.map { "\nIP · " + $0 } ?? "")) }
        Line(L("Address in the signed invitation"), review.endpoint + (review.direct.map { "\nIP · " + $0 } ?? ""))
        if review.withoutExpiry { Hint(L("No expiration")) }
        Hint(L("Compare this code with your contact using a separate channel before saving."))
        Text(review.code).font(.system(.title3, design: .monospaced)).textSelection(.enabled)
    }
}

/// A contact's invitation: checked, compared, and only then saved.
private struct MailContact: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let contact: Contact?
    @State private var name = ""
    @State private var text = ""
    @State private var review: Mail.Review?
    @State private var error = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Hint(L("Paste the invitation, check both the address and the code, then save the contact."))
            TextField(L("Contact name"), text: $name).textFieldStyle(.themed)
            TextField(L("Contact invitation"), text: $text, axis: .vertical).lineLimit(3...6).textFieldStyle(.themed).autocorrectionDisabled()
            WorkButton(L("Check invitation"), prominent: review == nil) {
                do {
                    review = try await session.wallet.review(invitation: text, of: contact)
                    error = ""
                } catch { self.error = Say.mail(error) }
            }
            .disabled(text.isEmpty)
            if let review {
                MailReview(review: review)
                WorkButton(L("Save GlauxMail contact")) { await save(review) }.disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            ErrorLine(text: error)
        }
        .onAppear { name = contact?.rawName ?? "" }
        // another text needs a review of its own
        .onChange(of: text) { review = nil }
    }

    private func save(_ review: Mail.Review) async {
        do {
            try await session.wallet.save(review, name: name.trimmingCharacters(in: .whitespacesAndNewlines))
            session.refresh()
            dismiss()
        } catch { self.error = Say.mail(error) }
    }
}

/// An invitation that came in a conversation, or one's own to send there.
struct MailOffer: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let from: Contact
    /// `nil`: the owner sends an own one.
    let invitation: String?
    @State private var mail: Mail?
    @State private var review: Mail.Review?
    @State private var renewed: Contact?
    @State private var answer = false
    @State private var error = ""

    private var ready: Bool { mail?.canInvite == true && session.connection?.isPending != true && session.connection?.mailPaused != true }
    private var name: String { renewed?.rawName ?? Mail.name(beside: from.rawName) }

    var body: some View {
        Panel(title: "GlauxMail") {
            if invitation == nil { send } else { accept }
            ErrorLine(text: error)
        }
        .task { await look() }
    }

    @ViewBuilder private var send: some View {
        Text(L("Send a GlauxMail invitation to “{}” in this chat?", from.name.text))
        if let mail {
            if mail.enabled {
                Hint(Say.route(mail.route))
                MailWarning(mail: mail)
                if !mail.canInvite { Hint(mail.route == .direct ? L("The wallet is still looking for an address your contact can reach. Try again in a few seconds.") : Say.i2pNote(mail)) }
            } else { Hint(L("GlauxMail reception is off. Turn it on first: the invitation holds the address at which your wallet answers.")) }
        }
        if ready {
            WorkButton(L("Send invitation")) {
                if await sendOwn() { dismiss() }
            }
        } else { Button(L("GlauxMail settings")) { session.sheet = .mail(nil) } }
    }

    @ViewBuilder private var accept: some View {
        Text(L("“{}” sent you a GlauxMail invitation.", from.name.text))
        if let review {
            MailReview(review: review)
            Hint(review.renews ? L("This updates your GlauxMail contact “{}”.", name) : L("It will be saved as a separate contact “{}”.", name))
            if ready, let mail {
                MailWarning(mail: mail)
                Toggle(L("Send invitation") + " · " + Say.route(mail.route), isOn: $answer)
            } else { Hint(L("Your GlauxMail invitation is not ready. You can send it later from this chat.")) }
            HStack {
                WorkButton(L("Accept")) { await save(review) }
                Button(L("Not now")) { dismiss() }
            }
        } else if error.isEmpty { Hint(L("Checking the invitation…")) }
    }

    private func look() async {
        mail = try? await session.wallet.mail()
        guard let invitation else { return }
        do {
            let found = try await session.wallet.review(received: invitation, contacts: session.contacts)
            review = found.review
            renewed = found.contact
        } catch { self.error = Say.mail(error) }
    }

    private func sendOwn() async -> Bool {
        guard let route = mail?.route else { return false }
        do {
            let issued = try await session.wallet.issueInvitation(days: 7, route: route)
            try await session.wallet.send(message: issued.card, to: from)
            return true
        } catch {
            self.error = Say.mail(error)
            return false
        }
    }

    /// Saved first: what fails after that is said apart.
    private func save(_ review: Mail.Review) async {
        do { try await session.wallet.save(review, name: name) } catch {
            self.error = Say.mail(error)
            return
        }
        session.refresh()
        if answer && ready {
            guard await sendOwn() else {
                self.review = nil
                error = L("The contact is saved, but your invitation was not sent back: {}", error)
                return
            }
        }
        dismiss()
    }
}
