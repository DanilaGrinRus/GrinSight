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
                option(L("Tor for payments"), L("Payments to your address come over Tor. Blocks and messages are loaded directly: nodes and relays see the address of this computer, not whom you pay.") + " " + Say.servicesToo, prominent: true) {
                    await session.choose(.torForPayments)
                }
                option(L("everything through Tor"), L("Blocks, messages and payments go over Tor. The wallet first checks which way gets through; until then nothing is loaded."), prominent: false) {
                    await session.prove(everything: true)
                }
                option(L("Work without Tor"), L("The fastest way. Nodes, relays and services see the address of this computer. Payments go by contact or by text.") + " " + Say.servicesToo, prominent: false) {
                    await session.choose(.direct)
                }
                option(L("Stay offline for now"), L("The wallet opens and shows what it knows. Nothing is loaded and nothing is sent."), prominent: false) {
                    await session.choose(.offline)
                }
                DisclosureGroup(L("By hand")) { WaysView().padding(.top, 8) }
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
            Spacer()
            WorkButton(L("Choose"), prominent: prominent) { error = await choose() ?? "" }
        }
    }
}

extension Say {
    static var servicesToo: String { L("The board and the exchange, if they are on, will connect directly too and see your IP. You can turn each off under Connection.") }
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

/// Tor in one small mark under the state of the wallet. A press opens how Tor is
/// reached now and what goes through it; the choices are on the page of the connection.
struct TorMark: View {
    @Environment(Session.self) private var session
    @State private var isOpen = false

    private enum Tone { case off, coming, works, fails }

    private var tone: Tone {
        guard let connection = session.connection, !connection.isPending, !connection.isDirect, !session.torOff else { return .off }
        switch session.receiving.address {
        case .ready: return .works
        case .failed: return .fails
        case .connecting, .unknown: return .coming
        case .withoutTor, .notChosen: return .off
        }
    }

    private var ink: Paint {
        switch tone {
        case .off, .coming: return Paint.muted
        case .works: return Paint.ok
        case .fails: return Paint.warn
        }
    }

    private var words: String {
        switch tone {
        case .off: return session.connection?.isPending == false ? L("off") : L("Not chosen yet")
        case .coming: return L("connecting")
        case .works: return L("working")
        case .fails: return L("not connected")
        }
    }

    private var said: String { "Tor · " + words }

    var body: some View {
        Button { isOpen.toggle() } label: {
            HStack(spacing: 6) {
                Image(systemName: tone == .coming || tone == .off ? "circle" : "circle.fill").font(.system(size: 8)).foregroundStyle(ink)
                Text(verbatim: "Tor").foregroundStyle(tone == .off ? Paint.muted : Paint.text)
            }
            .font(.callout)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(said)
        .accessibilityLabel(said)
        .popover(isPresented: $isOpen, arrowEdge: .bottom) { card }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "circle.fill").font(.system(size: 8)).foregroundStyle(ink).accessibilityHidden(true)
                Text(said).font(.headline)
            }
            if let connection = session.connection, !connection.isPending {
                if tone != .off {
                    Line(L("The way to Tor"), Say.way(connection))
                    Line(L("Your address"), tone == .works ? L("reachable") : tone == .coming ? L("connecting") : L("not reachable yet"))
                }
                Line(L("Messages"), tone == .off || connection.nostrDirect ? L("directly") : L("via Tor"))
                Line(L("Blocks"), tone != .off && connection.syncOverTor ? L("via Tor") : L("directly"))
            }
            HStack {
                if tone != .off, !session.tor.options.ways.isEmpty {
                    Button(L("Check")) { leave(); session.tor.check(setup: false) }.disabled(session.tor.isRunning)
                }
                Button(L("Connection")) { leave() }
            }
        }
        .padding(16)
        .frame(minWidth: 300)
    }

    /// The check and the choices are shown on the page of the connection.
    private func leave() {
        isOpen = false
        session.page = .connection
    }
}
