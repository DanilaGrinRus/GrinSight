import GrinSightKit
import SwiftUI

/// Which part goes over Tor and which past it. Either is a good answer: going
/// directly is said once, with what it shows to others, and never as a fault.
struct RoutesView: View {
    @Environment(Session.self) private var session
    let connection: Connection
    @State private var board: Bool?
    @State private var exchange: Bool?
    @State private var asking: Change?
    @State private var working = false
    @State private var error = ""

    enum Change: Equatable {
        case blocks(overTor: Bool)
        case messages(direct: Bool)
        case service(Service, ServiceRoute)

        /// Something will see the address of this computer that did not before.
        var isDirect: Bool {
            switch self {
            case .blocks(let overTor): return !overTor
            case .messages(let direct): return direct
            case .service(_, let route): return route == .direct
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !connection.isDirect {
                picker(L("Blocks"), connection.syncOverTor ? .tor : .direct, [.tor, .direct]) { .blocks(overTor: $0 == .tor) }
                picker(L("Messages"), connection.nostrDirect ? .direct : .tor, [.tor, .direct]) { .messages(direct: $0 == .direct) }
            }
            if let board { picker(L("Board"), board ? connection.route(.board) : .off, options) { .service(.board, $0) } }
            if let exchange { picker("OrkoSwap", exchange ? connection.route(.exchange) : .off, options) { .service(.exchange, $0) } }
            if let asking {
                Hint(asking == .messages(direct: true) || asking == .blocks(overTor: false)
                    ? L("Direct connections reveal your IP to the selected nodes or relays.") : Say.serviceSees)
                Row {
                    WorkButton(L("Confirm the choice")) { await change(asking) }
                    Button(L("Back")) { self.asking = nil }
                }
            }
            ErrorLine(text: error)
        }
        .disabled(working)
        .task(id: connection.revision) { await read() }
    }

    /// Without Tor there is no Tor to choose for one service.
    private var options: [ServiceRoute] { connection.isDirect ? [.off, .direct] : [.off, .tor, .direct] }

    private func picker(_ name: String, _ now: ServiceRoute, _ options: [ServiceRoute], _ change: @escaping (ServiceRoute) -> Change) -> some View {
        Picker(name, selection: Binding(get: { now }, set: { chosen in
            guard chosen != now else { return }
            let wanted = change(chosen)
            if wanted.isDirect { asking = wanted } else { Task { await self.change(wanted) } }
        })) {
            ForEach(options, id: \.self) { route in Text(title(route)).tag(route) }
        }
    }

    private func title(_ route: ServiceRoute) -> String {
        switch route {
        case .off: return L("Off")
        case .tor: return L("through Tor")
        case .direct: return L("Directly")
        }
    }

    private func read() async {
        if let read = try? await session.wallet.board() { board = read.available ? read.enabled : nil }
        if let read = try? await session.wallet.exchange(market: "", query: nil, now: Date()) { exchange = read.available ? read.enabled : nil }
    }

    private func change(_ change: Change) async {
        guard !working else { return }
        working = true
        error = ""
        defer {
            working = false
            asking = nil
        }
        do {
            let wallet = session.wallet
            switch change {
            case .blocks(let overTor): session.changed(try await wallet.chooseBlocks(overTor: overTor, from: connection))
            case .messages(let direct): session.changed(try await wallet.chooseMessages(direct: direct, from: connection))
            case .service(let service, let route): session.changed(try await wallet.choose(service, route, from: connection))
            }
        } catch let error as HostError where error.name == "connection_changed" {
            self.error = L("The connection was changed elsewhere. Look at it and choose again.")
        } catch { self.error = Say.error(error) }
        session.refresh()
        await read()
    }
}

/// Each relay of the owner: switched off for a while, and how fast it answers.
private struct RelayRows: View {
    @Environment(Session.self) private var session
    let relays: Relays
    let turn: @MainActor (String, Bool) async -> Void
    @State private var times: [String: UInt64?] = [:]
    @State private var measuring = false
    @State private var note = ""

