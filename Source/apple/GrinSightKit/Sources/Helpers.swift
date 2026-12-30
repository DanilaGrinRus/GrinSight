import Foundation

/// The notice of a new version: a line and a link. The question is asked by
/// the wallet's own chain program, on the wallet's own route.
public struct ReleaseNews: Sendable, Equatable {
    public let enabled: Bool
    /// The newer version; empty when there is nothing to say.
    public let version: String
    /// The page of that release, or of this one.
    public let page: URL?

    public static let none = ReleaseNews(enabled: false, version: "", page: nil)
}

extension Place {
    private func release(_ name: String, current: String, profile: UInt64, _ more: [String: JSONValue] = [:]) throws -> ReleaseNews {
        var args = more
        args["first"] = .string(first)
        args["current"] = .string(current)
        args["profile"] = .unsigned(profile)
        let read = try Rules.call("release." + name, .object(args))
        return ReleaseNews(enabled: read["enabled"].isTrue, version: read["version"].string ?? "", page: read["page"].filled.flatMap { URL(string: $0) })
    }

    /// `profile`: the route profile of the wallet. One that takes only
    /// payments over Tor does not ask until the owner says so.
    public func news(current: String, profile: UInt64) throws -> ReleaseNews { try release("news", current: current, profile: profile) }

    public func enableNews(_ on: Bool, current: String, profile: UInt64) throws -> ReleaseNews {
        try release("enable", current: current, profile: profile, ["on": .bool(on)])
    }

    public func dismissNews(_ version: String, current: String, profile: UInt64) throws -> ReleaseNews {
        try release("dismiss", current: current, profile: profile, ["version": .string(version)])
    }

    /// Starts the daily question when it is due. Only for an open wallet that
    /// is verified up to the tip and whose route is chosen.
    public func askNews(over connection: Connection) {
        guard !connection.isPending, let chain = program("--chain") else { return }
        _ = try? Rules.call("release.ask", [
            "first": .string(first), "chain": .string(chain), "way": .string(connection.way), "bridges": .string(connection.bridges),
            "profile": .unsigned(connection.profile),
        ])
    }

    /// The wallet closes or its route changes: a question under way is dropped.
    /// The package of a release: downloaded and checked only when the owner
    /// asks. The owner installs it.
    public enum Download: Sendable, Equatable {
        case idle
        /// How much of it, and in megabytes.
        case running(share: Double, done: UInt64, total: UInt64)
        /// Where it lies. `renamed`: another file had its usual name.
        case ready(file: String, renamed: Bool)
        /// A fixed code of the reason.
        case failed(String)

        init(_ read: JSONValue) {
            switch read["stage"].string {
            case "running": self = .running(share: read["share"].share ?? 0, done: read["done"].uint ?? 0, total: read["total"].uint ?? 0)
            case "ready": self = read["file"].filled.map { .ready(file: $0, renamed: read["renamed"].isTrue) } ?? .failed("storage")
            case "failed": self = .failed(read["why"].string ?? "storage")
            default: self = .idle
            }
        }
    }

    public func download(version: String, current: String, into folder: String, over connection: Connection) throws -> Download {
        guard let chain = program("--chain") else { throw RuleError("no_chain") }
        return Download(try Rules.call("release.download", [
            "first": .string(first), "chain": .string(chain), "way": .string(connection.way), "bridges": .string(connection.bridges),
            "into": .string(folder), "current": .string(current), "version": .string(version),
        ]))
    }

    public static func downloadState() -> Download { (try? Rules.call("release.download_state")).map(Download.init) ?? .idle }
    public static func stopDownload() { _ = try? Rules.call("release.download_stop") }
    /// The file, checked once more; `nil` when it is gone or was changed.
    public static func downloadedFile() -> String? { (try? Rules.call("release.downloaded"))?.string }

    public static func stopNews() { _ = try? Rules.call("release.stop") }

    /// The path of a helper program among the arguments of the wallet.
    func program(_ flag: String) -> String? {
        guard let at = base.firstIndex(of: flag), base.indices.contains(at + 1) else { return nil }
        return base[at + 1]
    }
}

/// The ways to Tor, by the names the wallet uses.
public enum TorWay: String, Sendable, CaseIterable, Identifiable {
    case tor, webtunnel, obfs4, snowflake, meek, own
    public var id: String { rawValue }
    /// Bridge lines of the owner can be given for it.
    public var takesLines: Bool { self == .own || self == .webtunnel }
}

/// Whether Tor gets through. Runs in the background, one at a time.
public enum TorCheck {
    public struct Running: Sendable, Equatable {
        public let way: TorWay?
        /// `asking` for bridges, `node`, `relays`, `again`.
        public let step: String
        public let answered: UInt64
        public let seconds: UInt64
        public let limit: UInt64
        public let share: Double
    }

