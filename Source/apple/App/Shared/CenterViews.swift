import GrinSightKit
import SwiftUI

private extension View {
    /// A form as wide as the other pages. The ground is the one of the window, drawn once.
    func centerForm() -> some View { formStyle(.grouped).scrollContentBackground(.hidden).frame(maxWidth: 640).frame(maxWidth: .infinity) }
}

/// The pages of the network center. Four of them are its sections.
enum CenterPage: String, CaseIterable, Identifiable {
    case overview, grin, routes, journal, nodes, chain, forks, geography, profile, tor, relays, delivery, quality, report
    var id: Self { self }

    static let sections: [CenterPage] = [.overview, .grin, .routes, .journal]

    /// The section a page belongs to.
    var section: CenterPage {
        switch self {
        case .overview: return .overview
        case .grin, .nodes, .chain, .forks, .geography: return .grin
        case .routes, .profile, .tor, .relays, .delivery: return .routes
        case .journal, .quality, .report: return .journal
        }
    }

    @MainActor var title: String {
        switch self {
        case .overview: return L("Overview")
        case .grin: return L("Grin network")
        case .routes: return L("Routes")
        case .journal: return L("Journal")
        case .nodes: return L("Own nodes")
        case .chain: return L("Blockchain")
        case .forks: return L("Changes of branch")
        case .geography: return L("Geography of the nodes")
        case .profile: return L("Connection profile")
        case .tor: return L("Tor and bridges")
        case .relays: return L("Nostr relays")
        case .delivery: return L("What works now")
        case .quality: return L("Quality of the connection")
        case .report: return L("Report without personal data")
        }
    }

    /// What the page is about, under its title.
    @MainActor var about: String {
        switch self {
        case .grin: return L("What the wallet has seen in this session")
        case .routes: return L("Services work independently of each other.")
        case .forks: return L("Sometimes two blocks are found at once, and the chain goes on along the heavier branch. This is called a reorganisation.")
        case .geography: return L("The country an address is registered in. It is looked up on this device, and no address is sent anywhere.")
        case .profile: return L("What goes through Tor and what goes directly")
        case .delivery: return L("A way that is ready here does not prove that the other person has the message.")
        case .quality: return L("Since the wallet was opened. Nothing is asked of the network for it.")
        case .report: return L("No addresses, names, amounts or messages. It is sent nowhere by itself.")
        default: return ""
        }
    }
}

extension Say {
    /// The state of a service in one word.
    static func state(_ state: Center.State) -> String {
        switch state {
        case .off: return L("Off")
        case .paused: return L("Paused by profile")
        case .checking: return L("Connecting…")
        case .ready: return L("Ready")
        case .failed: return L("Unavailable")
        case .unknown: return L("No data")
        }
    }

    static func headline(_ center: Center) -> String {
        switch center.headline {
        case .returned: return L("Do not pay again")
        case .noNodes: return L("No connection to Grin nodes")
        case .behind: return L("Blocks left to check: {}", spaced(center.left ?? 0))
        case .checking: return L("Checking the chain")
        case .noPublishing: return L("Payments cannot be sent now")
        case .byHand: return L("Payments by hand only")
        case .noAddress: return L("Your address cannot be reached")
        case .noContacts: return L("Contacts cannot be reached")
        case .ready: return L("The connection is fine")
        case .canPay: return L("You can pay")
        case .unknown: return L("Checking what works")
        }
    }

    static func hint(_ center: Center) -> String {
        switch center.headline {
        case .returned: return L("The block with a payment left the chain. Open the payment and check its state.")
        case .noNodes: return L("The height shown is from the last check. The wallet keeps looking for nodes.")
        case .behind, .checking: return L("The wallet does this by itself.")
        case .noPublishing: return L("A signed payment waits until it can be published the way you allowed.")
        case .byHand: return L("Exchange the Slatepack text with the other person yourself.")
        case .noAddress: return L("Sending may have to wait for Tor too. You can still be paid with a Slatepack text.")
        case .noContacts: return L("Payments to an address do not depend on this.")
        case .ready: return L("You can send and receive GRIN.")
        case .canPay:
            return center.wordsFirst && center.address == .ready ? L("To receive at your address, first write down your words.")
                : center.address == .off ? L("Receiving at your address is off.") : L("Your address is not reachable yet.")
        case .unknown: return L("Nothing needs to be done.")
        }
    }

