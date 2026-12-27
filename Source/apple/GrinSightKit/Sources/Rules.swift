import CGrinSight
import Foundation

/// Why a rule gave no result: a fixed code.
public struct RuleError: Error, Equatable, Sendable {
    public let code: String
    public init(_ code: String) { self.code = code }
}

/// The rules shared with the Slint window (`ui/rules`), reached through one C
/// call. They read what the wallet said; they never decide in its place.
public enum Rules {
    public static func call(_ name: String, _ args: JSONValue = [:]) throws -> JSONValue {
        let request = try JSONValue.object(["call": .string(name), "args": args]).encoded()
        let answer = request.withUnsafeBytes { bytes in
            gs_ui_call(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count)
        }
        guard let bytes = answer.bytes else { throw RuleError("internal") }
        defer { gs_free(bytes, answer.length) }
        let data = Data(bytesNoCopy: bytes, count: answer.length, deallocator: .none)
        let reply = try JSONValue(parsing: data)
        if let code = reply["error"].string { throw RuleError(code) }
        return reply["ok"]
    }

    // ----- money: a text of digits in, a text ready for the screen out

    /// Nanogrin as the wallet writes them, and the sum as it is shown.
    public struct Amount: Sendable, Equatable {
        public let nano: String
        public let text: String
    }

    public static func amount(typed: String) throws -> Amount {
        let read = try call("amount.parse", ["text": .string(typed)])
        guard let nano = read["nano"].string, let text = read["text"].string else { throw RuleError("internal") }
        return Amount(nano: nano, text: text)
    }

    /// `nil` for anything that is not a text of digits.
    public static func amountText(_ nano: JSONValue) -> String? {
        guard nano.string != nil else { return nil }
        return (try? call("amount.format", ["nano": nano]))?.string
    }

    public static func limited(typed: String) -> String {
        (try? call("amount.limit", ["text": .string(typed)]))?.string ?? typed
    }

    // ----- texts

    public struct Address: Sendable, Equatable {
        public let full: String
        public let short: String
        public let groups: [String]
        /// What the wallet is told: 32 bytes in hexadecimal.
        public let key: String?

        public init?(_ value: JSONValue) {
            guard let full = value["full"].filled else { return nil }
            self.full = full
            short = value["short"].string ?? full
            groups = value["groups"].array.compactMap(\.string)
            key = value["key"].string
        }
    }

    public static func address(typed: String, network: Network) throws -> Address {
        guard let read = Address(try call("address.check", ["text": .string(typed), "network": .string(network.rawValue)])) else {
            throw RuleError("internal")
        }
        return read
    }

    public static func address(key: String, network: Network) -> Address? {
        (try? call("address.of_key", ["key": .string(key), "network": .string(network.rawValue)])).flatMap(Address.init)
    }

    /// A text somebody else wrote, ready to be drawn.
    public struct Shown: Sendable, Equatable {
        public let text: String
        /// Hidden signs were taken out, or letters of two alphabets are mixed.
        public let suspicious: Bool

        public init(_ value: JSONValue) {
            text = value["text"].string ?? ""
            suspicious = value["changed"].isTrue || value["mixed"].isTrue
        }
    }

    public enum TextKind: String, Sendable { case name, message, line }

    public static func clean(_ texts: [String], as kind: TextKind) -> [Shown] {
        let read = try? call("text.clean", ["kind": .string(kind.rawValue), "texts": .array(texts.map(JSONValue.string))])
        let shown = (read?.array ?? []).map(Shown.init)
        // a rule that did not answer shows nothing rather than a raw text
        return shown.count == texts.count ? shown : texts.map { _ in Shown(.null) }
    }

    /// The sum of the ticked coins.
    public static func sum(_ coins: [Wallet.Coin]) -> String { (try? call("amount.sum", ["nano": .array(coins.map { .string($0.nano) })]))?.string ?? "—" }

    /// The amount with an exchange's MEMO as its decimals; empty when it cannot be.
    public static func amount(_ typed: String, memo: String) -> String { (try? call("amount.memo", ["text": .string(typed), "memo": .string(memo)]))?.string ?? "" }
    public static func isMemo(_ memo: String, of amount: String) -> Bool { (try? call("amount.memo_matches", ["text": .string(amount), "memo": .string(memo)]))?.isTrue ?? false }

