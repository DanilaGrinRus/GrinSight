import Foundation

/// A conversation with several contacts at once, gathered from the messages
/// with each of them. Only text: no payment travels in a group.
public struct GroupChat: Sendable, Equatable, Identifiable {
    public struct Line: Sendable, Equatable, Identifiable {
        public let id: String
        /// Empty for the owner's own.
        public let from: String
        public let at: Date
        /// Empty for a message; `left` or `changed` for a notice.
        public let kind: String
        public let text: String
        public let unread: Bool
        public let archived: Bool
        /// Of the owner's own: how many copies there are, and what of them.
        public let copies: UInt64
        public let expired: UInt64
        public let waiting: UInt64
        public var mine: Bool { from.isEmpty }
    }

    /// Another list of members that somebody suggests.
    public struct Offer: Sendable, Equatable {
        public let name: String
        public let members: [String]
    }

    public let id: String
    let stamp: String
    public let name: Rules.Shown
    /// Without the owner.
    public let members: [String]
    /// Members who are no contacts: they get nothing from here.
    public let missing: [String]
    public let unknown: [String]
    /// The owner has to choose the recipients before writing.
    public let review: Bool
    /// The owner chose them once already.
    public let chosen: Bool
    public let offer: Offer?
    /// The owner left, and not everybody could be told yet.
    public let leaving: Bool
    public let canWrite: Bool
    /// A message whose copies did not all go.
    public let retry: String?
    public let lines: [Line]

    init?(_ read: JSONValue) {
        guard let id = read["id"].filled, let stamp = read["stamp"].filled else { return nil }
        let keys: (JSONValue) -> [String] = { $0.array.compactMap(\.string) }
        self.id = id
        self.stamp = stamp
        name = Rules.Shown(read["name"])
        members = keys(read["members"])
        missing = keys(read["missing"])
        unknown = keys(read["unknown"])
        review = read["review"].isTrue
        chosen = read["chosen"].isTrue
        let other = read["offer"]
        offer = other.isObject ? Offer(name: other["name"].string ?? "", members: keys(other["members"])) : nil
        leaving = read["leaving"].isTrue
        canWrite = read["can_write"].isTrue
        retry = read["retry"].filled
        lines = read["lines"].array.compactMap { row in
            guard let id = row["id"].filled else { return nil }
            return Line(id: id, from: row["from"].string ?? "", at: Date(timeIntervalSince1970: TimeInterval(row["at"].uint ?? 0)), kind: row["kind"].string ?? "",
                        text: row["text"].string ?? "", unread: row["unread"].isTrue, archived: row["archived"].isTrue,
                        copies: row["copies"].uint ?? 0, expired: row["expired"].uint ?? 0, waiting: row["waiting"].uint ?? 0)
        }
    }
}

/// What the wallet's journal says about groups, as last read. A conversation
/// is read again only when the wallet says that it changed.
public struct GroupTalk: Sendable {
    private struct Kept: Sendable {
        let revision: String
        let rows: [JSONValue]
    }

    private var kept: [String: Kept] = [:]
    private var choices: JSONValue = nil
    private var own = ""
    private var people: [JSONValue] = []
    /// Contacts a message can go to.
    public private(set) var usable: [String] = []

    public init() {}

    fileprivate mutating func begin(own: String, contacts: [Contact], choices: JSONValue) {
        self.own = own
        self.choices = choices
        usable = contacts.filter { !$0.isGlaux && $0.npub != nil }.map(\.key)
        let to = Set(usable)
        people = contacts.map { ["key": .string($0.key), "usable": .bool(to.contains($0.key))] }
    }

    fileprivate func isKept(_ key: String, _ revision: String?) -> Bool { revision != nil && kept[key]?.revision == revision }
    fileprivate mutating func keep(_ key: String, _ revision: String?, _ rows: [JSONValue]) { kept[key] = Kept(revision: revision ?? "", rows: rows) }
    fileprivate mutating func keepOnly(_ keys: Set<String>) { kept = kept.filter { keys.contains($0.key) } }

    fileprivate func arguments(_ more: [String: JSONValue] = [:]) -> JSONValue {
        var all: [String: JSONValue] = ["own": .string(own), "contacts": .array(people), "choices": choices]
        all["conversations"] = .array(kept.sorted { $0.key < $1.key }.map { ["key": .string($0.key), "messages": .array($0.value.rows)] })
        return .object(all.merging(more) { _, new in new })
    }

