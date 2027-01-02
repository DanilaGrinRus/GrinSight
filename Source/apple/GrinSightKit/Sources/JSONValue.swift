import Foundation

/// An answer of the wallet, read without a fixed form: a field nobody knows
/// yet does not break the reading, and a field that is missing is `null`.
/// Money never comes here as a number: the wallet writes it as a text of
/// digits, and only the shared rules turn it into a sum.
public enum JSONValue: Sendable, Equatable {
    case null
    case bool(Bool)
    case integer(Int64)
    case unsigned(UInt64)
    /// A share or a rate. Never GRIN.
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    public subscript(_ key: String) -> JSONValue {
        if case .object(let fields) = self, let value = fields[key] { return value }
        return .null
    }

    public subscript(_ index: Int) -> JSONValue {
        if case .array(let items) = self, items.indices.contains(index) { return items[index] }
        return .null
    }

    public var isNull: Bool { self == .null }

    public var string: String? {
        if case .string(let text) = self { return text }
        return nil
    }

    /// A text that is not empty.
    public var filled: String? {
        guard let text = string, !text.isEmpty else { return nil }
        return text
    }

    public var bool: Bool? {
        if case .bool(let value) = self { return value }
        return nil
    }

    /// `true` only when the wallet said so.
    public var isTrue: Bool { bool == true }

    public var uint: UInt64? {
        switch self {
        case .integer(let value): return value >= 0 ? UInt64(value) : nil
        case .unsigned(let value): return value
        default: return nil
        }
    }

    /// A number that is no money: a size or a place on a drawing.
    public var real: Double? {
        switch self {
        case .number(let value): return value.isFinite ? value : nil
        case .integer(let value): return Double(value)
        case .unsigned(let value): return Double(value)
        default: return nil
        }
    }

    /// A share between 0 and 1, for a bar on the screen.
    public var share: Double? {
        switch self {
        case .number(let value): return min(max(value, 0), 1)
        case .integer(let value): return min(max(Double(value), 0), 1)
        default: return nil
        }
    }

    public var array: [JSONValue] {
        if case .array(let items) = self { return items }
        return []
    }

    public var object: [String: JSONValue]? {
        if case .object(let fields) = self { return fields }
        return nil
    }

    public var isObject: Bool { object != nil }
}

extension JSONValue: ExpressibleByStringLiteral, ExpressibleByBooleanLiteral, ExpressibleByIntegerLiteral,
    ExpressibleByArrayLiteral, ExpressibleByDictionaryLiteral, ExpressibleByNilLiteral {
    public init(stringLiteral value: String) { self = .string(value) }
    public init(booleanLiteral value: Bool) { self = .bool(value) }
    public init(integerLiteral value: Int64) { self = .integer(value) }
    public init(arrayLiteral elements: JSONValue...) { self = .array(elements) }
    public init(dictionaryLiteral elements: (String, JSONValue)...) {
        self = .object(Dictionary(elements, uniquingKeysWith: { _, last in last }))
    }
    public init(nilLiteral: ()) { self = .null }

    public init(_ text: String?) { self = text.map(JSONValue.string) ?? .null }
    public init(_ value: UInt64?) { self = value.map(JSONValue.unsigned) ?? .null }
}

extension JSONValue {
    public struct Malformed: Error {}

    public init(parsing data: Data) throws {
        self = try JSONValue.convert(JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]))
    }

    private static func convert(_ value: Any) throws -> JSONValue {
        switch value {
        case is NSNull: return .null
        case let text as String: return .string(text)
        case let number as NSNumber:
            if CFGetTypeID(number) == CFBooleanGetTypeID() { return .bool(number.boolValue) }
            if CFNumberIsFloatType(number as CFNumber) { return .number(number.doubleValue) }
            if number.compare(NSNumber(value: Int64.max)) == .orderedDescending { return .unsigned(number.uint64Value) }
            return .integer(number.int64Value)
        case let items as [Any]: return .array(try items.map(convert))
        case let fields as [String: Any]: return .object(try fields.mapValues(convert))
        default: throw Malformed()
        }
    }

    var foundation: Any {
        switch self {
        case .null: return NSNull()
        case .bool(let value): return NSNumber(value: value)
        case .integer(let value): return NSNumber(value: value)
        case .unsigned(let value): return NSNumber(value: value)
        case .number(let value): return NSNumber(value: value)
        case .string(let text): return text
        case .array(let items): return items.map(\.foundation)
        case .object(let fields): return fields.mapValues(\.foundation)
        }
    }

    /// The keys in order, so that `params` stands last in a request.
    public func encoded() throws -> Data {
        try JSONSerialization.data(withJSONObject: foundation, options: [.sortedKeys, .withoutEscapingSlashes, .fragmentsAllowed])
    }
}
