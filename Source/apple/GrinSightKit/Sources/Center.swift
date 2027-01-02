import Foundation

/// What the network center says. The first line, the main button and the states
/// are chosen by the rules both windows share; here they are only read.
public struct Center: Sendable, Equatable {
    /// The state of one service.
    public enum State: String, Sendable { case unknown, off, paused, checking, ready, failed }

    public enum Headline: String, Sendable {
        case returned, noNodes = "no_nodes", behind, checking, noPublishing = "no_publishing", byHand = "by_hand", noAddress = "no_address"
        case noContacts = "no_contacts", ready, canPay = "can_pay", unknown
    }

    /// Where the main button leads.
    public enum Action: String, Sendable { case payment, nodes, chain, tor, delivery, words, check }

    public enum Tone: String, Sendable { case good, quiet, trouble }

    /// What the changes of branch did to the payments of the owner.
    public enum Touched: String, Sendable { case no, lost, checking, unknown }

    public let headline: Headline
    /// Blocks left to check.
    public let left: UInt64?
    public let action: Action
    public let tone: Tone
    public let grin: State
    public let tor: State
    public let address: State
    public let publish: State
    public let mail: State
    public let relays: State
    /// `nil`: this copy has no board, or no exchange.
    public let board: State?
    public let exchange: State?
    /// How GlauxMail goes.
    public let mailRoute: Mail.Route?
    /// Any way to contacts.
    public let contacts: State
    /// The address listens, but the words are not written down yet.
    public let wordsFirst: Bool
    /// Headers checked by the wallet, and the block its history is checked up to.
    public let checked: UInt64?
    public let wallet: UInt64?
    public let nodes: UInt64?
    public let touched: Touched
    /// Payments that were in a block and are in none now, those of the owner first.
    public let lost: [String]

    public static let unknown = Center(.null)

    init(_ read: JSONValue) {
        func state(_ key: String) -> State { State(rawValue: read[key].string ?? "") ?? .unknown }
        headline = Headline(rawValue: read["headline"].string ?? "") ?? .unknown
        left = read["left"].uint
        action = Action(rawValue: read["action"].string ?? "") ?? .check
        tone = Tone(rawValue: read["tone"].string ?? "") ?? .quiet
        grin = state("grin")
        tor = state("tor")
        address = state("address")
        publish = state("publish")
        mail = state("mail")
        relays = state("relays")
        board = read["board"].string.flatMap(State.init(rawValue:))
        exchange = read["exchange"].string.flatMap(State.init(rawValue:))
        mailRoute = read["mail_route"].string.flatMap(Mail.Route.init(rawValue:))
        contacts = state("contacts")
        wordsFirst = read["words_first"].isTrue
        checked = read["checked"].uint
        wallet = read["wallet"].uint
        nodes = read["nodes"].uint
        touched = Touched(rawValue: read["touched"].string ?? "") ?? .checking
        lost = read["lost"].array.compactMap { $0["id"].filled }
    }

    /// Forgets everything: another wallet is opened.
    public static func reset() { _ = try? Rules.call("center.reset") }

    /// Reads one look at the wallet. `history`: the one read after it, if it was.
    public static func read(_ look: Wallet.Look, history: History?, messagesOff: Bool, wordsDue: Bool, clock: UInt64, now: Date) -> Center? {
        guard look.status != nil else { return nil }
        var args = look.answers
        args["clock"] = .unsigned(clock)
        args["now"] = .unsigned(Wallet.seconds(now))
        args["network"] = .string(look.status?.network?.rawValue ?? "")
        args["calm"] = .bool(look.home.good || look.home.calm)
        args["catching_up"] = .bool(!(look.home.good || look.home.calm))
        args["nostr_off"] = .bool(messagesOff)
        args["tor_off"] = .bool(look.status?.torOff == true)
        args["words_due"] = .bool(wordsDue)
        if let history { args["history"] = history.raw }
        return (try? Rules.call("center.look", .object(args))).map(Center.init)
    }

    /// How the services did in the last `seconds`; `nil`: since the wallet was opened.
    public static func quality(seconds: UInt64?, clock: UInt64) -> Quality? {
        (try? Rules.call("center.quality", ["clock": .unsigned(clock), "period": .unsigned(seconds ?? 0)])).map(Quality.init)
    }

    /// Put together from a list of allowed fields: what is shown is what is saved.
    public static func report(version: String, clock: UInt64, now: Date) -> String {
        (try? Rules.call("center.report", ["clock": .unsigned(clock), "now": .unsigned(Wallet.seconds(now)), "version": .string(version)]))?.string ?? ""
    }

    public struct Quality: Sendable, Equatable {
        public enum Cell: String, Sendable { case unseen, off, checking, up, down }

