import Foundation

/// How fast one bridge or each relay answers now. The helper programs of the
/// wallet do it; the route in use and its settings stay as they are.
public enum Measure {
    public struct Bridge: Sendable, Equatable, Identifiable {
        /// Its kind and its address: no fingerprint, certificate or page.
        public let label: String
        public let line: String
        public var id: String { line }
    }

    public struct RelayTime: Sendable, Equatable {
        public let url: String
        /// `nil`: it did not answer.
        public let milliseconds: UInt64?
    }

    public enum State: Sendable, Equatable {
        case none
        case running(seconds: UInt64)
        /// `why`: `no_reply`, `bridge_program`, `setup`, when there is no time.
        case bridge(milliseconds: UInt64?, why: String)
        /// `nil`: the check itself failed.
        case relays([RelayTime]?)
    }

    public static func bridges(_ choice: TorCheck.Choice) -> [Bridge] {
        ((try? Rules.call("tor.list", ["way": .string(choice.way.rawValue), "lines": .string(choice.lines)]))?.array ?? []).compactMap { row in
            guard let label = row["label"].filled, let line = row["line"].filled else { return nil }
            return Bridge(label: label, line: line)
        }
    }

    /// `line`: one bridge; `nil`: the relays of the route in use.
    public static func start(_ place: Place, connection: Connection, network: Network, line: String?) throws {
        _ = try Rules.call("tor.measure", ["first": .string(place.first), "chain": JSONValue(place.program("--chain")), "transport": JSONValue(place.program("--transport")),
                                           "status": connection.raw, "network": .string(network.rawValue), "line": JSONValue(line)])
    }

    public static func state() -> State {
        guard let read = try? Rules.call("tor.measured") else { return .none }
        return state(read)
    }

    static func state(_ read: JSONValue) -> State {
        switch read["phase"].string {
        case "running": return .running(seconds: read["seconds"].uint ?? 0)
        case "bridge": return .bridge(milliseconds: read["ms"].uint, why: read["why"].string ?? "")
        case "relays":
            guard case .array(let rows) = read["rows"] else { return .relays(nil) }
            return .relays(rows.compactMap { row in row["url"].filled.map { RelayTime(url: $0, milliseconds: row["ms"].uint) } })
        default: return .none
        }
    }

    public static func stop() { _ = try? Rules.call("tor.measure_stop") }
}
