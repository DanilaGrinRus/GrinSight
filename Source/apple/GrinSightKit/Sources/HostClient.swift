import Foundation

/// Why a call has no result.
public enum HostError: Error, Equatable, Sendable {
    /// The wallet answered with a refusal: its stable name and its reason.
    case refused(name: String, code: Int64, reason: String)
    /// The queue was full, or no answer came in time. For anything that
    /// changes money this is **not** a refusal: the result is unknown.
    case timeout
    /// The wallet process is not running.
    case gone

    public var name: String {
        switch self {
        case .refused(let name, _, _): return name
        case .timeout: return "timeout"
        case .gone: return "gone"
        }
    }

    public var reason: String {
        if case .refused(_, _, let reason) = self { return reason }
        return ""
    }
}

/// How long an answer may take (`ui/app/src/live.rs`: QUICK, SIGN, SLOW).
public enum Wait: Sendable {
    case quick
    /// Signing may wait for the chain process before it answers.
    case sign
    /// Opening, creating and restoring work on the password for seconds.
    case slow
    case custom(Duration)

    var duration: Duration {
        switch self {
        case .quick: return .seconds(10)
        case .sign: return .seconds(60)
        case .slow: return .seconds(120)
        case .custom(let duration): return duration
        }
    }
}

/// What the wallet says without being asked. Only an occasion to ask again.
public enum HostNote: Sendable, Equatable {
    /// `paycore.event`: where it comes from, and the event itself.
    case event(source: String, JSONValue)
    /// So many notes were dropped: everything needed is asked anew.
    case dropped(UInt64)
}