        public struct Row: Sendable, Equatable {
            public let name: String
            public let cells: [Cell]
            public let breaks: UInt64
            /// Seconds without work in those breaks.
            public let down: UInt64
            public let broken: Bool
            /// The period begins before what is kept.
            public let cut: Bool
            /// Seconds since the last answer.
            public let ago: UInt64?
        }

        /// Seconds.
        public let period: UInt64
        public let rows: [Row]

        init(_ read: JSONValue) {
            period = read["period"].uint ?? 0
            rows = read["rows"].array.map { row in
                Row(name: row["name"].string ?? "", cells: row["cells"].array.map { Cell(rawValue: $0.string ?? "") ?? .unseen }, breaks: row["breaks"].uint ?? 0,
                    down: row["down"].uint ?? 0, broken: row["broken"].isTrue, cut: row["cut"].isTrue, ago: row["ago"].uint)
            }
        }
    }
}

/// What the connected nodes name, and what the chain process has seen in this
/// session. `nil`: this version of it does not say.
public struct ChainWatch: Sendable, Equatable {
    public struct Fork: Sendable, Equatable {
        public let at: Date
        public let shared: UInt64
        public let removed: UInt64
        public let added: UInt64
        public let before: UInt64
        public let after: UInt64
    }

    public struct Forks: Sendable, Equatable {
        public let total: UInt64
        public let deepest: UInt64
        public let since: Date?
        public let last: [Fork]
    }

    /// The last intervals between blocks, in seconds.
    public struct Pace: Sendable, Equatable {
        public let spans: [UInt64]
        public let usual: UInt64
        public let longest: UInt64
        public let from: UInt64?
        public let to: UInt64?
        /// As the miner of the last block wrote it.
        public let time: Date?
        public let difficulty: UInt64?
    }

    public struct Places: Sendable, Equatable {
        public let rows: [Place]
        public let onion: UInt64
        public let other: UInt64
        public let dated: String
    }

    public struct Group: Sendable, Equatable {
        public let height: UInt64
        public let nodes: UInt64
    }

    /// Milliseconds.
    public let median: UInt64?
    public let heights: [Group]
    /// Nodes that name no height.
    public let silent: UInt64
    public let forks: Forks?
    public let pace: Pace?
    public let places: Places?

    init(_ read: JSONValue) {
        let date: (JSONValue) -> Date? = { $0.uint.map { Date(timeIntervalSince1970: TimeInterval($0)) } }
        median = read["median"].uint
        heights = read["heights"].array.compactMap { group in
            guard group.array.count == 2, let height = group.array[0].uint, let nodes = group.array[1].uint else { return nil }
            return Group(height: height, nodes: nodes)
        }
        silent = read["silent"].uint ?? 0
        let forks = read["forks"]
        self.forks = forks["total"].uint.map { total in
            Forks(total: total, deepest: forks["deepest"].uint ?? 0, since: date(forks["since"]), last: forks["last"].array.compactMap { row in
                guard let at = date(row["at"]), let shared = row["shared"].uint, let removed = row["removed"].uint, let added = row["added"].uint,
                      let before = row["before"].uint, let after = row["after"].uint else { return nil }
                return Fork(at: at, shared: shared, removed: removed, added: added, before: before, after: after)
            })
        }
        let pace = read["pace"]
        let spans = pace["spans"].array.compactMap(\.uint)
        self.pace = spans.isEmpty ? nil : Pace(spans: spans, usual: pace["usual"].uint ?? 0, longest: pace["longest"].uint ?? 0, from: pace["from"].uint, to: pace["to"].uint,
                                               time: date(pace["time"]), difficulty: pace["difficulty"].uint)
        let places = read["places"]
        self.places = places.isObject ? Places(rows: places["rows"].array.compactMap { row in
            guard let name = row["name"].filled, let nodes = row["nodes"].uint, let x = row["x"].share, let y = row["y"].share else { return nil }
            return Place(name: name, nodes: nodes, x: x, y: y)
        }, onion: places["onion"].uint ?? 0, other: places["other"].uint ?? 0, dated: places["dated"].string ?? "") : nil
    }
}

extension Wallet {
    /// What the nodes say. No address of theirs is asked for.
    public func watchChain(language: String) async throws -> ChainWatch {
        let limits = Peers.Limits()
        let data = try await host.call("paycore.chain.checkpoint_control", ["request": ["action": "peers", "replace": false, "reveal": false,
                                                                                        "min_kib": .integer(limits.rate), "max_ms": .integer(limits.delay)]])
        return ChainWatch(try Rules.call("center.nodes", ["data": data, "language": .string(language)]))
    }
}
