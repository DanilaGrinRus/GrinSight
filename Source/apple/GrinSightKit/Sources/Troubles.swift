import Foundation

/// What is wrong now, what was in this session, and the errors that were
/// shown. The rules remember it until the next wallet is opened; nothing of it
/// is written to a file or sent anywhere.
public struct Troubles: Sendable, Equatable {
    public struct Entry: Sendable, Equatable {
        public let kind: String
        /// The helper's own words, cleaned; empty for most.
        public let detail: String
        /// Of a wait that grew into a trouble: when it began.
        public let since: Date?
        public let at: Date
        public let open: Bool
        public let needsOwner: Bool
        /// Still there, and the wallet is putting it right by itself.
        public let mending: Bool
        public let restart: Bool
    }

    public struct Row: Sendable, Equatable {
        public let kind: String
        public let first: Date
        public let last: Date
        public let resolved: Date?
        public let episodes: UInt64
        /// Its end is the success of another try.
        public let isCommand: Bool
    }

    /// A part of the connection that changed its state.
    public struct Move: Sendable, Equatable {
        public let at: Date
        /// `chain`, `messages`, `address`, `nodes`, `board`, `exchange`, `mail`.
        public let part: String
        /// `ready`, `working`, `trouble`, `off`.
        public let tone: String
        public let detail: String
    }

    /// Those that need the owner.
    public let active: UInt64
    public let headline: String?
    public let entries: [Entry]
    public let report: [Row]
    /// The helpers' states in fixed words and counts, for the report.
    public let services: String
    /// Needed and free, in GB, while the check waits for space.
    public let space: (needed: String, free: String)?
    public let moves: [Move]
    private let raw: JSONValue

    public static let none = Troubles(.null)

    public static func == (one: Troubles, other: Troubles) -> Bool { one.raw == other.raw }

    init(_ read: JSONValue) {
        raw = read
        let date: (JSONValue) -> Date? = { $0.uint.map { Date(timeIntervalSince1970: TimeInterval($0)) } }
        let entry: (JSONValue) -> Entry? = { row in
            guard let kind = row["kind"].filled else { return nil }
            return Entry(kind: kind, detail: row["detail"].string ?? "", since: date(row["since"]), at: date(row["at"]) ?? Date(timeIntervalSince1970: 0),
                         open: row["open"].isTrue, needsOwner: row["needs_owner"].isTrue, mending: row["mending"].isTrue, restart: row["restart"].isTrue)
        }
        active = read["active"].uint ?? 0
        headline = read["headline"].filled
        entries = read["entries"].array.compactMap(entry)
        report = read["report"].array.compactMap { row in
            guard let kind = row["kind"].filled, let first = date(row["first"]), let last = date(row["last"]) else { return nil }
            return Row(kind: kind, first: first, last: last, resolved: date(row["resolved"]), episodes: row["episodes"].uint ?? 1, isCommand: row["command"].isTrue)
        }
        services = read["services"].string ?? ""
        let gigabytes = read["space"].array.compactMap(\.string)
        space = gigabytes.count == 2 ? (needed: gigabytes[0], free: gigabytes[1]) : nil
        moves = read["moves"].array.compactMap { row in
            guard let at = date(row["at"]), let part = row["part"].filled, let tone = row["tone"].filled else { return nil }
            return Move(at: at, part: part, tone: tone, detail: row["detail"].string ?? "")
        }
    }
}

/// One error, however often it came.
public struct LoggedError: Sendable, Equatable {
    public let source: String
    public let text: String
    public let first: Date
    public let last: Date
    public let count: UInt64
}

extension Troubles {
    /// Forgets everything: another wallet is opened.
    public static func reset() { _ = try? Rules.call("trouble.reset") }

    /// Reads one look at the wallet. `began`: the troubles that are new in it.
    /// A `nil` for the payments or the contacts means that they were not asked for.
    public static func read(_ look: Wallet.Look, connection: Connection?, history: Bool?, contacts: Bool?, messagesOff: Bool, now: Date) -> (all: Troubles, began: [Entry])? {
        var args = look.answers
        args["now"] = .unsigned(Wallet.seconds(now))
        args["offline"] = .bool(connection?.isPending == true && connection?.asked == true)
        args["fallback"] = .bool(connection?.usesBuiltInRelays == true)
        args["history_read"] = history.map(JSONValue.bool) ?? .null
        args["contacts_read"] = contacts.map(JSONValue.bool) ?? .null
        args["nostr_off"] = .bool(messagesOff)
        guard let read = try? Rules.call("trouble.look", .object(args)) else { return nil }
        let began = Troubles(["entries": read["fresh"]]).entries
        return (Troubles(read), began)
    }

    /// A payment or a message was asked for: whether it came back unanswered.
    public static func command(_ kind: String, failed: Bool, now: Date) {
        _ = try? Rules.call("trouble.command", ["now": .unsigned(Wallet.seconds(now)), "kind": .string(kind), "failed": .bool(failed)])
    }

    public static func note(source: String, _ text: String, now: Date) {
        _ = try? Rules.call("trouble.note", ["now": .unsigned(Wallet.seconds(now)), "source": .string(source), "text": .string(text)])
    }

    /// The newest first.
    public static func log() -> [LoggedError] {
        ((try? Rules.call("trouble.log"))?.array ?? []).compactMap { row in
            guard let text = row["text"].filled, let first = row["first"].uint, let last = row["last"].uint else { return nil }
            return LoggedError(source: row["source"].string ?? "", text: text, first: Date(timeIntervalSince1970: TimeInterval(first)),
                               last: Date(timeIntervalSince1970: TimeInterval(last)), count: row["count"].uint ?? 1)
        }
    }
}

extension Connection {
    /// No relay of the owner answered the check, so the built-in ones serve.
    var usesBuiltInRelays: Bool {
        guard !isPending, !isDirect, !nostrDirect, raw["nostr_enabled"].isTrue, case .array(let verified) = raw["verified_relays"] else { return false }
        return verified.isEmpty
    }
}