    /// Minutes and seconds, with hours when there are any.
    static func lasted(_ seconds: UInt64) -> String {
        let minutes = String(seconds / 60 % 60)
        let rest = String(format: "%02d", Int(seconds % 60))
        return seconds >= 3600 ? String(seconds / 3600) + ":" + (minutes.count < 2 ? "0" : "") + minutes + ":" + rest : String(seconds / 60) + ":" + rest
    }
}

extension Center.State {
    var ink: Paint { self == .ready ? .ok : self == .failed ? .warn : .muted }
}

/// The network center: what works, what to do, and where the rest is.
struct CenterView: View {
    @Environment(Session.self) private var session
    @State private var watch: ChainWatch?

    var body: some View {
        let page = session.centerPage
        VStack(spacing: 0) {
            head(page)
            switch page {
            case .nodes: Form { Section { NodesView() } }.centerForm()
            case .profile: CenterProfile()
            case .tor: CenterTor()
            case .relays: Form { Section { RelaysView() } }.centerForm()
            default:
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) { inner(page) }
                        .padding(.horizontal, 24).padding(.bottom, 24)
                        .frame(maxWidth: 640, alignment: .leading)
                        .frame(maxWidth: .infinity)
                }
            }
        }
        .onAppear { lead() }
        .onChange(of: session.tor.byHand) { lead() }
        .task {
            // looked at only while the center is open
            while !Task.isCancelled, !session.ended {
                if let now = try? await session.wallet.watchChain(language: Words.language.rawValue), !Task.isCancelled { watch = now }
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
    }

    /// Who asked for a bridge of their own is brought to it.
    private func lead() { if session.tor.byHand { session.centerPage = .tor } }

    private func head(_ page: CenterPage) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker(L("Network center"), selection: Binding(get: { page.section }, set: { session.centerPage = $0 })) {
                ForEach(CenterPage.sections) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented).labelsHidden().frame(maxWidth: .infinity)
            if page != page.section {
                Button { session.tor.byHand = false; session.centerPage = page.section } label: { Label(page.section.title, systemImage: "chevron.left") }
                    .buttonStyle(.plain).foregroundStyle(Paint.accent).accessibilityLabel(L("Back") + " · " + page.section.title)
            }
            if page != .overview { Text(page.title).font(.title2.bold()).accessibilityAddTraits(.isHeader) }
            if !page.about.isEmpty { Hint(page.about) }
        }
        .padding(.horizontal, 24).padding(.top, 16).padding(.bottom, 14)
        // measured at no width a text is as high as it has words, and the page would grow out of the window
        .frame(minWidth: 420, maxWidth: 640, alignment: .leading)
        .frame(maxWidth: .infinity)
    }

    @ViewBuilder private func inner(_ page: CenterPage) -> some View {
        switch page {
        case .overview: CenterOverview(watch: watch)
        case .grin: CenterGrin(watch: watch)
        case .chain: CenterChain(watch: watch)
        case .forks: CenterForks(forks: watch?.forks, isRead: watch != nil)
        case .geography: CenterGeography(places: watch?.places, isRead: watch != nil)
        case .routes: CenterRoutes()
        case .delivery: CenterDelivery()
        case .journal: CenterJournal()
        case .quality: CenterQuality()
        case .report: CenterReport()
        case .nodes, .profile, .tor, .relays: EmptyView()
        }
    }
}

/// Lines under one another in one card.
private struct Rows<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View { VStack(spacing: 0) { content }.padding(.vertical, 4).carded() }
}

/// One line: what it is, what it says, and where it leads. The whole line is pressed.
private struct CenterRow: View {
    let symbol: String
    let title: String
    var note = ""
    var value = ""
    var ink = Paint.text
    var last = false
    var act: (@MainActor () -> Void)?

    var body: some View {
        if let act {
            Button(action: act) { line.contentShape(Rectangle()) }.buttonStyle(.plain)
        } else { line.accessibilityElement(children: .combine) }
        if !last { Divider().padding(.leading, 46) }
    }

