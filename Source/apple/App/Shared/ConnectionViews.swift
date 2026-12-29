import GrinSightKit
import SwiftUI

/// The first question of a new wallet: how to connect. Nothing goes out before
/// it is answered, and every answer is a good one.
struct ConnectionChoice: View {
    @Environment(Session.self) private var session
    @State private var error = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                Text(L("How should the wallet go online?")).font(.title.bold()).accessibilityAddTraits(.isHeader)
                Hint(L("You can change this later under Connection."))
                option(L("Tor for payments"), Say.torForPayments + " " + Say.servicesToo, prominent: true) {
                    await session.choose(.torForPayments)
                }
                option(L("everything through Tor"), L("Blocks, messages and payments go over Tor. The wallet first checks which way gets through; until then nothing is loaded."), prominent: false) {
                    await session.prove(everything: true)
                }
                option(L("Work without Tor"), Say.withoutTor + " " + Say.servicesToo, prominent: false) {
                    await session.choose(.direct)
                }
                option(L("Stay offline for now"), L("The wallet opens and shows what it knows. Nothing is loaded and nothing is sent."), prominent: false) {
                    await session.choose(.offline)
                }
                DisclosureGroup(L("What to check")) { WaysView().padding(.top, 8) }
                ErrorLine(text: error)
            }
            .frame(maxWidth: 560, alignment: .leading)
            .padding(32)
            .frame(maxWidth: .infinity)
        }
    }

    private func option(_ title: String, _ about: String, prominent: Bool, _ choose: @escaping @MainActor () async -> String?) -> some View {
        Card {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).fontWeight(.semibold)
                Hint(about)
            }
            Gap()
            WorkButton(L("Choose"), prominent: prominent) { error = await choose() ?? "" }
        }
    }
}

extension Say {
    // what each way shows to others
    static var torForPayments: String {
        Platform.isPhone ? L("Payments to your address come over Tor. Blocks and messages are loaded directly: nodes and relays see the address of this phone, not whom you pay.")
            : L("Payments to your address come over Tor. Blocks and messages are loaded directly: nodes and relays see the address of this computer, not whom you pay.")
    }
    static var withoutTor: String {
        Platform.isPhone ? L("The fastest way. Nodes, relays and services see the address of this phone. Payments go by contact or by text.")
            : L("The fastest way. Nodes, relays and services see the address of this computer. Payments go by contact or by text.")
    }
    static var goingDirect: String {
        Platform.isPhone ? L("Nodes, relays and services will see the address of this phone. Payments to your address over Tor will not arrive.")
            : L("Nodes, relays and services will see the address of this computer. Payments to your address over Tor will not arrive.")
    }
    static var goingHalf: String {
        Platform.isPhone ? L("Nodes and relays will see the address of this phone. Payments to addresses still go over Tor.")
            : L("Nodes and relays will see the address of this computer. Payments to addresses still go over Tor.")
    }

    static var servicesToo: String {
        Platform.hasExchange ? L("The board and the exchange, if they are on, will connect directly too and see your IP. You can turn each off under Connection.")
            : L("The board, if it is on, will connect directly too and see your IP. You can turn it off under Connection.")
    }
}

extension Session {
    /// The route is found by a check first; until then the wallet has none.
    /// Not `everything`: what is loaded directly was said before the choice.
    func prove(everything: Bool) async -> String? {
        guard let connection else { return L("The connection preference could not be saved.") }
        do {
            tor.stop(revoking: false)
            changed(try await wallet.prepareTor(everything: everything, from: connection))
            wish(directServices: !everything)
            tor.check(setup: true)
            return nil
        } catch { return Say.error(error) }
    }

    /// The route the owner chose; gives the words of a refusal.
    func choose(_ route: Wallet.Route) async -> String? {
        guard let connection else { return L("The connection preference could not be saved.") }
        // bare Tor needs no proof first; a blocked one, or one with bridges, does
        if route == .torForPayments, connection.isPending, !tor.startsPlain { return await prove(everything: false) }
        do {
            tor.stop(revoking: false)
            let now = try await wallet.choose(route, from: connection)
            changed(now)
            wish(directServices: route == .direct || route == .torForPayments)
            // the chosen route still needs its first real answer
            if route == .torForPayments, !now.isChecked { tor.check(setup: false) }
            return nil
        } catch let error as HostError where error.name == "connection_changed" {
            refresh()
            return L("The connection was changed elsewhere. Look at it and choose again.")
        } catch { return Say.error(error) }
    }
}

struct ConnectionView: View {
    @Environment(Session.self) private var session
    @State private var error = ""
    @State private var asking: Wallet.Route?
    /// Simple view: the state first, the rest one press further.
    @State private var everything = false

    var body: some View {
        if session.detailed || everything || session.connection?.isPending == true { full } else { simple }
    }

