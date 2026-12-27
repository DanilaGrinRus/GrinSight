import Darwin
import Foundation

/// Bytes that are wiped when nobody needs them: a password, the words of a
/// wallet, a request that carries them. A `String` cannot be wiped in Swift;
/// it lives as short as possible and is turned into this at once (ADR-073).
public final class SecretBytes: @unchecked Sendable {
    // Every access goes through the lock: a wipe can come from another thread.
    private let lock = NSLock()
    private let storage: UnsafeMutableRawBufferPointer
    private var length: Int

    init(capacity: Int) {
        storage = UnsafeMutableRawBufferPointer.allocate(byteCount: max(capacity, 1), alignment: 1)
        length = 0
    }

    public convenience init(copying bytes: UnsafeRawBufferPointer) {
        self.init(capacity: bytes.count)
        append(bytes)
    }

    public convenience init(_ text: String) {
        var text = text
        self.init(capacity: text.utf8.count)
        text.withUTF8 { append(UnsafeRawBufferPointer($0)) }
    }

    public var count: Int { lock.withLock { length } }
    public var isEmpty: Bool { count == 0 }

    /// Appends within the capacity asked for at the start: the storage never
    /// moves, so that no copy is left behind.
    func append(_ bytes: UnsafeRawBufferPointer) {
        lock.withLock {
            guard bytes.count > 0, length + bytes.count <= storage.count else { return }
            UnsafeMutableRawBufferPointer(rebasing: storage[length..<(length + bytes.count)]).copyMemory(from: bytes)
            length += bytes.count
        }
    }

    public func withBytes<Result>(_ body: (UnsafeRawBufferPointer) throws -> Result) rethrows -> Result {
        lock.lock()
        defer { lock.unlock() }
        return try body(UnsafeRawBufferPointer(rebasing: storage[0..<length]))
    }

    public func copy() -> SecretBytes { withBytes { SecretBytes(copying: $0) } }

    public func wipe() {
        lock.withLock {
            if let base = storage.baseAddress { memset_s(base, storage.count, 0, storage.count) }
            length = 0
        }
    }

    public func matches(_ other: SecretBytes) -> Bool {
        if self === other { return true }
        return withBytes { mine in other.withBytes { mine.count == $0.count && mine.elementsEqual($0) } }
    }

    /// Unicode characters, as the wallet counts the length of a password.
    public var characters: Int { withBytes { String(decoding: $0, as: UTF8.self).unicodeScalars.count } }

    deinit {
        if let base = storage.baseAddress { memset_s(base, storage.count, 0, storage.count) }
        storage.deallocate()
    }
}

/// A secret with the name of its field in a request.
public struct Secret: Sendable {
    public let field: String
    public let bytes: SecretBytes

    public init(_ field: String, _ bytes: SecretBytes) {
        self.field = field
        self.bytes = bytes
    }
}