    /// A table as a file; `sums`: the columns whose thousands stand together.
    /// The file begins with the mark of UTF-8, without which a table program can
    /// read other alphabets wrongly. The system drops that mark when it reads an
    /// answer of the rules, so it is put here, once.
    public static func table(_ rows: [[String]], sums: [UInt64]) throws -> Data {
        guard let text = try call("table.csv", ["rows": .array(rows.map { .array($0.map(JSONValue.string)) }), "sums": .array(sums.map(JSONValue.unsigned))]).string else { throw RuleError("internal") }
        let mark: Unicode.Scalar = "\u{FEFF}"
        var body = String.UnicodeScalarView()
        body.append(contentsOf: text.unicodeScalars.drop { $0 == mark })
        return Data([0xEF, 0xBB, 0xBF]) + Data(String(body).utf8)
    }

    /// Which of the four themes the saved words stand for: `aurora`, `forest`, `day`, `honey`.
    public static func theme(_ settings: [String: String]) -> String {
        (try? call("tint", .object(settings.filter { $0.key == "tint" || $0.key == "look" }.mapValues(JSONValue.string))))?.string ?? "aurora"
    }

    /// The places of the wallet a few words point to, the best first. `titles`:
    /// each place by its name in the owner's language.
    public static func places(_ text: String, titles: [String: String]) -> [String] {
        (try? call("command.places", ["text": .string(text), "titles": .object(titles.mapValues(JSONValue.string))]))?.array.compactMap(\.string) ?? []
    }

    /// What a line of plain words asks for. It never does it: a window opens.
    public struct Command: Sendable, Equatable {
        public let place: String
        /// The contact it names, by its place in the list.
        public let contact: Int?
        public let amount: String
    }

    public static func command(_ text: String, names: [String]) -> Command? {
        guard let read = try? call("command.read", ["text": .string(text), "names": .array(names.map(JSONValue.string))]), let place = read["place"].filled else { return nil }
        return Command(place: place, contact: read["contact"].uint.flatMap { Int(exactly: $0) }.flatMap { names.indices.contains($0) ? $0 : nil }, amount: read["amount"].string ?? "")
    }

    /// The contact the words name, when they name exactly one.
    public static func named(_ text: String, names: [String]) -> Int? {
        (try? call("command.named", ["text": .string(text), "names": .array(names.map(JSONValue.string))]))?.uint.flatMap { Int(exactly: $0) }.flatMap { names.indices.contains($0) ? $0 : nil }
    }

    public static func clean(_ text: String, as kind: TextKind) -> Shown {
        clean([text], as: kind).first ?? Shown(.null)
    }

    public enum Pasted: String, Sendable {
        case address, card, payment
        case requestReply = "request_reply"
        case mailInvite = "mail_invite"
        case ask
        case askAnswer = "ask_answer"
        case group, nothing
    }

    /// What a pasted text is, and the text without the words around it.
    public static func recognise(_ text: String) -> (kind: Pasted, text: String) {
        guard let read = try? call("recognise", ["text": .string(text)]) else { return (.nothing, text) }
        return (read["kind"].string.flatMap(Pasted.init(rawValue:)) ?? .nothing, read["text"].string ?? text)
    }

    /// Whether a refusal certainly left no new payment behind. Everything
    /// else, a lost answer first of all, leaves the result unknown.
    public static func nothingWasPrepared(_ error: HostError) -> Bool {
        guard case .refused(let name, _, let reason) = error else { return false }
        return failure(name, reason)["nothing_prepared"].isTrue
    }

    /// Whether the wallet waits for the checked chain, and not for the owner.
    public static func waitsForChain(_ error: HostError) -> Bool {
        guard case .refused(let name, _, let reason) = error else { return false }
        return failure(name, reason)["waits_for_chain"].isTrue
    }

    private static func failure(_ name: String, _ reason: String) -> JSONValue {
        (try? call("send.failure", ["name": .string(name), "reason": .string(reason)])) ?? .null
    }
}

public enum Network: String, Sendable, CaseIterable {
    case main, test
}