    public struct Found: Sendable, Equatable {
        public enum Apply: String, Sendable { case now, ask, nothing = "none" }
        public let way: TorWay?
        public let answered: UInt64
        public let total: UInt64
        public let apply: Apply
        /// What the wallet is asked to take: its own check decides.
        let params: JSONValue
    }

    public enum State: Sendable, Equatable {
        case none
        case running(Running)
        case found(Found)
        /// A fixed code of the reason.
        case failed(String)
    }

    public struct Choice: Sendable, Equatable {
        public let way: TorWay
        public let lines: String
        public init(way: TorWay, lines: String) {
            self.way = way
            self.lines = lines
        }
    }

    public struct Options: Sendable, Equatable {
        /// Tor is blocked here: start with bridges.
        public var blocked = false
        public var ways: Set<TorWay> = [.tor, .webtunnel, .obfs4, .snowflake, .meek]
        /// WebTunnel bridges may be asked for directly when Tor is not up,
        /// until the owner refuses.
        public var download = true
        public init() {}
    }

    public static func start(_ place: Place, profile: String, connection: Connection, network: Network, options: Options, choice: Choice?, torUp: Bool) throws {
        guard let chain = place.program("--chain") else { throw RuleError("no_chain") }
        var args: [String: JSONValue] = [
            "first": .string(place.first), "profile": .string(profile), "chain": .string(chain), "transport": JSONValue(place.program("--transport")),
            "status": connection.raw, "network": .string(network.rawValue), "bridges": .bool(place.program("--onion") != nil),
            "blocked": .bool(options.blocked), "ways": .array(options.ways.map { .string($0.rawValue) }), "download": .bool(options.download), "tor_up": .bool(torUp),
        ]
        if let choice { args["choice"] = ["way": .string(choice.way.rawValue), "lines": .string(choice.lines)] }
        _ = try Rules.call("tor.start", .object(args))
    }

    /// Whether "Tor for payments" may start Tor without bridges at once: Tor
    /// itself is ticked, it is not blocked here, and no bridges are saved for
    /// the wallets of this folder. Otherwise a check finds the way first.
    public static func startsPlain(_ options: Options, profile: String) -> Bool {
        let args: JSONValue = ["profile": .string(profile), "blocked": .bool(options.blocked), "ways": .array(options.ways.map { .string($0.rawValue) })]
        return (try? Rules.call("tor.plain", args))?.isTrue == true
    }

    public static func state() -> State {
        guard let read = try? Rules.call("tor.state") else { return .failed("internal") }
        return state(read)
    }

    static func state(_ read: JSONValue) -> State {
        let way = read["way"].string.flatMap(TorWay.init(rawValue:))
        switch read["phase"].string {
        case "running":
            return .running(Running(way: way, step: read["step"].string ?? "", answered: read["answered"].uint ?? 0, seconds: read["seconds"].uint ?? 0,
                                    limit: read["limit"].uint ?? 0, share: read["share"].share ?? 0))
        case "found":
            let params = read["params"]
            let apply = read["apply"].string.flatMap(Found.Apply.init(rawValue:)) ?? Found.Apply.nothing
            return .found(Found(way: way, answered: read["answered"].uint ?? 0, total: read["total"].uint ?? 0, apply: params.isObject ? apply : Found.Apply.nothing, params: params))
        case "failed": return .failed(read["why"].string ?? "internal")
        default: return .none
        }
    }

    /// Tor works: asks through it for bridges for the day it is blocked, in the
    /// background and no more than once a day.
    public static func reserve(_ place: Place, connection: Connection, network: Network) {
        guard let chain = place.program("--chain") else { return }
        _ = try? Rules.call("tor.reserve", ["first": .string(place.first), "chain": .string(chain), "status": connection.raw, "network": .string(network.rawValue)])
    }

    public static func skip() { _ = try? Rules.call("tor.skip") }
    public static func stop() { _ = try? Rules.call("tor.stop") }

    public struct Lines: Sendable, Equatable {
        /// `nil`: the lines can be used.
        public let wrong: String?
        public let line: UInt64?
    }

    public static func read(_ choice: Choice) -> Lines {
        guard let read = try? Rules.call("tor.own", ["way": .string(choice.way.rawValue), "lines": .string(choice.lines)]) else { return Lines(wrong: "not_a_bridge", line: nil) }
        return Lines(wrong: read["wrong"].string, line: read["line"].uint)
    }

    /// WebTunnel bridges asked for earlier and still fresh.
    public static func keptLines(_ place: Place) -> String? { (try? Rules.call("tor.webtunnel", ["first": .string(place.first)]))?["lines"].filled }