/// JSON-RPC 2.0 with `grinsight-host`, one line a request and one an answer.
/// It behaves as `ui/host-link/src/lib.rs` does, with the same limits. A call
/// is never repeated here, whatever becomes of it.
public actor HostClient {
    /// Longest request the wallet reads.
    public static let maxRequest = 257 * 1024
    /// Longest answer read from the wallet.
    public static let maxLine = 8 << 20
    /// Most requests waiting to be written.
    public static let writeQueue = 32

    private struct Waiting {
        var line: SecretBytes?
        let deadline: SuspendingClock.Instant
        let timer: Task<Void, Never>
        let continuation: CheckedContinuation<JSONValue, any Error>
    }

    /// Notes in the order they came; a slow window loses the newest, never
    /// the order, and asks for the state anew.
    public nonisolated let notes: AsyncStream<HostNote>

    private let transport: any HostTransport
    private let noteSink: AsyncStream<HostNote>.Continuation
    private var reader: Task<Void, Never>?
    private var isOpen = true
    private var next: UInt64 = 1
    private var outbox: [UInt64] = []
    private var writing: UInt64?
    private var pending: [UInt64: Waiting] = [:]

    public init(transport: any HostTransport) {
        self.transport = transport
        (notes, noteSink) = AsyncStream.makeStream(of: HostNote.self, bufferingPolicy: .bufferingOldest(256))
    }

    /// Starts reading the answers. Once.
    public func start() {
        guard reader == nil else { return }
        let lines = transport.lines
        reader = Task.detached { [self] in
            for await line in lines { await received(line) }
            await ended()
        }
    }

    public var isClosed: Bool { !isOpen }
    public var waitingCalls: Int { pending.count }

    public func call(_ method: String, _ params: JSONValue = [:], secrets: [Secret] = [], wait: Wait = .quick) async throws -> JSONValue {
        guard isOpen else { throw HostError.gone }
        guard outbox.count < Self.writeQueue else { throw HostError.timeout }
        let id = next
        next += 1
        let line = try Self.request(id: id, method: method, params: params, secrets: secrets)
        guard line.count <= Self.maxRequest else {
            line.wipe()
            throw HostError.refused(name: "request_too_long", code: 0, reason: "")
        }
        let deadline = SuspendingClock.now.advanced(by: wait.duration)
        return try await withCheckedThrowingContinuation { continuation in
            let timer = Task.detached { [self] in
                do { try await Task.sleep(until: deadline, clock: .suspending) } catch { return }
                await expired(id)
            }
            pending[id] = Waiting(line: line, deadline: deadline, timer: timer, continuation: continuation)
            outbox.append(id)
            pump()
        }
    }

    /// Closes the wallet's input. The wallet locks the profile and ends.
    public func close() {
        shut()
        transport.close()
    }

    // ----- writing

    private func pump() {
        while isOpen, writing == nil, !outbox.isEmpty {
            let id = outbox.removeFirst()
            guard var waiting = pending[id], let line = waiting.line else { continue }
            if SuspendingClock.now >= waiting.deadline {
                line.wipe()
                finish(id, .failure(HostError.timeout))
                continue
            }
            waiting.line = nil
            pending[id] = waiting
            writing = id
            transport.write(line) { [self] went in
                Task.detached { await self.wrote(went) }
            }
        }
    }

    private func wrote(_ went: Bool) {
        writing = nil
        if went { return pump() }
        let wasOpen = isOpen
        shut()
        if wasOpen { transport.interrupt() }
    }

    private func expired(_ id: UInt64) {
        guard pending[id] != nil else { return }
        let half = writing == id
        finish(id, .failure(HostError.timeout))
        if half, isOpen {
            // the wallet does not take its line: nothing else can follow it
            shut()
            transport.interrupt()
        }
    }

    // ----- reading

    private func received(_ line: SecretBytes) {
        let parsed = line.withBytes { bytes -> JSONValue? in
            guard let base = bytes.baseAddress else { return nil }
            let data = Data(bytesNoCopy: UnsafeMutableRawPointer(mutating: base), count: bytes.count, deallocator: .none)
            return try? JSONValue(parsing: data)
        }
        line.wipe()
        guard isOpen, let message = parsed, message.isObject else { return }
        if let id = message["id"].uint {
            finish(id, Self.outcome(message))
        } else if let method = message["method"].string {
            let params = message["params"]
            switch method {
            case "paycore.event": noteSink.yield(.event(source: params["source"].string ?? "", params["event"]))
            case "host.events_dropped": noteSink.yield(.dropped(params["count"].uint ?? 0))
            default: break
            }
        }
    }

    private func ended() {
        let half = isOpen && writing != nil
        shut()
        if half { transport.interrupt() }
    }

    private func finish(_ id: UInt64, _ result: Result<JSONValue, any Error>) {
        guard let waiting = pending.removeValue(forKey: id) else { return }
        waiting.line?.wipe()
        waiting.timer.cancel()
        waiting.continuation.resume(with: result)
    }

    private func shut() {
        guard isOpen else { return }
        isOpen = false
        outbox.removeAll()
        for id in pending.keys.sorted() { finish(id, .failure(HostError.gone)) }
        noteSink.finish()
    }

    // ----- the form of a line

    /// The secrets are written straight into the line, last among the
    /// parameters, and the line is wiped after it is written.
    static func request(id: UInt64, method: String, params: JSONValue, secrets: [Secret]) throws -> SecretBytes {
        guard var fields = params.object else { throw HostError.refused(name: "invalid_params", code: 0, reason: "") }
        for secret in secrets { fields[secret.field] = nil }
        let head = try JSONValue.object([
            "id": .unsigned(id), "jsonrpc": "2.0", "method": .string(method), "params": .object(fields),
        ]).encoded()
        // `head` ends with "}}": the parameters and the request
        guard head.suffix(2).elementsEqual([UInt8(ascii: "}"), UInt8(ascii: "}")]) else {
            throw HostError.refused(name: "invalid_params", code: 0, reason: "")
        }
        let room = secrets.reduce(head.count + 1) { $0 + 6 * ($1.field.utf8.count + $1.bytes.count) + 6 }
        let line = SecretBytes(capacity: room)
        head.dropLast(2).withUnsafeBytes { line.append($0) }
        var first = fields.isEmpty
        for secret in secrets {
            line.append(first ? "\"" : ",\"")
            first = false
            line.append(secret.field)
            line.append("\":\"")
            secret.bytes.withBytes { line.appendEscaped($0) }
            line.append("\"")
        }
        line.append("}}\n")
        return line
    }

    static func outcome(_ message: JSONValue) -> Result<JSONValue, any Error> {
        let error = message["error"]
        guard error.isObject else { return .success(message["result"]) }
        var code: Int64 = 0
        if case .integer(let value) = error["code"] { code = value }
        let data = error["data"]
        let name = data["name"].string ?? data["kind"].string ?? hostErrorName(code)
        return .failure(HostError.refused(name: name, code: code, reason: data["reason"].filled ?? error["message"].string ?? ""))
    }

    /// Names of the host's own error codes (`paycore/host/README.md`).
    static func hostErrorName(_ code: Int64) -> String {
        switch code {
        case -32040: return "locked"
        case -32041: return "no_profile"
        case -32042: return "profile_exists"
        case -32043: return "wrong_password"
        case -32044: return "guard"
        case -32045: return "already_unlocked"
        case -32046: return "bad_mnemonic"
        case -32047: return "no_journal"
        case -32048: return "profile_damaged"
        case -32049: return "profile_io"
        case -32050: return "busy"
        case -32052: return "profile_busy"
        case -32053: return "new_password_too_short"
        case -32601: return "unsupported"
        default: return ""
        }
    }
}

extension SecretBytes {
    func append(_ text: String) {
        var text = text
        text.withUTF8 { append(UnsafeRawBufferPointer($0)) }
    }

    /// The inside of a JSON text, byte by byte: no copy of a secret is made.
    func appendEscaped(_ bytes: UnsafeRawBufferPointer) {
        let digits = [UInt8]("0123456789abcdef".utf8)
        for byte in bytes {
            switch byte {
            case UInt8(ascii: "\""): append("\\\"")
            case UInt8(ascii: "\\"): append("\\\\")
            case 0..<0x20:
                append("\\u00")
                let pair = [digits[Int(byte >> 4)], digits[Int(byte & 15)]]
                pair.withUnsafeBytes { append($0) }
            default:
                withUnsafeBytes(of: byte) { append($0) }
            }
        }
    }
}
