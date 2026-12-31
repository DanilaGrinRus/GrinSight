import GrinSightKit
import Observation
import SwiftUI

/// The check of the connection for one open wallet: it follows the job in the
/// background and gives the wallet a route that answered twice. The wallet
/// process decides whether it takes it.
@MainActor
@Observable
final class TorSetup {
    private(set) var state = TorCheck.State.none
    private(set) var applying = false
    /// The first setup is being checked, or a route chosen a moment ago.
    private(set) var isSetup = false
    /// The owner has answered that no way through Tor was found. Asked anew
    /// only after Tor has worked.
    private(set) var asked = false
    /// What happened with the route found; empty for nothing.
    private(set) var error = ""
    var options = TorCheck.Options()

    /// The wallet without a route looks for one by itself, until the owner
    /// stops it or chooses to stay offline. It outlives the program.
    private(set) var looking = false

    /// The choice of a way and bridges of one's own are shown only when asked for.
    var byHand = false

    @ObservationIgnored private var reserved = false
    @ObservationIgnored private weak var session: Session?
    @ObservationIgnored private var loop: Task<Void, Never>?
    @ObservationIgnored private var lookedAt: ContinuousClock.Instant?
    @ObservationIgnored private var lostSince: ContinuousClock.Instant?
    @ObservationIgnored private var notBefore: ContinuousClock.Instant?
    @ObservationIgnored private var failures = 0

    init(_ session: Session) {
        self.session = session
        options.blocked = session.settings["tor_blocked"] == "on"
        options.download = session.settings["bridge_download"] != "off"
        looking = session.personal["tor-looking"] == "on"
    }

    /// This device has no network at all, or its clock is wrong: Tor is not to blame.
    var offline: Bool { state == .failed("offline") }
    var wrongClock: Bool { state == .failed("clock") }

    /// No way opened and the owner was not asked yet.
    var asks: Bool {
        if case .failed("no_reply") = state { return !asked && !isRunning }
        return false
    }

    /// Every round of an open wallet. A wallet without a route tries again,
    /// and one whose Tor has been silent for minutes tries the other ways.
    /// Only through Tor: a direct connection is the owner's own choice.
    func look() {
        guard let session, !session.ended, let connection = session.connection else { return }
        let now = ContinuousClock.now
        // a computer that slept saw nothing: the time is counted anew
        if let lookedAt, now - lookedAt > .seconds(60) { lostSince = nil }
        lookedAt = now
        guard !isRunning else { return }
        let rested = notBefore.map { now >= $0 } ?? true
        if connection.isPending {
            guard looking, rested, !options.ways.isEmpty else { return }
            notBefore = now + .seconds(60)
            Task { await again() }
            return
        }
        keep(looking: false)
        // bridges of the owner's own stay
        guard !connection.isDirect, connection.way != TorWay.own.rawValue else { return worked() }
        switch session.receiving.address {
        case .ready:
            if !reserved {
                reserved = true
                TorCheck.reserve(session.place, connection: connection, network: session.network)
            }
            return worked()
        case .connecting, .failed: break
        // one answer that did not come says nothing about Tor
        default: return
        }
        let since = lostSince ?? now
        lostSince = since
        guard now - since >= .seconds(5 * 60), rested, !options.ways.isEmpty else { return }
        notBefore = now + .seconds(60)
        check(setup: false, recover: true)
    }

    /// Tor answers, or is not asked: what was said of it before is over.
    private func worked() {
        lostSince = nil
        notBefore = nil
        failures = 0
        asked = false
        if case .failed = state { state = .none }
    }

    /// The next search waits longer each time. No network and a wrong clock
    /// are over at any moment, and to look costs nothing then.
    private func rest() {
        if offline || wrongClock {
            notBefore = .now + .seconds(60)
        } else {
            let pause = 900 << min(failures, 3)
            notBefore = ContinuousClock.now + .seconds(pause)
            failures += 1
        }
    }

    private func keep(looking on: Bool) {
        guard looking != on else { return }
        looking = on
        session?.remember(torLooking: on)
    }

