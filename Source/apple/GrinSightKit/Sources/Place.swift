import Foundation

/// Where the wallet's files are and how its process is started. The answers
/// come from the same Rust files the Slint window uses, so both open the same
/// wallet (ADR-073).
public struct Place: Sendable, Equatable {
    public struct Slot: Sendable, Equatable, Identifiable {
        public let number: UInt64
        /// `nil`: the profile file cannot be read; the wallet is shown and not opened.
        public let network: Network?
        public let name: String?
        public var id: UInt64 { number }
    }

    public struct Wallets: Sendable, Equatable {
        public let chosen: UInt64
        public let list: [Slot]
        /// The number a new wallet would get.
        public let free: UInt64?
    }

    public let host: URL
    public let folder: String
    public let notice: String?
    let first: String
    let base: [String]

    /// Finds the place for the programs in this folder. Moving an old folder
    /// to its present name, when that is due, happens here, before a start.
    /// `usual`: as if no other folder had been chosen, to search from there.
    public static func open(programs: URL, usual: Bool = false) throws -> Place {
        try Place(opened: try Rules.call("place.open", ["programs": .string(programs.path), "usual": .bool(usual)]))
    }

    /// The place on a phone: one folder of the program's own container. The
    /// wallet and its helpers are inside the program and only named here.
    public static func container(_ folder: URL) throws -> Place {
        let programs = folder.appendingPathComponent("built-in", isDirectory: true)
        return try Place(opened: try Rules.call("place.container", ["folder": .string(folder.path), "programs": .string(programs.path)]))
    }

    private init(opened read: JSONValue) throws {
        guard let host = read["host"].filled, let first = read["first"].filled else { throw RuleError("layout") }
        self.host = URL(fileURLWithPath: host)
        self.first = first
        folder = read["folder"].string ?? ""
        notice = read["notice"].string
        base = read["base"].array.compactMap(\.string)
    }

    /// Gives up the choice of another folder. No folder is touched.
    public static func useUsual() throws { _ = try Rules.call("place.reset_choice") }

    public func wallets() throws -> Wallets { Self.read(try Rules.call("place.wallets", ["first": .string(first)])) }

    public func choose(_ number: UInt64) throws -> Wallets {
        Self.read(try Rules.call("place.choose", ["first": .string(first), "number": .unsigned(number)]))
    }

    public func name(_ number: UInt64, _ name: String) throws -> Wallets {
        Self.read(try Rules.call("place.name", ["first": .string(first), "number": .unsigned(number), "name": .string(name)]))
    }

    /// The arguments for one wallet, and its folder.
    public func launch(_ number: UInt64) throws -> (arguments: [String], profile: String) {
        let read = try Rules.call("place.launch", [
            "first": .string(first), "number": .unsigned(number), "base": .array(base.map(JSONValue.string)),
        ])
        guard let profile = read["profile"].filled else { throw RuleError("layout") }
        return (read["args"].array.compactMap(\.string), profile)
    }

    /// The settings both windows share; `changes` with `nil` takes one away.
    public func settings(_ changes: [String: String?] = [:]) throws -> [String: String] {
        var args: [String: JSONValue] = ["first": .string(first)]
        if !changes.isEmpty { args["set"] = .object(changes.mapValues { JSONValue($0) }) }
        return Self.texts(try Rules.call("place.settings", .object(args)))
    }

    /// The settings one wallet keeps in its own folder; only of an open one,
    /// which names that folder itself.
    public static func personal(profile: String, scope: String, network: Network, _ changes: [String: String?] = [:]) throws -> [String: String] {
        var args: [String: JSONValue] = ["profile": .string(profile), "scope": .string(scope), "network": .string(network.rawValue)]
        if !changes.isEmpty { args["set"] = .object(changes.mapValues { JSONValue($0) }) }
        return texts(try Rules.call("place.personal", .object(args)))
    }

    public enum PasswordMark: String, Sendable { case begin, clear, pending }

    /// A change of the password whose answer was lost leaves its mark in the
    /// wallet's folder, and the page of the password says so.
    @discardableResult
    public static func passwordMark(_ action: PasswordMark, profile: String) throws -> Bool {
        try Rules.call("place.password_mark", ["profile": .string(profile), "action": .string(action.rawValue)]).isTrue
    }

    private static func texts(_ value: JSONValue) -> [String: String] { (value.object ?? [:]).compactMapValues(\.string) }

    private static func read(_ value: JSONValue) -> Wallets {
        Wallets(chosen: value["chosen"].uint ?? 1, list: value["wallets"].array.compactMap { slot in
            guard let number = slot["number"].uint else { return nil }
            return Slot(number: number, network: slot["network"].string.flatMap(Network.init(rawValue:)), name: slot["name"].filled)
        }, free: value["free"].uint)
    }
}

/// Wallets that are on this computer and not in the list yet.
extension Place {
    /// One a clean installation put aside.
    public struct Archived: Sendable, Equatable, Identifiable {
        public let path: String
        public let network: Network?
        public let changed: Date
        public let archive: String
        public var id: String { path }

        init?(_ row: JSONValue) {
            guard let path = row["path"].filled else { return nil }
            self.path = path
            network = row["network"].string.flatMap(Network.init(rawValue:))
            changed = Date(timeIntervalSince1970: TimeInterval(row["changed"].uint ?? 0))
            archive = row["archive"].string ?? ""
        }
    }

    /// A folder of wallets of another installation.
    public struct Found: Sendable, Equatable, Identifiable {
        public let path: String
        public let network: String?
        /// `ready` to be moved in, `collected` already, `guard_missing`, `ambiguous`, `unavailable`.
        public let state: String
        public let current: Bool
        public var id: String { path }
    }

    public func archived() throws -> [Archived] { try Rules.call("place.archived", ["first": .string(first)]).array.compactMap(Archived.init) }

    /// Moves the ticked ones into free places. No wallet process may run then.
    public func bringBack(_ wallets: [Archived]) throws -> (brought: UInt64, failed: UInt64, left: [Archived]) {
        let done = try Rules.call("place.bring_back", ["first": .string(first), "paths": .array(wallets.map { .string($0.path) })])
        return (brought: done["brought"].uint ?? 0, failed: done["failed"].uint ?? 0, left: done["left"].array.compactMap(Archived.init))
    }

    public func search() throws -> [Found] {
        try Rules.call("place.search", ["first": .string(first)]).array.compactMap { row in
            guard let path = row["path"].filled else { return nil }
            return Found(path: path, network: row["network"].filled, state: row["state"].string ?? "unavailable", current: row["current"].isTrue)
        }
    }

    /// Takes a found folder for the wallets of this window, moved in first when
    /// it lies elsewhere. The place has to be opened anew after it.
    public func take(_ found: Found) throws {
        _ = try Rules.call("place.take", ["first": .string(first), "path": .string(found.path), "move": .bool(found.state == "ready")])
    }
}