    /// Keeps the lines of the route the wallet took for the next choice.
    static func keep(_ connection: Connection, profile: String) {
        _ = try? Rules.call("tor.keep", ["profile": .string(profile), "bridges": .string(connection.bridges)])
    }
}

extension Wallet {
    /// The first choice of a route that has to be proved first: the wallet
    /// stays without one until a check found it. `everything`: blocks and
    /// messages over Tor too. Otherwise blocks load directly during the check,
    /// as the owner was told.
    public func prepareTor(everything: Bool, from current: Connection) async throws -> Connection {
        let params: JSONValue = [
            "action": "checking", "temporary_sync": .bool(!everything), "temporary_only": false, "consent": .bool(!everything),
            "sync_over_tor": .bool(everything), "nostr_direct": .bool(!everything), "route_profile": .unsigned(everything ? 1 : 2), "confirmed": .bool(!everything),
            "expected_way": .string(current.way), "expected_revision": JSONValue(current.revision),
        ]
        let now = try await connection(params)
        guard now.isPending, now.asked, now.temporarySync != everything, now.syncOverTor == everything, now.nostrDirect != everything else { throw RuleError("connection") }
        return now
    }

    /// Another check of a route not proved yet, on the choice already saved.
    public func repeatCheck(from current: Connection) async throws -> Connection {
        try await connection(["action": "checking", "temporary_sync": false, "temporary_only": false, "consent": false, "sync_over_tor": .bool(current.syncOverTor),
                              "expected_way": .string(current.way), "expected_revision": JSONValue(current.revision)])
    }

    /// The temporary direct loading of blocks ends by itself in two minutes
    /// unless the window that checks says it is still there.
    public func renewTemporarySync(_ current: Connection) async {
        guard let revision = current.revision else { return }
        _ = try? await host.call("host.connection", ["action": "renew_temporary_sync", "expected_revision": .unsigned(revision)])
    }

    public func stopTemporarySync() async throws -> Connection { try await connection(["action": "stop_temporary_sync"]) }

    /// Gives the wallet a route that answered twice. The wallet took it only
    /// when its own answer names the very same route as checked.
    public func apply(_ found: TorCheck.Found, profile: String) async throws -> Connection {
        guard found.params.isObject else { throw RuleError("connection") }
        let now = try await connection(found.params)
        let relays = found.params["verified_relays"]
        guard now.way == found.params["way"].string, now.isChecked, now.bridges == found.params["bridges"].string,
              relays.isNull || now.raw["verified_relays"] == relays else { throw RuleError("connection") }
        TorCheck.keep(now, profile: profile)
        return now
    }

    private func connection(_ params: JSONValue) async throws -> Connection {
        guard let now = Connection(try await host.call("host.connection", params, wait: .slow)) else { throw RuleError("connection") }
        return now
    }

    /// The services that still wait for the owner's word to work directly.
    public struct Wishes: Sendable, Equatable {
        public var board = true
        public var exchange = true
        public init() {}
        public var isEmpty: Bool { !board && !exchange }
    }

    /// The board and the exchange work directly too once the owner chose that,
    /// having read that they see this computer's address. What is off stays
    /// off. Gives what is still wanted: a service asks only once it has left
    /// its old route, so the next round looks again. The exchange takes the
    /// permission only together with "on": `exchangeWanted` is asked right before,
    /// so that it is not turned on again after the owner has turned it off.
    public func allowServicesDirectly(_ wishes: Wishes, exchangeWanted: @MainActor @Sendable () -> Bool) async -> Wishes {
        var left = wishes
        if wishes.board, let board = try? await host.call("host.board.status") {
            let step = Self.step(on: board["available"].bool != false && board["enabled"].isTrue,
                                 allowed: board["route"].string == "direct" && board["direct_allowed"].isTrue, asks: board["phase"].string == "consent")
            left.board = step.wait
            if step.give { left.board = (try? await host.call("host.board.configure", ["direct_allowed": true, "confirmed": true])) == nil }
        }
        if wishes.exchange, let exchange = try? await host.call("host.exchange.status") {
            let step = Self.step(on: exchange["available"].bool != false && exchange["enabled"].isTrue,
                                 allowed: exchange["route"].string == "direct", asks: exchange["reason"].string == "exchange_direct_consent")
            left.exchange = step.wait
            if step.give, await exchangeWanted() {
                left.exchange = (try? await host.call("host.exchange.configure", ["enabled": true, "confirmed": true, "direct_allowed": true])) == nil
            }
        }
        return left
    }

    private static func step(on: Bool, allowed: Bool, asks: Bool) -> (wait: Bool, give: Bool) {
        let said = try? Rules.call("tor.service_step", ["on": .bool(on), "allowed": .bool(allowed), "asks": .bool(asks)])
        return (wait: said?["wait"].isTrue == true, give: said?["give"].isTrue == true)
    }
}