    private var line: some View {
        HStack(spacing: 12) {
            Image(systemName: symbol).foregroundStyle(Paint.accent).frame(width: 22).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).fontWeight(.semibold)
                if !note.isEmpty { Text(note).font(.callout).foregroundStyle(Paint.muted) }
            }
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 12)
            Text(value).font(.callout.weight(.semibold)).foregroundStyle(ink).multilineTextAlignment(.trailing)
            if act != nil { Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(Paint.muted).accessibilityHidden(true) }
        }
        .padding(.horizontal, 12).padding(.vertical, 9)
    }
}

// ----- the overview

private struct CenterOverview: View {
    @Environment(Session.self) private var session
    let watch: ChainWatch?

    var body: some View {
        let center = session.center
        VStack(spacing: 6) {
            Text(Say.headline(center)).font(.title.bold()).multilineTextAlignment(.center).accessibilityAddTraits(.isHeader)
            Text(Say.hint(center)).foregroundStyle(Paint.muted).multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .fixedSize(horizontal: false, vertical: true)
        if center.tone == .trouble { CenterCells() }
        if showsCheck { TorCheckView() }
        VStack(spacing: 0) {
            CenterScene(states: [center.grin, center.contacts, center.tor])
            HStack(alignment: .top, spacing: 4) {
                branch("Grin", center.nodes.map { L("Nodes: {}", String($0)) } ?? L("No data"), center.grin) { session.sheet = .peers }
                branch(L("Messages to people"), center.mail == .ready ? "GlauxMail" : center.relays == .ready ? "Nostr" : Say.state(center.contacts), center.contacts) {
                    session.centerPage = .delivery
                }
                branch("Tor", Say.state(center.tor), center.tor) { session.centerPage = .tor }
            }
        }
        Rows {
            CenterRow(symbol: "link", title: L("Blockchain"), note: center.checked.map { L("Height {}", spaced($0)) } ?? "",
                      value: center.grin == .ready ? L("Checked") : center.grin == .failed ? L("Out of date") : center.grin == .unknown ? L("No data") : L("Checking…"),
                      ink: center.grin.ink) { session.centerPage = .chain }
            CenterRow(symbol: "waveform.path.ecg", title: L("Connections"), note: watch?.median == nil ? "" : L("Median response of the nodes"),
                      value: watch?.median.map { L("{} ms", String($0)) } ?? center.nodes.map { L("Nodes: {}", String($0)) } ?? L("No data"),
                      ink: center.grin == .failed ? .warn : .text) { session.sheet = .peers }
            CenterRow(symbol: "paperplane", title: L("Delivery"), note: L("Contacts, your address and Slatepack"), value: Say.state(center.contacts), ink: center.contacts.ink, last: true) {
                session.centerPage = .delivery
            }
        }
        if center.tone != .trouble { CenterCells() }
    }

    /// A search that goes on or came to nothing; one that found its way is said by the branch.
    private var showsCheck: Bool {
        if case .failed = session.tor.state { return true }
        return session.tor.isRunning
    }

    private func branch(_ title: String, _ value: String, _ state: Center.State, _ act: @escaping @MainActor () -> Void) -> some View {
        Button(action: act) {
            VStack(spacing: 3) {
                Circle().fill(state.ink).frame(width: 8, height: 8).padding(5).background(state.ink.opacity(0.22), in: Circle())
                Text(title).font(.callout.weight(.semibold))
                Text(value).font(.callout).foregroundStyle(state.ink)
            }
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(title + ": " + value)
    }
}

/// What can be done here: the one action that helps now is lit, the others stand beside it.
private struct CenterCells: View {
    @Environment(Session.self) private var session

    var body: some View {
        let troubles = Int(clamping: session.troubles.active)
        HStack(spacing: HiveCell.gap) {
            HiveCell(text: word.0, sign: word.1, main: true) { act() }.disabled(session.tor.isRunning)
            HiveCell(text: L("All checks"), sign: .pulse, second: true) { session.centerPage = .delivery }
            if troubles > 0 { HiveCell(text: L("Problems"), sign: .caution, count: troubles) { session.sheet = .troubles } }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 4)
    }

    /// Without Tor there is no way to look for: the nodes are looked at instead.
    private var canCheck: Bool { session.connection?.isDirect == false && session.connection?.isPending == false && !session.tor.options.ways.isEmpty }

    private var word: (String, HiveSign) {
        if session.tor.isRunning { return (L("Checking…"), .retry) }
        switch session.center.action {
        case .payment: return (L("Payment"), .caution)
        case .nodes: return (L("Nodes"), .nodes)
        case .chain: return (L("Blockchain"), .chain)
        case .tor: return (L("Fix Tor"), .shield)
        case .delivery: return (L("Delivery"), .send)
        case .words: return (L("Your words"), .words)
        case .check: return canCheck ? (L("Check"), .retry) : (L("Nodes"), .nodes)
        }
    }

    private func act() {
        switch session.center.action {
        case .payment: session.openLost()
        case .nodes: session.sheet = .peers
        case .chain: session.centerPage = .chain
        case .tor: session.centerPage = .tor
        case .delivery: session.centerPage = .delivery
        case .words: session.sheet = .receive
        case .check: if canCheck { session.tor.check(setup: false) } else { session.sheet = .peers }
        }
    }
}

// ----- the Grin network

private struct CenterGrin: View {
    @Environment(Session.self) private var session
    let watch: ChainWatch?
    @State private var error = ""

    var body: some View {
        let center = session.center
        Rows {
            CenterRow(symbol: "server.rack", title: L("Nodes"), note: L("Speed, work and replacement"), value: center.nodes.map { String($0) } ?? L("No data"), ink: center.grin == .failed ? .warn : .text) {
                session.sheet = .peers
            }
            CenterRow(symbol: "link", title: L("Blockchain"), note: L("Checked height and what the nodes name"), value: center.checked.map(spaced) ?? L("No data")) { session.centerPage = .chain }
            CenterRow(symbol: "arrow.triangle.branch", title: L("Changes of branch"), note: L("Reorganisations seen in this session"), value: watch?.forks.map { String($0.total) } ?? L("No data")) {
                session.centerPage = .forks
            }
            CenterRow(symbol: "globe", title: L("Geography"), note: L("Found on this device, no address is sent"), value: watch?.places.map { String($0.rows.count) } ?? L("No data")) {
                session.centerPage = .geography
            }
            CenterRow(symbol: "square.stack.3d.up", title: L("GSZKR checkpoints"), note: L("Proof of the chain, receiving and sharing"), value: "GSZKR") { session.sheet = .points }
            CenterRow(symbol: "externaldrive.connected.to.line.below", title: L("Own nodes"), last: true) { session.centerPage = .nodes }
        }
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Search for old money")).font(.headline)
            Hint(L("Looks through the chain for coins of these words that this wallet does not know yet."))
            if let from = session.home.searchedFrom { Hint(L("Coins were searched from {} on. What is older was not looked at.", from)) }
            WorkButton(L("Find coins"), prominent: false) {
                do {
                    try await session.wallet.searchOldMoney()
                    error = ""
                } catch { self.error = Say.error(error) }
                session.refresh()
            }
            ErrorLine(text: error)
        }
        .panelled()
    }
}

/// A height a node names is not a height the wallet has checked: they stand apart.
private struct CenterChain: View {
    @Environment(Session.self) private var session
    let watch: ChainWatch?