    public func groups() throws -> [GroupChat] { try Rules.call("group.view", arguments()).array.compactMap(GroupChat.init) }
}

/// The owner's words for a group, and what became of the copies.
public struct GroupLetter: Sendable, Equatable {
    public let group: String
    let words: String
    let to: [String]
    /// Contacts of whom the wallet did not say that it has their copy.
    public internal(set) var missing: [String]
    public var count: Int { to.count }
}

extension Wallet {
    /// Reads what changed since `talk`. What could not be read stays as it was.
    public func groups(_ talk: GroupTalk, own: String, contacts: [Contact]) async throws -> GroupTalk {
        var talk = talk
        let summary = try await host.call("paycore.messages.summary")
        let rows = summary["conversations"].array
        talk.begin(own: own, contacts: contacts, choices: summary["group_choices"])
        talk.keepOnly(Set(rows.compactMap { $0["key"].string }))
        for row in rows {
            guard let key = row["key"].filled, !talk.isKept(key, row["revision"].filled) else { continue }
            let list = try await host.call("paycore.messages.list", ["key": .string(key)])["messages"].array
            let marked = try Rules.call("group.marked", ["texts": .array(list.map { $0["text"] })]).array
            guard marked.count == list.count else { throw RuleError("internal") }
            talk.keep(key, row["revision"].filled, zip(list, marked).filter { $0.1.isTrue }.map { $0.0 })
        }
        return talk
    }

    public func createGroup(_ talk: GroupTalk, name: String, picked: [String], shown: [String], text: String) async throws -> GroupLetter {
        try await send(Rules.call("group.create", talk.arguments(["name": .string(name), "picked": Self.keys(picked), "shown": Self.keys(shown), "text": .string(text)])))
    }

    /// `again`: the letter with the same words whose copies did not all go.
    public func write(_ text: String, to group: GroupChat, _ talk: GroupTalk, again: GroupLetter?) async throws -> GroupLetter {
        var more = Self.seen(group)
        more["text"] = .string(text)
        if let again, again.group == group.id, !again.missing.isEmpty { more["again"] = ["words": .string(again.words), "missing": Self.keys(again.missing)] }
        return try await send(Rules.call("group.post", talk.arguments(more)))
    }

    /// The owner's own list of recipients, told to all of them.
    public func changeGroup(_ group: GroupChat, _ talk: GroupTalk, name: String, picked: [String], shown: [String]) async throws -> GroupLetter {
        var more = Self.seen(group)
        more["name"] = .string(name)
        more["picked"] = Self.keys(picked)
        more["shown"] = Self.keys(shown)
        return try await send(Rules.call("group.edit", talk.arguments(more)))
    }

    /// When nobody can be told, the leaving is noted in this wallet only.
    public func leaveGroup(_ group: GroupChat, _ talk: GroupTalk, now: Date) async throws -> GroupLetter {
        let letter = try Rules.call("group.leave", talk.arguments(Self.seen(group)))
        let keep = letter["keep"]
        guard keep.isObject else { return try await send(letter) }
        let item: JSONValue = ["dir": "out", "id": keep["id"], "at": .unsigned(Self.seconds(now)), "text": letter["words"]]
        let added = try await host.call("paycore.messages.archive", ["key": keep["key"], "local_exit": true, "items": [item]])["added"].uint
        guard added == 1 else { throw RuleError("not_kept") }
        return GroupLetter(group: group.id, words: "", to: [], missing: [])
    }

    private static func seen(_ group: GroupChat) -> [String: JSONValue] { ["group": .string(group.id), "stamp": .string(group.stamp)] }
    private static func keys(_ keys: [String]) -> JSONValue { .array(keys.map(JSONValue.string)) }

    /// One copy for each, asked for once. A copy without an answer is missing:
    /// sent again it keeps its number, so the wallet does not make a second.
    private func send(_ letter: JSONValue) async throws -> GroupLetter {
        guard let group = letter["group"].filled, let words = letter["words"].filled else { throw RuleError("internal") }
        let to = letter["to"].array.compactMap(\.string)
        var missing: [String] = []
        for key in to {
            do {
                _ = try await host.call("paycore.messages.send", ["key": .string(key), "text": .string(words), "group_choice": letter["choice"], "group_targets": letter["targets"]])
            } catch { missing.append(key) }
        }
        return GroupLetter(group: group, words: words, to: to, missing: missing)
    }
}
