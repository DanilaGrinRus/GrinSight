import Darwin
import Foundation
import os

/// The two streams of the wallet process. `HostClient` speaks over it; the
/// tests put their own in its place.
public protocol HostTransport: Sendable {
    /// Whole lines without their end, in order. It ends when the wallet does.
    var lines: AsyncStream<SecretBytes> { get }
    /// Writes a whole line, wipes it, and says whether it went through.
    func write(_ line: SecretBytes, done: @escaping @Sendable (Bool) -> Void)
    /// Closes the wallet's input: it locks the profile and exits.
    func close()
    /// Ends a wallet that no longer reads: a line written half cannot be
    /// taken back or followed by another.
    func interrupt()
}

/// Puts bytes together into lines. A line longer than the limit is skipped to
/// its end, as the wallet itself does with a request.
struct LineSplitter {
    let limit: Int
    private var held: [UInt8] = []
    private var skipping = false

    init(limit: Int) {
        self.limit = limit
        held.reserveCapacity(64 * 1024)
    }

    mutating func feed(_ bytes: UnsafeRawBufferPointer, emit: (SecretBytes) -> Void) {
        var rest = bytes[...]
        while let end = rest.firstIndex(of: UInt8(ascii: "\n")) {
            take(rest[rest.startIndex..<end])
            if !skipping, !held.isEmpty {
                emit(held.withUnsafeBytes { SecretBytes(copying: $0) })
            }
            forget()
            skipping = false
            rest = rest[rest.index(after: end)...]
        }
        take(rest)
    }

    private mutating func take(_ part: Slice<UnsafeRawBufferPointer>) {
        guard !skipping, !part.isEmpty else { return }
        if held.count + part.count > limit {
            forget()
            skipping = true
        } else {
            held.append(contentsOf: part)
        }
    }

    private mutating func forget() {
        held.withUnsafeMutableBytes { bytes in
            if let base = bytes.baseAddress { memset_s(base, bytes.count, 0, bytes.count) }
        }
        held.removeAll(keepingCapacity: true)
    }
}

/// Lines over a pair of descriptors. Reading and writing block, so each has a
/// thread of its own and neither holds the window.
public final class PipeTransport: HostTransport {
    public let lines: AsyncStream<SecretBytes>
    private let output: Int32
    private let writer = DispatchQueue(label: "org.grinsight.host.write")
    private let open = OSAllocatedUnfairLock(initialState: true)
    private let onInterrupt: @Sendable () -> Void

    /// Takes both descriptors over and closes them itself.
    public init(reading input: Int32, writing output: Int32, onInterrupt: @escaping @Sendable () -> Void) {
        self.output = output
        self.onInterrupt = onInterrupt
        let (stream, sink) = AsyncStream.makeStream(of: SecretBytes.self, bufferingPolicy: .unbounded)
        lines = stream
        // a wallet that is gone is an error of the write, not the end of the window
        _ = fcntl(output, F_SETNOSIGPIPE, 1)
        let reader = Thread { PipeTransport.read(input, into: sink) }
        reader.name = "org.grinsight.host.read"
        reader.start()
    }

    private static func read(_ input: Int32, into sink: AsyncStream<SecretBytes>.Continuation) {
        var splitter = LineSplitter(limit: HostClient.maxLine)
        let chunk = UnsafeMutableRawBufferPointer.allocate(byteCount: 64 * 1024, alignment: 1)
        defer {
            if let base = chunk.baseAddress { memset_s(base, chunk.count, 0, chunk.count) }
            chunk.deallocate()
            _ = Darwin.close(input)
            sink.finish()
        }
        while true {
            let got = Darwin.read(input, chunk.baseAddress, chunk.count)
            if got < 0 && errno == EINTR { continue }
            if got <= 0 { return }
            splitter.feed(UnsafeRawBufferPointer(rebasing: chunk[0..<got])) { sink.yield($0) }
        }
    }

    public func write(_ line: SecretBytes, done: @escaping @Sendable (Bool) -> Void) {
        writer.async { [output, open] in
            let went = open.withLock { $0 } && line.withBytes { PipeTransport.writeAll($0, to: output) }
            line.wipe()
            done(went)
        }
    }

    private static func writeAll(_ bytes: UnsafeRawBufferPointer, to output: Int32) -> Bool {
        guard let base = bytes.baseAddress else { return true }
        var done = 0
        while done < bytes.count {
            let went = Darwin.write(output, base + done, bytes.count - done)
            if went < 0 && errno == EINTR { continue }
            if went <= 0 { return false }
            done += went
        }
        return true
    }

    public func close() {
        let first = open.withLock { isOpen in
            defer { isOpen = false }
            return isOpen
        }
        guard first else { return }
        // after what is being written now, never in the middle of it
        writer.async { [output] in _ = Darwin.close(output) }
    }

    public func interrupt() {
        onInterrupt()
        close()
    }

    deinit {
        if open.withLock({ $0 }) { _ = Darwin.close(output) }
    }
}