    var body: some View {
        let center = session.center
        Hint(Say.headline(center))
        Rows {
            CenterRow(symbol: "link", title: L("Headers checked by the wallet"), value: center.checked.map(spaced) ?? L("No data"))
            CenterRow(symbol: "doc.text", title: L("Your history is checked up to"), value: center.wallet.map(spaced) ?? L("No data"), last: true)
        }
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Heights the nodes name")).font(.headline)
            Hint(L("A node only says this. The wallet checks the chain itself and does not count votes."))
            let groups = watch?.heights ?? []
            let most = max(1, groups.map(\.nodes).max() ?? 1)
            if groups.isEmpty { Hint(L("No data")) }
            ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
                HStack(spacing: 10) {
                    Text(spaced(group.height)).monospacedDigit().frame(width: 90, alignment: .leading)
                    PartBar(part: group.nodes, of: most)
                    Text(verbatim: String(group.nodes)).fontWeight(.semibold).frame(width: 36, alignment: .trailing)
                }
                .font(.callout)
                .accessibilityElement(children: .combine)
            }
            if let silent = watch?.silent, silent > 0 { Hint(L("Nodes that name no height: {}", String(silent))) }
        }
        .panelled()
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Time between blocks")).font(.headline)
            if let pace = watch?.pace { CenterPace(pace: pace) } else { Hint(L("No data")) }
        }
        .panelled()
    }
}