    /// Something to say on the main page of a wallet that has a route.
    var speaks: Bool { offline || wrongClock || asks }

    func keepLooking() async {
        asked = true
        await again()
    }

    func again() async {
        guard let session, let connection = session.connection else { return }
        guard connection.isPending else { return check(setup: false) }
        keep(looking: true)
        do {
            session.changed(try await session.wallet.repeatCheck(from: connection))
            error = ""
            check(setup: true)
        } catch {
            self.error = Say.error(error)
            rest()
        }
    }

    var isRunning: Bool {
        if case .running = state { return true }
        return applying
    }

    var startsPlain: Bool { session.map { TorCheck.startsPlain(options, profile: $0.profile) } ?? false }

    /// `choice`: only this way; otherwise the ticked ones in turn.
    /// `recover`: nobody asked for it, Tor has been silent for minutes.
    func check(setup: Bool, choice: TorCheck.Choice? = nil, recover: Bool = false) {
        guard let session, let connection = session.connection, !applying else { return }
        loop?.cancel()
        error = ""
        isSetup = setup
        if connection.isPending { keep(looking: true) }
        do {
            try TorCheck.start(session.place, profile: session.profile, connection: connection, network: session.network, options: options,
                               choice: choice, torUp: session.receiving.address == .ready, recover: recover)
        } catch {
            state = .failed((error as? RuleError)?.code ?? "internal")
            rest()
            Task { await self.revokeTemporarySync() }
            return
        }
        state = TorCheck.state()
        loop = Task { [weak self] in await self?.follow() }
    }

    private func follow() async {
        var renewed = ContinuousClock.now
        while !Task.isCancelled {
            state = TorCheck.state()
            switch state {
            case .running:
                if let session, let connection = session.connection, connection.isPending, connection.temporarySync, ContinuousClock.now - renewed >= .seconds(30) {
                    renewed = ContinuousClock.now
                    await session.wallet.renewTemporarySync(connection)
                }
            case .found(let found):
                if found.apply == .now { await apply(found) }
                return
            case .failed:
                rest()
                await revokeTemporarySync()
                return
            case .none: return
            }
            do { try await Task.sleep(for: .milliseconds(500)) } catch { return }
        }
    }

    func apply(_ found: TorCheck.Found) async {
        guard let session, !session.ended, !applying else { return }
        applying = true
        defer { applying = false }
        do {
            session.changed(try await session.wallet.apply(found, profile: session.profile))
            worked()
            error = ""
        } catch {
            self.error = L("Could not confirm the saved route. Check the active settings.")
            session.refresh()
            await revokeTemporarySync()
        }
    }

    /// Direct loading of blocks was agreed to for the time of the check only.
    private func revokeTemporarySync() async {
        guard let session, !session.ended, let connection = session.connection, connection.isPending, connection.temporarySync else { return }
        if let now = try? await session.wallet.stopTemporarySync() { session.changed(now) }
    }

    /// The owner stops the check. The route in use stays. `revoking` is off
    /// when another route takes its place at once: two writes would meet.
    func stop(revoking: Bool = true) {
        loop?.cancel()
        TorCheck.stop()
        state = .none
        guard revoking else { return }
        // the owner's own word: nothing goes on behind it
        keep(looking: false)
        notBefore = .now + .seconds(15 * 60)
        Task { await self.revokeTemporarySync() }
    }

    /// With the session: nothing of it goes on.
    func end() {
        loop?.cancel()
        TorCheck.stop()
        state = .none
        session = nil
    }

    func remember(blocked: Bool) {
        options.blocked = blocked
        session?.save("tor_blocked", blocked ? "on" : "off")
    }

    /// Whether bridges may be asked for without Tor. A search already under way
    /// took the old answer with it, so a refusal starts it anew.
    func remember(download: Bool) {
        options.download = download
        session?.save("bridge_download", download ? "on" : "off")
        if !download, case .running = state { check(setup: isSetup) }
    }

    var asksForBridges: Bool { options.download && options.ways.contains(.webtunnel) }
}