    private var all: [String] {
        var urls: [String] = []
        for url in relays.payments + relays.chats + relays.off.map(\.url) where !urls.contains(url) { urls.append(url) }
        return urls
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(all, id: \.self) { url in
                let off = relays.off.first { $0.url == url }
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(url).lineLimit(1).truncationMode(.middle)
                        Hint(roles(url, off) + time(url))
                    }
                    Spacer()
                    WorkButton(off == nil ? L("Switch off") : L("Switch on"), prominent: false) { await turn(url, off != nil) }
                }
            }
            Row {
                Button(measuring ? L("Checking…") : L("Check the relays")) { measure() }.disabled(measuring || session.tor.isRunning)
                if measuring { Button(L("Cancel")) { Measure.stop() } }
            }
            if !note.isEmpty { Hint(note) }
        }
        .onDisappear { if measuring { Measure.stop() } }
    }

    private func roles(_ url: String, _ off: Relays.Off?) -> String {
        if off != nil { return L("Off") }
        return [relays.payments.contains(url) ? L("Payments") : nil, relays.chats.contains(url) ? L("Messages") : nil].compactMap { $0 }.joined(separator: " · ")
    }

    private func time(_ url: String) -> String {
        guard let answer = times[Self.plain(url)] else { return "" }
        return " · " + (answer.map { L("{} ms", String($0)) } ?? L("no answer"))
    }

    private static func plain(_ url: String) -> String { url.hasSuffix("/") ? String(url.dropLast()) : url }

    private func measure() {
        guard let connection = session.connection else { return }
        times = [:]
        note = ""
        do { try Measure.start(session.place, connection: connection, network: session.network, line: nil) } catch {
            note = L("Wait for Nostr to connect.")
            return
        }
        measuring = true
        Task {
            while case .running = Measure.state(), !session.ended { try? await Task.sleep(for: .milliseconds(500)) }
            // the answer is of the route that was asked, and of no other
            if case .relays(let rows) = Measure.state(), session.connection?.revision == connection.revision {
                for row in rows ?? [] { times[Self.plain(row.url)] = .some(row.milliseconds) }
                note = rows?.isEmpty == false ? L("WSS handshake time") : L("Relay check failed.")
            }
            measuring = false
        }
    }
}

/// The servers of messages, and whether messages go at all.
struct RelaysView: View {
    @Environment(Session.self) private var session
    @State private var relays: Relays?
    @State private var payments = ""
    @State private var chats = ""
    @State private var error = ""
    @State private var note = ""
    @State private var asking = false