private struct CenterPace: View {
    let pace: ChainWatch.Pace

    var body: some View {
        let words = L("Usual {}, longest {}", Say.lasted(pace.usual), Say.lasted(pace.longest))
        PaceBars(pace: pace).accessibilityElement().accessibilityLabel(words)
        if let from = pace.from, let to = pace.to { Hint(spaced(from) + " – " + spaced(to)) }
        Text(words).font(.callout)
        if let time = pace.time { Line(L("Time of the last block") + " · " + L("As its miner wrote it"), Words.date(time, time: true)) }
        if let difficulty = pace.difficulty {
            Line(L("Average difficulty of a block"), spaced(difficulty))
            Hint(L("Over the same blocks. The speed of the network is not estimated."))
        }
    }
}

private struct CenterForks: View {
    @Environment(Session.self) private var session
    let forks: ChainWatch.Forks?
    let isRead: Bool

    var body: some View {
        if let forks {
            let touched = session.center.touched
            let open: (@MainActor () -> Void)? = touched == .lost ? { @MainActor in session.openLost() } : nil
            Rows {
                CenterRow(symbol: "arrow.triangle.branch", title: L("Seen in this session"),
                          note: forks.since.map { L("Since {}. What was before is not known.", Words.date($0, time: true)) } ?? "", value: String(forks.total))
                CenterRow(symbol: "link", title: L("Most blocks replaced at once"), value: String(forks.deepest))
                CenterRow(symbol: "paperplane", title: L("Your payments"), value: words(touched), ink: touched == .lost ? .warn : touched == .no ? .ok : .text, last: true, act: open)
            }
            if touched == .lost {
                Label(L("The wallet follows the payment: it may return to the chain by itself."), systemImage: "exclamationmark.triangle").foregroundStyle(Paint.warn)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array(forks.last.enumerated()), id: \.offset) { _, fork in card(fork) }
            if forks.total > UInt64(forks.last.count) { Hint(L("Details are kept for the last {} changes.", String(forks.last.count))) }
        } else { Hint(isRead ? L("Not available in this version") : L("Checking…")) }
    }

    private func words(_ touched: Center.Touched) -> String {
        switch touched {
        case .lost: return L("Look at them")
        case .no: return L("No changes found")
        case .unknown: return L("Cannot be established")
        case .checking: return L("Checking…")
        }
    }

    private func card(_ fork: ChainWatch.Fork) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(Words.date(fork.at, time: true)).font(.callout.weight(.semibold))
            picture(fork)
            Text(L("Shared block {}", spaced(fork.shared)) + " · " + L("taken off: {}", String(fork.removed)) + " · " + L("put on: {}", String(fork.added))).font(.callout)
            Hint(L("Height {}", spaced(fork.before)) + " → " + spaced(fork.after))
        }
        .panelled()
        .accessibilityElement(children: .combine)
    }

    /// The shared block, the blocks put on above and those taken off below. Many
    /// of them are drawn as a few: the exact numbers stand under the drawing.
    private func picture(_ fork: ChainWatch.Fork) -> some View {
        HStack(spacing: 10) {
            block.foregroundStyle(Paint.muted)
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 8) {
                    ForEach(0..<Int(min(4, fork.added)), id: \.self) { _ in block.foregroundStyle(Paint.ok) }
                    if fork.added > 4 { Text(verbatim: "…").foregroundStyle(Paint.ok) }
                }
                HStack(spacing: 8) {
                    ForEach(0..<Int(min(4, fork.removed)), id: \.self) { _ in RoundedRectangle(cornerRadius: 4).strokeBorder(Paint.warn).frame(width: 34, height: 14) }
                    if fork.removed > 4 { Text(verbatim: "…").foregroundStyle(Paint.warn) }
                }
            }
        }
        .accessibilityHidden(true)
    }

    private var block: some View { RoundedRectangle(cornerRadius: 4).frame(width: 34, height: 14) }
}

/// Where the connected nodes are, roughly. An onion has no place, and neither
/// this computer nor a way through Tor is put on the drawing.
private struct CenterGeography: View {
    let places: ChainWatch.Places?
    let isRead: Bool

