import Foundation
import XCTest
@testable import GrinSightKit

/// A wallet process that is not there: it answers by the method's name, keeps
/// what it was asked, and can fall silent, stop or refuse to read.
final class FakeHost: HostTransport, @unchecked Sendable {
    enum Answer: Sendable {
        case result(JSONValue)
        case refusal(String, reason: String = "")
        /// The line is taken and never answered.
        case silence
        /// The wallet ends instead of answering.
        case end
        /// The wallet does not even read the line.
        case unread
    }

    let lines: AsyncStream<SecretBytes>
    private let sink: AsyncStream<SecretBytes>.Continuation
    private let lock = NSLock()
    private var questions: [(method: String, params: JSONValue)] = []
    private var stopped = 0
    private var closings = 0
    private let answer: @Sendable (String, JSONValue) -> Answer

    init(_ answer: @escaping @Sendable (String, JSONValue) -> Answer) {
        self.answer = answer
        (lines, sink) = AsyncStream.makeStream(of: SecretBytes.self, bufferingPolicy: .unbounded)
    }

    var asked: [String] { lock.withLock { questions.map(\.method) } }
    var interrupts: Int { lock.withLock { stopped } }
    var closed: Int { lock.withLock { closings } }
    func params(_ method: String) -> [JSONValue] { lock.withLock { questions.filter { $0.method == method }.map(\.params) } }

    func write(_ line: SecretBytes, done: @escaping @Sendable (Bool) -> Void) {
        let text = line.withBytes { String(decoding: $0, as: UTF8.self) }
        line.wipe()
        guard text.hasSuffix("\n"), let request = try? JSONValue(parsing: Data(text.utf8)), let method = request["method"].string else {
            XCTFail("not one line of JSON")
            return done(false)
        }
        lock.withLock { questions.append((method, request["params"])) }
        let id = request["id"]
        switch answer(method, request["params"]) {
        case .result(let value):
            done(true)
            say(["jsonrpc": "2.0", "id": id, "result": value])
        case .refusal(let name, let reason):
            done(true)
            say(["jsonrpc": "2.0", "id": id, "error": ["code": -32011, "message": "refused", "data": ["kind": .string(name), "reason": .string(reason)]]])
        case .silence: done(true)
        case .end:
            done(true)
            sink.finish()
        case .unread: break
        }
    }

    func say(_ message: JSONValue) {
        guard let data = try? message.encoded() else { return XCTFail("cannot be written") }
        sink.yield(data.withUnsafeBytes { SecretBytes(copying: $0) })
    }

    func close() {
        lock.withLock { closings += 1 }
        sink.finish()
    }

    func interrupt() {
        lock.withLock { stopped += 1 }
        sink.finish()
    }
}

/// `take` is true so many times.
final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var left: Int
    init(_ times: Int) { left = times }
    func take() -> Bool {
        lock.withLock {
            left -= 1
            return left >= 0
        }
    }
}

/// The error of an async call that has to fail.
func failure<Value>(_ work: () async throws -> Value, file: StaticString = #filePath, line: UInt = #line) async -> HostError? {
    do {
        _ = try await work()
        XCTFail("it did not fail", file: file, line: line)
        return nil
    } catch { return error as? HostError }
}

func connected(_ host: FakeHost) async -> HostClient {
    let client = HostClient(transport: host)
    await client.start()
    return client
}

func fixture(_ name: String) throws -> JSONValue {
    let url = try XCTUnwrap(Bundle.module.url(forResource: name, withExtension: "json", subdirectory: "Fixtures"))
    return try JSONValue(parsing: Data(contentsOf: url))
}