    private var on: Bool { session.settings["nostr"] != "off" }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Row {
                Text(on ? L("Messages are on") : L("Messages are off"))
                Gap()
                if on { Button(L("Switch off")) { asking = true } } else { WorkButton(L("Switch on"), prominent: false) { await turn(on: true) } }
            }
            if asking {
                Hint(L("Switch Nostr off? This pauses Nostr messages and payments to saved contacts."))
                Row {
                    WorkButton(L("Switch off")) {
                        await turn(on: false)
                        asking = false
                    }
                    Button(L("Cancel")) { asking = false }
                }
            }
            if let relays {
                if relays.unreadable { Hint(L("Relay settings could not be read. Check the address and save again.")) }
                field(L("Payment relays"), L("Put a relay you share with your contact first. Enter up to five wss:// addresses, separated by commas. Leave blank for the default."), $payments)
                field(L("Chat relays"), L("For messages, use a relay you share with your contacts. Enter up to five wss:// addresses, separated by commas. Leave blank for the default."), $chats)
                if session.connection.map({ $0.isDirect || $0.nostrDirect }) == true { Hint(L("Direct connections show your IP to the relay.")) }
                WorkButton(L("Save")) { await save(relays) }
                if on { RelayRows(relays: relays) { url, state in await turn(relays, url, state) } }
            }
            if !note.isEmpty { Hint(note) }
            ErrorLine(text: error)
        }
        .onAppear(perform: read)
    }

    private func field(_ name: String, _ help: String, _ text: Binding<String>) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(name)
            TextField(text: text, prompt: Text(verbatim: "wss://"), axis: .vertical) { Text(name) }.labelsHidden().lineLimit(1...5).textFieldStyle(.roundedBorder).plainField()
            Hint(help)
        }
    }

    private func read() {
        do { show(try session.place.relays()) } catch { self.error = Say.relays(error) }
    }

    private func show(_ read: Relays) {
        relays = read
        payments = read.payments.joined(separator: ", ")
        chats = read.chats.joined(separator: ", ")
    }

    private func save(_ old: Relays) async {
        error = ""
        note = ""
        do {
            let saved = try session.place.save(old, payments: payments, chats: chats)
            show(saved)
            if on { try await session.wallet.apply(messages: true, saved) }
            note = L("Saved")
        } catch { self.error = Say.relays(error) }
        session.refresh()
    }

    private func turn(_ relays: Relays, _ url: String, _ state: Bool) async {
        error = ""
        note = ""
        do {
            let saved = try session.place.turn(url, on: state, in: relays)
            show(saved)
            try await session.wallet.apply(messages: true, saved)
        } catch { self.error = Say.relays(error) }
        session.refresh()
    }

    /// The choice is on disk first: the wallet process follows it.
    private func turn(on: Bool) async {
        error = ""
        note = ""
        session.save("nostr", on ? "on" : "off")
        guard self.on == on else { return }
        do { try await session.wallet.apply(messages: on, try session.place.relays()) } catch { self.error = Say.relays(error) }
        session.refresh()
    }
}

/// The owner's own nodes. They are asked first and get transactions first, and
/// never count as an independent voice.
struct NodesView: View {
    @Environment(Session.self) private var session
    @State private var text = ""
    @State private var error = ""
    @State private var note = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Hint(L("Your own public nodes: one https:// address a line, up to 4. They are asked like the listed ones and get your transactions first, but they never count as an independent voice."))
            TextField(text: $text, prompt: Text(verbatim: "https://node.example.org:3413"), axis: .vertical) { Text(L("Own nodes")) }.labelsHidden().lineLimit(2...4).textFieldStyle(.roundedBorder).plainField()
            Button(L("Save")) {
                do {
                    text = try session.place.save(nodes: text, profile: session.profile)
                    note = L("Saved. It takes effect at the next unlock.")
                    error = ""
                } catch {
                    note = ""
                    self.error = Say.relays(error)
                }
            }
            if !note.isEmpty { Hint(note) }
            ErrorLine(text: error)
        }
        .onAppear { do { text = try session.place.nodes() } catch { self.error = Say.relays(error) } }
    }
}

extension Say {
    static var serviceSees: String {
        Platform.isPhone ? L("The service will see the address of this phone.")
            : L("The service will see the address of this computer.")
    }

    static func relays(_ error: any Error) -> String {
        if let error = error as? HostError, case .refused = error { return L("Nostr settings could not be applied. Try again.") }
        guard let error = error as? RuleError else { return Say.error(error) }
        switch error.code {
        case "relay": return L("Check the relay addresses.")
        case "changed": return L("Nostr settings changed in another window. Reopen the editor and try again.")
        case "last_relay": return L("Assign each enabled relay a role. Keep at least one relay per role.")
        case "relays_full": return L("Up to five relays per role.")
        case "relays_not_applied": return L("Nostr settings could not be applied. Try again.")
        case "too_many_nodes": return L("At most 4 nodes")
        case "node": return L("Each line is one address starting with https://")
        case "nodes_unreadable": return L("The file with your nodes could not be read.")
        case "not_written": return L("The file could not be written")
        default: return Say.error(error)
        }
    }
}