    var body: some View {
        if let places {
            if let land = ChainWatch.land { NodesMap(places: places.rows, land: land).accessibilityElement().accessibilityLabel(L("Countries: {}", String(places.rows.count))) }
            if places.rows.isEmpty, places.onion == 0, places.other == 0 { Hint(L("No connected peers.")) } else {
                Rows {
                    ForEach(Array(places.rows.enumerated()), id: \.offset) { index, place in
                        CenterRow(symbol: "globe", title: place.name, value: String(place.nodes), last: index == places.rows.count - 1 && places.onion == 0 && places.other == 0)
                    }
                    if places.onion > 0 { CenterRow(symbol: "shield", title: L("Nodes inside Tor"), note: L("An onion address has no country"), value: String(places.onion), last: places.other == 0) }
                    if places.other > 0 { CenterRow(symbol: "questionmark.circle", title: L("Country not known"), note: L("A local address or one the list does not have"), value: String(places.other), last: true) }
                }
            }
            Text(verbatim: "IPFire Location, " + places.dated + " · CC BY-SA 4.0").font(.caption).foregroundStyle(Paint.muted)
        } else { Hint(isRead ? L("Not available in this version") : L("Checking…")) }
    }
}

// ----- the routes

private struct CenterRoutes: View {
    @Environment(Session.self) private var session

    var body: some View {
        let center = session.center
        Rows {
            CenterRow(symbol: "arrow.triangle.swap", title: L("Connection profile"), note: L("What goes through Tor and what goes directly"), value: profile) { session.centerPage = .profile }
            CenterRow(symbol: "shield", title: L("Tor and bridges"), note: L("Payments to an address"), value: Say.state(center.tor), ink: center.tor.ink) { session.centerPage = .tor }
            CenterRow(symbol: "paperplane", title: "GlauxMail", note: L("The main way to contacts"), value: Say.state(center.mail), ink: center.mail.ink) { session.sheet = .mail(nil) }
            CenterRow(symbol: "dot.radiowaves.left.and.right", title: L("Nostr relays"), note: L("The spare way to contacts"), value: Say.state(center.relays), ink: center.relays.ink) { session.centerPage = .relays }
            CenterRow(symbol: "waveform.path.ecg", title: L("What works now"), note: L("Contacts, address, Slatepack and publishing"), last: true) { session.centerPage = .delivery }
        }
    }

    private var profile: String {
        guard let connection = session.connection, !connection.isPending else { return L("Not checked") }
        if connection.isDirect { return L("Without Tor") }
        return connection.profile == 1 ? L("Tor except GlauxMail") : connection.profile == 2 ? L("Address payments only") : L("Custom")
    }
}

private struct CenterDelivery: View {
    @Environment(Session.self) private var session

    var body: some View {
        let center = session.center
        let wordsFirst = center.address == .ready && center.wordsFirst
        Rows {
            CenterRow(symbol: "paperplane", title: "GlauxMail", note: L("The main way to contacts"), value: Say.state(center.mail), ink: center.mail.ink) { session.sheet = .mail(nil) }
            CenterRow(symbol: "dot.radiowaves.left.and.right", title: "Nostr", note: L("The spare way to contacts"), value: Say.state(center.relays), ink: center.relays.ink) { session.centerPage = .relays }
            CenterRow(symbol: "shield", title: L("Your address"), note: L("Payments arrive through Tor"), value: wordsFirst ? L("First write down your words") : Say.state(center.address),
                      ink: wordsFirst ? .text : center.address.ink) { if wordsFirst { session.sheet = .receive } else { session.centerPage = .tor } }
            CenterRow(symbol: "link", title: L("Publishing a payment"), note: L("A signed payment goes to the Grin network"),
                      value: center.publish == .unknown ? L("Not confirmed yet") : Say.state(center.publish), ink: center.publish.ink)
            CenterRow(symbol: "doc.on.doc", title: L("Slatepack by hand"), note: L("Copy the text and send it in any messenger"), value: L("Always"), last: true)
        }
        CenterFaults()
    }
}

/// Only what really stopped, by its name, with the process's own words for a
/// report. A choice of the owner is not listed.
private struct CenterFaults: View {
    @Environment(Session.self) private var session