    private var simple: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                FourStates()
                Row {
                    if broken { Button(L("Fix it")) { everything = true }.buttonStyle(.main) }
                    Button(L("All details")) { everything = true }
                    Button(L("Problems") + (session.troubles.active > 0 ? " · " + String(session.troubles.active) : "")) { session.sheet = .troubles }
                }
            }
            .padding(24)
            .frame(maxWidth: 560, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    private var broken: Bool {
        session.receiving.address == .failed || session.receiving.messages == .failed || (session.chain.configured && session.chain.phase == "down")
    }

    private var full: some View {
        Form {
            Section(L("Connection")) {
                LabeledContent(L("Now"), value: session.connection.map { Say.way($0) } ?? L("state unknown"))
                if let connection = session.connection {
                    if connection.isPending {
                        button(L("Tor for payments"), .torForPayments)
                        button(L("Work without Tor"), .direct)
                    } else if connection.isDirect {
                        Hint(L("You work without Tor. Payments go by contact or by text."))
                    } else {
                        if connection.profile != 1 { button(L("everything through Tor"), .everythingOverTor) }
                        if connection.profile != 2 { button(L("Tor for payments, the rest directly"), .torForPayments) }
                        button(L("Work without Tor"), .direct)
                    }
                }
                if let asking {
                    Hint(asking == .direct
                        ? Say.goingDirect + " " + Say.servicesToo
                        : Say.goingHalf + " " + Say.servicesToo)
                    Row {
                        WorkButton(L("Confirm the choice")) {
                            error = await session.choose(asking) ?? ""
                            self.asking = nil
                        }
                        Button(L("Back")) { self.asking = nil }
                    }
                }
                ErrorLine(text: error)
            }
            Section(L("Tor")) {
                TorCheckView()
                if session.connection?.isPending != true || session.connection?.asked == true {
                    Button(L("Check the connection")) { session.tor.check(setup: session.connection?.isPending == true) }
                        .disabled(session.tor.isRunning || session.tor.options.ways.isEmpty)
                    DisclosureGroup(L("What to check")) { WaysView().padding(.top, 8) }
                    BridgesView()
                }
            }
            if let connection = session.connection, !connection.isPending {
                Section(L("Each part by itself")) { RoutesView(connection: connection) }
                Section(L("Nostr relays")) { RelaysView() }
            }
            Section {
                Hint(L("GlauxMail: exchange invitations to connect over I2P or directly."))
                Button(L("GlauxMail settings")) { session.sheet = .mail(nil) }
            } header: { Text(verbatim: "GlauxMail") }
            Section(L("Own nodes")) { NodesView() }
            Section(L("State")) {
                LabeledContent(L("Grin network"), value: Say.mark(session.home) + (Say.markDetail(session.home).isEmpty ? "" : " · " + Say.markDetail(session.home)))
                LabeledContent(L("Your address"), value: receiving(session.receiving.address))
                LabeledContent(L("Messages"), value: receiving(session.receiving.messages))
                troubles
                Button(L("Problems") + (session.troubles.active > 0 ? " · " + String(session.troubles.active) : "")) { session.sheet = .troubles }
                Button(L("Grin peers")) { session.sheet = .peers }
                Button(L("Point of the chain")) { session.sheet = .points }
            }
            Section(L("Search for old money")) {
                Hint(L("Looks through the chain for coins of these words that this wallet does not know yet."))
                WorkButton(L("Try again"), prominent: false) {
                    do {
                        try await session.wallet.searchOldMoney()
                        error = ""
                    } catch { self.error = Say.error(error) }
                    session.refresh()
                }
            }
        }
        .themedForm()
    }

    private func button(_ title: String, _ route: Wallet.Route) -> some View {
        Button(title) {
            // going over Tor more than before needs no second word
            if route == .everythingOverTor { Task { error = await session.choose(route) ?? "" } } else { asking = route }
        }
    }

    private func receiving(_ state: Receiving.State) -> String {
        switch state {
        case .ready: return L("Ready")
        case .connecting: return L("connecting")
        case .failed: return L("not connected")
        case .withoutTor: return L("without Tor")
        case .notChosen: return L("Not chosen yet")
        case .unknown: return L("not known yet")
        }
    }

    /// Only what really stopped, by its name, with the process's own words for
    /// a report. A choice of the owner is not listed.
    @ViewBuilder private var troubles: some View {
        if session.chain.configured, session.chain.phase == "down" { trouble(L("The program that checks the chain stopped. The wallet starts it again."), session.chain) }
        if !session.chain.configured, session.connection != nil { Hint(L("The network check is missing")) }
        if session.transport.configured, session.transport.phase == "down" { trouble(L("Message delivery stopped"), session.transport) }
        if session.receiving.address == .failed { trouble(L("Tor is not working"), session.onion) }
    }

    @ViewBuilder private func trouble(_ words: String, _ part: Part) -> some View {
        Text(words).fixedSize(horizontal: false, vertical: true)
        if !part.problem.isEmpty { Text(part.problem).font(.caption).foregroundStyle(Paint.muted).textSelection(.enabled) }
    }
}

/// What the wallet rests on, in four lines. Off by choice is not a fault.
struct FourStates: View {
    @Environment(Session.self) private var session

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Line(L("Grin network"), session.home.good || session.home.calm ? L("checked") : Say.mark(session.home))
            Line(L("Your address"), address)
            Line(L("Messages"), messages)
            Line(L("Privacy"), privacy)
        }
        .padding(14)
        .carded(radius: 12)
    }

    private var address: String {
        switch session.receiving.address {
        case .ready: return L("reachable")
        case .connecting, .failed: return L("not reachable yet")
        case .withoutTor: return L("off")
        case .notChosen: return L("Not chosen yet")
        case .unknown: return L("not known yet")
        }
    }

    private var messages: String {
        switch session.receiving.messages {
        case .ready: return L("working")
        case .connecting: return L("connecting")
        case .failed: return L("not working")
        case .withoutTor: return L("off")
        case .notChosen: return L("Not chosen yet")
        case .unknown: return session.npub == nil ? L("off") : L("not known yet")
        }
    }

    private var privacy: String {
        guard let connection = session.connection, !connection.isPending else { return L("Not chosen yet") }
        if connection.isDirect || session.torOff { return L("without Tor") }
        if session.receiving.address == .failed { return L("Tor is not working") }
        if session.receiving.address != .ready { return L("Tor is connecting") }
        if connection.nostrDirect || !connection.syncOverTor { return L("some connections are direct") }
        // a straight channel to a contact can go outside Tor
        return connection.profile == 1 && !session.contacts.contains(where: \.isGlaux) ? L("everything through Tor") : L("through Tor")
    }
}
