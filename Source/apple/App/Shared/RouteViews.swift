import GrinSightKit
import SwiftUI

/// The services of the wallet, one in a line: what it is, how it does, how it
/// has done lately, and the way it goes, which is changed right here. Either way
/// is a good answer: what a direct one shows to others is said once, before it.
struct ServiceLines: View {
    @Environment(Session.self) private var session
    @Environment(\.palette) private var palette
    /// The small window of the mark of Tor.
    var brief = false
    var period: UInt64? = 900
    /// Where a line leads; `nil`: to a window of the service, which is open by then.
    let open: @MainActor (CenterPage?) -> Void
    @State private var quality: Center.Quality?
    @State private var asking: Change?
    @State private var working = false
    @State private var error = ""

    private enum Way: Hashable {
        case off, tor, direct, i2p, both

        @MainActor var title: String {
            switch self {
            case .off: return L("Off")
            case .tor: return "Tor"
            case .direct: return L("Direct")
            case .i2p: return "I2P"
            case .both: return "I2P + IP"
            }
        }
    }

    private enum Change: Equatable {
        case route(Wallet.Route)
        case blocks(overTor: Bool)
        /// `nil`: switched off.
        case messages(direct: Bool?)
        case mail(on: Bool)
        case service(Service, ServiceRoute)
    }

    private struct Row {
        let name: String
        var track = ""
        let symbol: String
        let note: String
        let says: String
        let state: Center.State
        let ways: [Way]
        let way: Way?
        let choose: @MainActor (Way) -> Change?
        let open: @MainActor () -> Void
    }

    private var connection: Connection? { session.connection.flatMap { $0.isPending ? nil : $0 } }
    private var usesTor: Bool { connection?.isDirect == false && !session.torOff }