    var body: some View {
        if session.chain.configured, session.chain.phase == "down" { fault(L("The program that checks the chain stopped. The wallet starts it again."), session.chain) }
        if !session.chain.configured, session.connection != nil { Hint(L("The network check is missing")) }
        if session.transport.configured, session.transport.phase == "down" { fault(L("Message delivery stopped"), session.transport) }
        if session.receiving.address == .failed { fault(L("Tor is not working"), session.onion) }
    }

    private func fault(_ words: String, _ part: Part) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(words).fixedSize(horizontal: false, vertical: true)
            if !part.problem.isEmpty { Text(part.problem).font(.caption).foregroundStyle(Paint.muted).textSelection(.enabled) }
        }
        .panelled()
    }
}

/// What goes through Tor: one choice for everything, then each part by itself.
private struct CenterProfile: View {
    @Environment(Session.self) private var session
    @State private var error = ""
    @State private var asking: Wallet.Route?

    var body: some View {
        Form {
            Section {
                LabeledContent(L("Now"), value: session.connection.map { Say.way($0) } ?? L("state unknown"))
                if let connection = session.connection {
                    if connection.isPending {
                        button(L("Tor for payments"), .torForPayments)
                        button(L("Work without Tor"), .direct)
                    } else if connection.isDirect {
                        Hint(L("You work without Tor. Payments go by contact or by text."))
                        button(L("Tor for payments"), .torForPayments)
                    } else {
                        if connection.profile != 1 { button(L("everything through Tor"), .everythingOverTor) }
                        if connection.profile != 2 { button(L("Tor for payments, the rest directly"), .torForPayments) }
                        button(L("Work without Tor"), .direct)
                    }
                }
                if let asking { question(asking) }
                ErrorLine(text: error)
            }
            if let connection = session.connection, !connection.isPending { Section(L("Each part by itself")) { RoutesView(connection: connection) } }
        }
        .centerForm()
    }

    @ViewBuilder private func question(_ route: Wallet.Route) -> some View {
        Hint(route == .direct
            ? L("Nodes, relays and services will see the address of this computer. Payments to your address over Tor will not arrive.") + " " + Say.servicesToo
            : L("Nodes and relays will see the address of this computer. Payments to addresses still go over Tor.") + " " + Say.servicesToo)
        HStack {
            WorkButton(L("Confirm the choice")) {
                error = await session.choose(route) ?? ""
                asking = nil
            }
            Button(L("Back")) { asking = nil }
        }
    }

    private func button(_ title: String, _ route: Wallet.Route) -> some View {
        Button(title) {
            // going over Tor more than before needs no second word
            if route == .everythingOverTor { Task { error = await session.choose(route) ?? "" } } else { asking = route }
        }
    }
}

private struct CenterTor: View {
    @Environment(Session.self) private var session

    var body: some View {
        Form {
            Section {
                LabeledContent(L("Now"), value: session.connection.map { Say.way($0) } ?? L("state unknown"))
                TorCheckView()
                if session.connection?.isPending != true || session.connection?.asked == true {
                    Button(L("Check the connection")) { session.tor.check(setup: session.connection?.isPending == true) }
                        .disabled(session.tor.isRunning || session.tor.options.ways.isEmpty)
                    Hint(L("The wallet finds a way to Tor by itself: without bridges, and through bridges for your country where Tor is blocked."))
                    DisclosureGroup(L("By hand"), isExpanded: Binding(get: { session.tor.byHand }, set: { session.tor.byHand = $0 })) {
                        VStack(alignment: .leading, spacing: 12) {
                            WaysView()
                            BridgesView()
                        }
                        .padding(.top, 8)
                    }
                } else { Hint(L("Not chosen yet")) }
            }
        }
        .centerForm()
    }
}

// ----- the journal

private struct CenterJournal: View {
    @Environment(Session.self) private var session

    var body: some View {
        let moves = session.troubles.moves
        Rows {
            CenterRow(symbol: "waveform.path.ecg", title: L("Quality of the connection"), note: L("Breaks and how long they lasted")) { session.centerPage = .quality }
            CenterRow(symbol: "exclamationmark.triangle", title: L("Problems"), value: session.troubles.active > 0 ? String(session.troubles.active) : "", ink: .warn) { session.sheet = .troubles }
            CenterRow(symbol: "doc.text", title: L("Report without personal data"), note: L("Look at it, copy or save it"), last: true) { session.centerPage = .report }
        }
        Text(L("Last events")).font(.headline)
        if moves.isEmpty { Hint(L("No events")) } else {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(moves.enumerated()), id: \.offset) { _, move in
                    Line(Words.date(move.at, time: true) + " · " + Say.part(move.part), Say.tone(move.tone) + (move.detail.isEmpty ? "" : " · " + move.detail))
                }
            }
            .panelled()
        }
    }
}