extension Say {
    static func way(_ way: TorWay?) -> String {
        switch way {
        case .tor: return L("Tor without bridges")
        case .obfs4: return L("obfs4 bridges")
        case .snowflake: return "Snowflake"
        case .webtunnel: return "WebTunnel"
        case .meek: return "meek"
        case .own: return L("your bridges")
        case nil: return L("state unknown")
        }
    }

    static func progress(_ run: TorCheck.Running) -> String {
        switch run.step {
        case "asking": return L("WebTunnel: asking the Tor Project for bridges…")
        case "relays": return L("Nostr relays")
        case "again": return L("Checking {} again for stability", way(run.way))
        default: return L("Trying: {}", way(run.way))
        }
    }

    static func checkFailure(_ code: String) -> String {
        switch code {
        case "no_reply": return L("No Tor route passed both Grin checks.")
        case "bridge_program": return L("The Tor bridge program could not start on this device.")
        case "download": return L("No WebTunnel bridges. Paste a bridge or allow a download.")
        case "offline": return L("There is no internet on this device right now. The wallet waits for it.")
        case "clock": return L("The clock of this device is wrong, and Tor does not work with it. Set the date, the time and the time zone.")
        case "no_ways": return L("Tick at least one way.")
        case "no_lines", "too_many_lines", "line_too_long", "not_a_bridge", "not_webtunnel": return bridgeLines(code, line: nil)
        default: return L("The connection check could not start.")
        }
    }

    static func bridgeLines(_ code: String, line: UInt64?) -> String {
        let place = line.map { L("Line {}:", String($0)) + " " } ?? ""
        switch code {
        case "no_lines": return L("Paste at least one bridge line.")
        case "too_many_lines": return L("Too many bridge lines: 32 at most.")
        case "line_too_long": return place + L("the line is too long.")
        case "not_webtunnel": return place + L("this is not a WebTunnel bridge.")
        default: return place + L("this is not a bridge line.")
        }
    }

    static func found(_ found: TorCheck.Found) -> String {
        if found.total > 0 && found.answered == 0 {
            return L("Tor via {} · Grin confirmed twice; no Nostr relay confirmed twice", way(found.way))
        }
        return L("Tor via {} · node checked", way(found.way)) + (found.total > 0 ? " · Nostr \(found.answered)/\(found.total)" : "")
    }
}

/// The check as it goes, and what it came to.
struct TorCheckView: View {
    @Environment(Session.self) private var session

    var body: some View {
        let tor = session.tor
        VStack(alignment: .leading, spacing: 8) {
            switch tor.state {
            case .none: EmptyView()
            case .running(let run):
                Text(Say.progress(run)).fixedSize(horizontal: false, vertical: true)
                ProgressView(value: run.share).frame(maxWidth: 360)
                Hint(L("{} s of {} s", String(run.seconds), String(run.limit)))
                HStack {
                    Button(L("Next way")) { TorCheck.skip() }
                    Button(L("Cancel")) { tor.stop() }
                }
            case .found(let found):
                Text(Say.found(found)).fixedSize(horizontal: false, vertical: true)
                if found.way == .snowflake || found.way == .meek, found.total > 0 {
                    Hint(L("Tor goes through {}. It is slower: connecting to Nostr can take 3 to 5 minutes, and payments may take longer to go out.", Say.way(found.way)))
                }
                if found.apply == .ask && session.connection?.isDirect == true {
                    WorkButton(L("Tor is available again via {}. Back to Tor?", Say.way(found.way))) { await tor.apply(found) }
                }
            case .failed(let code):
                ErrorLine(text: Say.checkFailure(code))
            }
            if tor.applying { ProgressView().controlSize(.small) }
            ErrorLine(text: tor.error)
        }
    }
}

/// Which ways to Tor are tried, and in which order.
struct WaysView: View {
    @Environment(Session.self) private var session