    var body: some View {
        VStack(alignment: .leading, spacing: brief ? 6 : 12) {
            if !brief {
                Text(seenBy.isEmpty ? L("Nobody sees your IP address.") : L("Your IP address is seen by: {}", seenBy.joined(separator: ", ")))
                    .fixedSize(horizontal: false, vertical: true)
                presets
            }
            if let asking { question(asking) }
            ErrorLine(text: error)
            VStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.element.name) { index, row in
                    line(row)
                    if index < rows.count - 1 { Divider() }
                }
            }
        }
        .disabled(working)
        .task(id: period) {
            while !brief, !Task.isCancelled {
                quality = Center.quality(seconds: period, clock: Session.clock)
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
    }

    /// One press for all the ways at once.
    private var presets: some View {
        HStack(spacing: 8) {
            preset(L("Everything through Tor"), .everythingOverTor, usesTor && connection?.profile == 1)
            preset(L("Tor for payments only"), .torForPayments, usesTor && connection?.profile == 2)
            preset(L("Without Tor"), .direct, connection?.isDirect == true)
        }
    }

    private func preset(_ title: String, _ route: Wallet.Route, _ chosen: Bool) -> some View {
        Button { if !chosen { want(.route(route)) } } label: {
            Text(title).fontWeight(chosen ? .bold : .medium).multilineTextAlignment(.center).frame(maxWidth: .infinity).padding(.vertical, 8).padding(.horizontal, 6)
                .background(chosen ? Paint.accent.opacity(0.2) : Paint.accent.opacity(0), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(chosen ? Paint.accent.opacity(1) : Paint.line.opacity(1)))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(chosen ? .isSelected : [])
    }

    // ----- the lines

    private func line(_ row: Row) -> some View {
        let told = brief ? nil : quality?.rows.first { $0.name == row.track }
        let breaks = told.map { row.way == .off ? "" : $0.breaks == 0 ? L("No breaks") : L("Breaks: {}", String($0.breaks)) } ?? ""
        return HStack(spacing: 12) {
            Button(action: row.open) {
                HStack(spacing: 12) {
                    HiveMark(symbol: row.symbol, state: row.way == .off ? .off : row.state, across: brief ? 32 : 42)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(row.name).fontWeight(.semibold)
                        if !brief { Text(row.note).font(.callout).foregroundStyle(Paint.muted).lineLimit(1).truncationMode(.middle) }
                    }
                    .frame(width: brief ? 140 : 190, alignment: .leading)
                    VStack(alignment: .leading, spacing: 5) {
                        if let told { QualityComb(cells: told.cells) }
                        Text(breaks.isEmpty ? row.says : row.says + " · " + breaks).font(.callout).foregroundStyle(row.state.ink).lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(row.name + ": " + (breaks.isEmpty ? row.says : row.says + ", " + breaks))
            // as wide in every line, so that the lines of quality stand in one column
            HStack(spacing: 0) { ForEach(row.ways, id: \.self) { chip($0, row) } }
                .background(Paint.card, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Paint.line))
                .frame(minWidth: 184, alignment: .leading)
        }
        .padding(.vertical, brief ? 6 : 10)
    }

    private func chip(_ way: Way, _ row: Row) -> some View {
        let chosen = way == row.way
        return Button { if !chosen, let change = row.choose(way) { want(change) } } label: {
            Text(way.title).font(.callout.weight(chosen ? .bold : .medium)).foregroundStyle(chosen ? palette.onFill : palette.muted)
                .padding(.horizontal, 9).frame(minWidth: 44, minHeight: 28)
                .background(chosen ? palette.fill : .clear, in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        // without Tor there is no Tor to choose for one service
        .disabled(connection == nil && row.track != "Tor" || way == .tor && row.track != "Tor" && !usesTor)
        .accessibilityLabel(row.name + " · " + way.title)
        .accessibilityAddTraits(chosen ? .isSelected : [])
    }

    private var rows: [Row] {
        let center = session.center
        var rows = [
            Row(name: L("Address payments"), track: "Tor", symbol: "wallet.bifold", note: L("Your grin1 address"),
                says: center.address == .ready ? (center.wordsFirst ? L("First write down your words") : L("Listening")) : Say.state(center.address),
                state: center.wordsFirst && center.address == .ready ? .unknown : center.address, ways: [.tor, .off], way: connection == nil ? nil : usesTor ? .tor : .off,
                choose: { .route($0 == .tor ? .torForPayments : .direct) }, open: { open(.tor) }),
            Row(name: "GlauxMail", track: "GlauxMail", symbol: "paperplane", note: L("The main way to contacts"), says: Say.state(center.mail), state: center.mail,
                ways: [.i2p, center.mailRoute == .auto ? .both : .direct, .off], way: mailWay,
                choose: { way in
                    // nothing of I2P shows the address; what does is asked about in its own window
                    if way == .direct || way == .both || center.mail == .paused { showMail(); return nil }
                    return .mail(on: way == .i2p)
                }, open: showMail),
            Row(name: "Nostr", track: "Nostr", symbol: "dot.radiowaves.left.and.right", note: L("The spare way to contacts"), says: Say.state(center.relays), state: center.relays,
                ways: [.tor, .direct, .off], way: messagesWay, choose: { .messages(direct: $0 == .off ? nil : $0 == .direct) }, open: { open(.relays) }),
            Row(name: L("Blocks"), track: "Grin", symbol: "cube", note: L("Grin nodes"),
                says: center.grin == .ready ? center.checked.map { L("Checked block") + " " + spaced($0) } ?? L("Checked") : center.grin == .failed ? L("Out of date") : center.grin == .unknown ? L("No data") : L("Checking…"),
                state: center.grin, ways: [.tor, .direct], way: blocksWay, choose: { .blocks(overTor: $0 == .tor) }, open: { open(.network) }),
        ]
        if let state = center.board { rows.append(market(L("Board"), "Board", "doc.text", L("Listings and people"), state, .board, .board)) }
        if let state = center.exchange { rows.append(market("OrkoSwap", "OrkoSwap", "arrow.left.arrow.right", L("Exchange"), state, .exchange, .exchange)) }
        return rows
    }

    private func market(_ name: String, _ track: String, _ symbol: String, _ note: String, _ state: Center.State, _ service: Service, _ page: Page) -> Row {
        Row(name: name, track: track, symbol: symbol, note: note, says: Say.state(state), state: state, ways: [.tor, .direct, .off], way: way(service, state),
            choose: { .service(service, $0 == .tor ? .tor : $0 == .direct ? .direct : .off) }, open: {
                open(nil)
                session.page = page
            })
    }

    private func showMail() {
        open(nil)
        session.sheet = .mail(nil)
    }

    private var mailWay: Way {
        let center = session.center
        if center.mail == .off || center.mail == .unknown || center.mail == .paused { return .off }
        return center.mailRoute == .i2p ? .i2p : center.mailRoute == .auto ? .both : .direct
    }

    private var messagesWay: Way? {
        guard let connection else { return nil }
        return session.settings["nostr"] == "off" ? .off : connection.isDirect || connection.nostrDirect ? .direct : .tor
    }

    private var blocksWay: Way? { connection.map { !$0.isDirect && $0.syncOverTor ? .tor : .direct } }

    private func way(_ service: Service, _ state: Center.State) -> Way? {
        guard let connection, state != .off else { return connection == nil ? nil : .off }
        return connection.isDirect || connection.route(service) == .direct ? .direct : .tor
    }

    /// Who learns the address of this computer, by name.
    private var seenBy: [String] {
        let center = session.center
        return [(blocksWay == .direct, L("Grin nodes")), (messagesWay == .direct, L("Nostr relays")), (mailWay == .direct || mailWay == .both, "GlauxMail"),
                (center.board.map { way(.board, $0) == .direct } ?? false, L("Board")), (center.exchange.map { way(.exchange, $0) == .direct } ?? false, "OrkoSwap")]
            .filter { $0.0 }.map { $0.1 }
    }

    // ----- a change

    /// What others will see that they did not, or what stops, is asked about first.
    private func words(_ change: Change) -> String? {
        switch change {
        case .route(.direct):
            return L("Nodes, relays and services will see the address of this computer. Payments to your address over Tor will not arrive.") + " " + Say.servicesToo
        case .route(.torForPayments):
            return L("Nodes and relays will see the address of this computer. Payments to addresses still go over Tor.") + " " + Say.servicesToo
        case .blocks(overTor: false), .messages(direct: .some(true)): return L("Direct connections reveal your IP to the selected nodes or relays.")
        case .messages(direct: nil): return L("Switch Nostr off? This pauses Nostr messages and payments to saved contacts.")
        case .service(_, .direct): return L("The service will see the address of this computer.")
        default: return nil
        }
    }

    private func want(_ change: Change) {
        error = ""
        if words(change) != nil { asking = change } else { Task { await make(change) } }
    }

    private func question(_ change: Change) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Hint(words(change) ?? "")
            HStack {
                WorkButton(L("Confirm the choice")) { await make(change) }
                Button(L("Back")) { asking = nil }
            }
        }
        .panelled()
    }

    private func make(_ change: Change) async {
        guard !working else { return }
        working = true
        defer {
            working = false
            asking = nil
        }
        do { error = try await carry(change) ?? "" } catch let error as HostError where error.name == "connection_changed" {
            self.error = L("The connection was changed elsewhere. Look at it and choose again.")
        } catch { self.error = Say.error(error) }
        session.refresh()
    }

    /// Gives the words of a refusal.
    private func carry(_ change: Change) async throws -> String? {
        let wallet = session.wallet
        switch change {
        case .route(.everythingOverTor) where connection == nil: return await session.prove(everything: true)
        case .route(.everythingOverTor) where !usesTor:
            // Tor first, then the rest of it
            if let refusal = await session.choose(.torForPayments) { return refusal }
            return await session.choose(.everythingOverTor)
        case .route(let route): return await session.choose(route)
        case .mail(let on):
            let mail = try await wallet.mail()
            // stopping keeps the route it had
            _ = try await wallet.configureMail(on, route: on ? .i2p : mail.route, listen: on ? "" : mail.listen, advertise: on ? "" : mail.advertise, besideTor: false)
        case .messages(let direct):
            guard let direct else { return await session.turnMessages(on: false) }
            // the way first: what starts must not go another one for a moment
            if let connection, !connection.isDirect, connection.nostrDirect != direct { session.changed(try await wallet.chooseMessages(direct: direct, from: connection)) }
            if session.settings["nostr"] == "off" { return await session.turnMessages(on: true) }
        case .blocks(let overTor):
            guard let connection else { return nil }
            session.changed(try await wallet.chooseBlocks(overTor: overTor, from: connection))
        case .service(let service, let route):
            guard let connection else { return nil }
            session.changed(try await wallet.choose(service, route, from: connection))
        }
        return nil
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
            HStack {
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
            HStack {
                Text(on ? L("Messages are on") : L("Messages are off"))
                Spacer()
                if on { Button(L("Switch off")) { asking = true } } else { WorkButton(L("Switch on"), prominent: false) { await turn(on: true) } }
            }
            if asking {
                Hint(L("Switch Nostr off? This pauses Nostr messages and payments to saved contacts."))
                HStack {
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
            TextField(text: text, prompt: Text(verbatim: "wss://"), axis: .vertical) { Text(name) }.labelsHidden().lineLimit(1...5).textFieldStyle(.themed).autocorrectionDisabled()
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

    private func turn(on: Bool) async {
        note = ""
        error = await session.turnMessages(on: on)
    }
}

extension Session {
    /// Whether a payment that starts here, or a request for one, may go to this
    /// contact. An answer to one that came does not ask.
    func pays(_ contact: Contact) -> Bool { !contact.isGlaux || mailPays }

    /// The owner lets payments go through GlauxMail.
    var mailPays: Bool { settings["mail-payments"] != "off" }

    /// The choice is on disk first: the wallet process follows it. Gives the
    /// words of a refusal.
    func turnMessages(on: Bool) async -> String {
        save("nostr", on ? "on" : "off")
        guard (settings["nostr"] != "off") == on else { return "" }
        defer { refresh() }
        do { try await wallet.apply(messages: on, try place.relays()) } catch { return Say.relays(error) }
        return ""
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
            TextField(text: $text, prompt: Text(verbatim: "https://node.example.org:3413"), axis: .vertical) { Text(L("Own nodes")) }.labelsHidden().lineLimit(2...4).textFieldStyle(.themed).autocorrectionDisabled()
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