/// The journal says what happened; this says how long it lasted.
private struct CenterQuality: View {
    @State private var period: UInt64? = 900
    @State private var quality: Center.Quality?

    var body: some View {
        Picker(L("Quality of the connection"), selection: $period) {
            Text(L("15 minutes")).tag(UInt64?.some(900))
            Text(L("1 hour")).tag(UInt64?.some(3600))
            Text(L("This session")).tag(UInt64?.none)
        }
        .pickerStyle(.segmented).labelsHidden()
        .task(id: period) {
            while !Task.isCancelled {
                quality = Center.quality(seconds: period, clock: Session.clock)
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
        if let quality {
            ForEach(quality.rows, id: \.name) { row($0) }
            HStack {
                Text(Words.date(Date(timeIntervalSinceNow: -TimeInterval(quality.period)), time: true))
                Spacer()
                Text(Words.date(Date(), time: true))
            }
            .font(.caption).foregroundStyle(Paint.muted)
        }
        VStack(alignment: .leading, spacing: 4) {
            key(.up, L("Works"))
            key(.down, L("Does not work"))
            key(.checking, L("Was being checked"))
            key(.off, L("Off"))
            key(.unseen, L("Not watched"))
        }
    }

    private func row(_ row: Center.Quality.Row) -> some View {
        let breaks = row.breaks == 0 ? L("No breaks") : L("Breaks: {}", String(row.breaks))
        return VStack(alignment: .leading, spacing: 5) {
            HStack {
                Text(row.name).fontWeight(.semibold)
                Spacer()
                Text(row.broken ? L("No connection") : row.ago == nil ? L("No answer yet") : breaks).font(.callout.weight(.semibold)).foregroundStyle(row.broken ? Paint.warn : Paint.text)
            }
            HStack(spacing: 0) { ForEach(Array(row.cells.enumerated()), id: \.offset) { _, cell in ink(cell) } }
                .frame(height: 22).clipShape(RoundedRectangle(cornerRadius: 5)).accessibilityHidden(true)
            Hint(words(row))
        }
        .accessibilityElement(children: .combine)
    }

    private func words(_ row: Center.Quality.Row) -> String {
        var words = [row.ago.map { L("Last answer {} ago", Say.lasted($0)) } ?? L("No answer yet")]
        if row.down > 0 { words.append(L("without connection {}", Say.lasted(row.down))) }
        if row.cut { words.append(L("the beginning is not kept")) }
        return words.joined(separator: " · ")
    }

    private func key(_ cell: Center.Quality.Cell, _ word: String) -> some View {
        HStack(spacing: 6) {
            ink(cell).frame(width: 10, height: 10).clipShape(RoundedRectangle(cornerRadius: 3)).accessibilityHidden(true)
            Text(word).font(.callout).foregroundStyle(Paint.muted)
        }
    }

    @ViewBuilder private func ink(_ cell: Center.Quality.Cell) -> some View {
        switch cell {
        case .up: Rectangle().fill(Paint.ok)
        case .down: Rectangle().fill(Paint.warn)
        case .checking: Rectangle().fill(Paint.accent.opacity(0.55))
        case .off: Rectangle().fill(Paint.muted.opacity(0.45))
        case .unseen: Rectangle().fill(Paint.line)
        }
    }
}

private struct CenterReport: View {
    @State private var report = ""
    @State private var error = ""

    var body: some View {
        HStack {
            CopyButton(text: report)
            WorkButton(L("Save to a file"), prominent: false) { error = await Platform.save(Data(report.utf8), name: "grinsight-network.txt") ?? "" }
        }
        .disabled(report.isEmpty)
        ErrorLine(text: error)
        Text(report).font(.system(.callout, design: .monospaced)).textSelection(.enabled).fixedSize(horizontal: false, vertical: true).panelled()
            .onAppear { report = Center.report(version: Platform.version, clock: Session.clock, now: Date()) }
    }
}