    var body: some View {
        let tor = session.tor
        VStack(alignment: .leading, spacing: 6) {
            Toggle(L("Start with bridges where Tor is blocked"), isOn: Binding(get: { tor.options.blocked }, set: { tor.remember(blocked: $0) }))
            ForEach([TorWay.tor, .webtunnel, .obfs4, .snowflake, .meek]) { way in
                Toggle(way == .tor ? L("Tor directly") : Say.way(way), isOn: Binding(
                    get: { tor.options.ways.contains(way) },
                    set: { if $0 { tor.options.ways.insert(way) } else { tor.options.ways.remove(way) } }))
            }
            if tor.options.ways.contains(.webtunnel) {
                BridgeDownload()
            }
            if tor.options.ways.isEmpty { Hint(L("Tick at least one way.")) }
        }
        .disabled(tor.isRunning)
    }
}

/// The one request that goes without Tor before Tor works.
struct BridgeDownload: View {
    @Environment(Session.self) private var session

    var body: some View {
        let tor = session.tor
        Toggle(L("If Tor does not open, download bridges without it (reveals IP)"), isOn: Binding(get: { tor.options.download }, set: { tor.remember(download: $0) }))
        if tor.asksForBridges { Hint(L("If Tor does not open, the wallet takes bridges without Tor: from the Tor Project through a delivery network, or a public list from GitHub or jsDelivr. They see your IP.")) }
    }
}

/// One way of the owner's choice, with lines of their own where it takes them.
struct BridgesView: View {
    @Environment(Session.self) private var session
    @State private var way = TorWay.tor
    @State private var lines = ""
    @State private var error = ""
    @State private var measuring: String?
    @State private var times: [String: String] = [:]

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Picker(L("Bridges"), selection: $way) {
                ForEach(TorWay.allCases) { Text($0 == .tor ? L("Tor without bridges") : Say.way($0)).tag($0) }
            }
            if way.takesLines {
                TextField(L("Bridge lines, one a line"), text: $lines, axis: .vertical)
                    .lineLimit(3...8).textFieldStyle(.roundedBorder).font(.system(.caption, design: .monospaced)).autocorrectionDisabled()
                Hint(L("Get a fresh WebTunnel or obfs4 bridge at bridges.torproject.org or from @GetBridgesBot on Telegram. Paste the full bridge line and check again."))
            }
            ForEach(Measure.bridges(TorCheck.Choice(way: way, lines: lines))) { bridge($0) }
            ErrorLine(text: error)
            Button(L("Check and use")) { check() }.disabled(session.tor.isRunning)
        }
        .onAppear { fill() }
        .onChange(of: way) { fill() }
        .onDisappear { if measuring != nil { Measure.stop() } }
    }

    private func bridge(_ bridge: Measure.Bridge) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(bridge.label).lineLimit(1)
                if let said = times[bridge.line] { Hint(said) }
            }
            Spacer()
            if measuring == bridge.line {
                ProgressView().controlSize(.small)
                Button(L("Cancel")) { Measure.stop() }
            } else {
                Button(L("Measure")) { measure(bridge) }.disabled(measuring != nil || session.tor.isRunning)
            }
            if way.takesLines { Button(L("Make first")) { makeFirst(bridge) }.disabled(session.tor.isRunning) }
            Button(L("Use only this bridge")) {
                // a built-in line on its own is a line of the owner's choice
                session.tor.check(setup: session.connection?.isPending == true, choice: TorCheck.Choice(way: way == .webtunnel ? .webtunnel : .own, lines: bridge.line))
            }
            .disabled(session.tor.isRunning || measuring != nil)
        }
        .controlSize(.small)
    }

    private func makeFirst(_ bridge: Measure.Bridge) {
        let rest = Measure.bridges(TorCheck.Choice(way: way, lines: lines)).map(\.line).filter { $0 != bridge.line }
        lines = ([bridge.line] + rest).joined(separator: "\n")
    }

    /// A real handshake with a Grin node through this bridge alone. The route
    /// in use stays.
    private func measure(_ bridge: Measure.Bridge) {
        guard let connection = session.connection else { return }
        do { try Measure.start(session.place, connection: connection, network: session.network, line: bridge.line) } catch {
            times[bridge.line] = Say.checkFailure((error as? RuleError)?.code ?? "")
            return
        }
        measuring = bridge.line
        Task {
            while case .running = Measure.state(), !session.ended { try? await Task.sleep(for: .milliseconds(500)) }
            if case .bridge(let time, let why) = Measure.state() {
                times[bridge.line] = time.map { L("Grin via Tor · {} ms", String($0)) } ?? (why == "no_reply" ? L("No Grin node replied.") : Say.checkFailure(why))
            }
            measuring = nil
        }
    }

    /// The lines in use belong to their way only.
    private func fill() {
        error = ""
        lines = ""
        if way == .webtunnel { lines = TorCheck.keptLines(session.place) ?? "" }
        if let connection = session.connection, connection.way == way.rawValue, way.takesLines {
            lines = connection.bridges.split(separator: "\n").filter { !$0.hasPrefix("#") }.joined(separator: "\n")
        }
    }

    private func check() {
        let choice = TorCheck.Choice(way: way, lines: way.takesLines ? lines : "")
        // WebTunnel without lines asks the Tor Project for them
        if way.takesLines, !(way == .webtunnel && lines.isEmpty) {
            let read = TorCheck.read(choice)
            if let wrong = read.wrong {
                error = Say.bridgeLines(wrong, line: read.line)
                return
            }
        }
        error = ""
        session.tor.check(setup: session.connection?.isPending == true, choice: choice)
    }
}

/// A wallet whose route is not proved yet. The search goes on by itself: one
/// line says so, and a press shows how it goes. One question when no way opened.
struct SetupCard: View {
    @Environment(Session.self) private var session
    @State private var open = false
    @State private var error = ""

    var body: some View {
        let tor = session.tor
        VStack(alignment: .leading, spacing: 10) {
            if tor.offline {
                Text(L("There is no internet on this device right now. The wallet waits for it.")).fixedSize(horizontal: false, vertical: true)
            } else if tor.wrongClock {
                Text(L("The clock of this device is wrong, and Tor does not work with it. Set the date, the time and the time zone.")).fixedSize(horizontal: false, vertical: true)
            } else if tor.asks {
                question(tor)
            } else if tor.isRunning || tor.looking {
                search(tor)
            } else {
                // stopped, or offline by the owner's choice
                HStack {
                    Text(L("No connection")).font(.headline)
                    Spacer()
                    WorkButton(L("Try again"), prominent: false) { await tor.again() }.disabled(tor.options.ways.isEmpty)
                }
            }
            ErrorLine(text: error)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .carded(radius: 12)
    }

    @ViewBuilder private func search(_ tor: TorSetup) -> some View {
        Button { open.toggle() } label: {
            HStack {
                Text(L("Looking for Tor")).font(.headline)
                if tor.isRunning { ProgressView().controlSize(.small) }
                Spacer()
                Image(systemName: open ? "chevron.up" : "chevron.down").accessibilityHidden(true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        if !open, tor.asksForBridges { Hint(L("If Tor does not open, the wallet takes bridges without Tor: from the Tor Project through a delivery network, or a public list from GitHub or jsDelivr. They see your IP.")) }
        if open {
            TorCheckView()
            if tor.options.ways.contains(.webtunnel) { BridgeDownload() }
            if !tor.isRunning { WorkButton(L("Check again"), prominent: false) { await tor.again() }.disabled(tor.options.ways.isEmpty) }
        }
    }

    @ViewBuilder private func question(_ tor: TorSetup) -> some View {
        Text(L("Tor did not open here")).font(.headline)
        Hint(L("The wallet keeps trying by itself. Payments to an address wait for Tor."))
        HStack {
            WorkButton(L("Keep looking")) { await tor.keepLooking() }
            Button(L("Paste your own bridge")) {
                tor.byHand = true
                session.page = .connection
            }
            WorkButton(L("Work without Tor"), prominent: false) { error = await session.choose(.direct) ?? "" }
        }
        Hint(L("Without Tor, nodes and relays see your IP, and payments to an address do not arrive.") + " " + Say.servicesToo)
    }
}
