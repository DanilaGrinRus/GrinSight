import XCTest
@testable import GrinSightKit

final class HostClientTests: XCTestCase {
    func testAnswersFindTheirQuestionsAndUnknownFieldsDoNoHarm() async throws {
        let host = FakeHost { method, params in
            method == "host.status" ? .result(["profile": "locked", "a_field_of_tomorrow": ["x": [1, 2]]]) : .result(["said": params["say"]])
        }
        let client = await connected(host)
        async let first = client.call("host.status")
        async let second = client.call("host.echo", ["say": "два"])
        let (status, echo) = try await (first, second)
        XCTAssertEqual(status["profile"].string, "locked")
        XCTAssertEqual(echo["said"].string, "два")
        XCTAssertTrue(status["not_there"]["at_all"].isNull)
        let left = await client.waitingCalls
        XCTAssertEqual(left, 0)
    }

    func testARefusalKeepsItsNameAndReason() async {
        let host = FakeHost { _, _ in .refusal("fee_shortfall", reason: "5") }
        let client = await connected(host)
        let error = await failure { try await client.call("paycore.send.quote") }
        XCTAssertEqual(error, .refused(name: "fee_shortfall", code: -32011, reason: "5"))
        XCTAssertEqual(HostClient.hostErrorName(-32043), "wrong_password")
    }

    func testALateAnswerIsNotAnAnswerAndNothingIsAskedTwice() async throws {
        let host = FakeHost { method, _ in method == "slow" ? .silence : .result("ok") }
        let client = await connected(host)
        let error = await failure { try await client.call("slow", wait: .custom(.milliseconds(50))) }
        XCTAssertEqual(error, .timeout)
        host.say(["jsonrpc": "2.0", "id": 1, "result": "late"])
        // the connection goes on, and the late answer reached nobody
        let next = try await client.call("quick")
        XCTAssertEqual(next, "ok")
        XCTAssertEqual(host.asked, ["slow", "quick"])
        XCTAssertEqual(host.interrupts, 0)
    }

    func testTheEndOfTheWalletEndsEveryWait() async {
        let host = FakeHost { method, _ in method == "last" ? .end : .silence }
        let client = await connected(host)
        async let waiting = failure { try await client.call("first") }
        while host.asked.isEmpty { await Task.yield() }
        async let last = failure { try await client.call("last") }
        let errors = await [waiting, last]
        XCTAssertEqual(errors, [.gone, .gone])
        let after = await failure { try await client.call("again") }
        XCTAssertEqual(after, .gone)
        let closed = await client.isClosed
        XCTAssertTrue(closed)
    }

    func testALineTheWalletDoesNotReadEndsTheConnection() async {
        let host = FakeHost { _, _ in .unread }
        let client = await connected(host)
        async let stuck = failure { try await client.call("stuck", wait: .custom(.milliseconds(80))) }
        while host.asked.isEmpty { await Task.yield() }
        async let behind = failure { try await client.call("behind") }
        let errors = await [stuck, behind]
        XCTAssertEqual(errors, [.timeout, .gone])
        XCTAssertEqual(host.asked, ["stuck"], "nothing follows a line written half")
        XCTAssertEqual(host.interrupts, 1)
    }

    func testTheQueueIsBounded() async {
        let host = FakeHost { _, _ in .unread }
        let client = await connected(host)
        let waits = (0...HostClient.writeQueue).map { _ in Task { try? await client.call("filling", wait: .custom(.seconds(2))) } }
        while await client.waitingCalls <= HostClient.writeQueue { await Task.yield() }
        let error = await failure { try await client.call("one more") }
        XCTAssertEqual(error, .timeout)
        await client.close()
        for wait in waits { _ = await wait.value }
        XCTAssertEqual(host.closed, 1)
    }

    func testARequestTheWalletWouldNotReadIsNotSent() async {
        let host = FakeHost { _, _ in .result("ok") }
        let client = await connected(host)
        let error = await failure { try await client.call("paycore.slate.read", ["slate": .string(String(repeating: "a", count: HostClient.maxRequest))]) }
        XCTAssertEqual(error?.name, "request_too_long")
        XCTAssertEqual(host.asked, [])
    }

    func testASecretIsWrittenIntoTheLineAndNowhereElse() async throws {
        let hard = "па\"роль\\ с\nпереносом \u{01}"
        let secret = SecretBytes(hard)
        let line = try HostClient.request(id: 7, method: "host.unlock", params: ["password": "an old value", "setup_pending": false],
                                          secrets: [Secret("password", secret), Secret("words", SecretBytes("a b"))])
        let text = line.withBytes { String(decoding: $0, as: UTF8.self) }
        XCTAssertTrue(text.hasSuffix("}}\n") && text.dropLast().allSatisfy { $0 != "\n" })
        let read = try JSONValue(parsing: Data(text.utf8))
        XCTAssertEqual(read["params"], ["password": .string(hard), "setup_pending": false, "words": "a b"])
        XCTAssertEqual(read["id"].uint, 7)
        line.wipe()
        XCTAssertTrue(line.isEmpty)
        let empty = try HostClient.request(id: 8, method: "host.unlock", params: [:], secrets: [Secret("password", secret)])
        XCTAssertEqual(try JSONValue(parsing: Data(empty.withBytes { [UInt8]($0) }))["params"], ["password": .string(hard)])
    }

    func testNotesComeInOrderAndTellWhatWasDropped() async {
        let host = FakeHost { _, _ in .silence }
        let client = await connected(host)
        host.say(["jsonrpc": "2.0", "method": "paycore.event", "params": ["source": "events", "event": ["kind": "message"]]])
        host.say(["jsonrpc": "2.0", "method": "a.note.of.tomorrow", "params": [:]])
        host.say(["jsonrpc": "2.0", "method": "host.events_dropped", "params": ["count": 3]])
        await Task.yield()
        var heard: [HostNote] = []
        for await note in client.notes {
            heard.append(note)
            if heard.count == 2 { break }
        }
        XCTAssertEqual(heard, [.event(source: "events", ["kind": "message"]), .dropped(3)])
    }

    func testLinesAreCutWhereTheyEnd() {
        var splitter = LineSplitter(limit: 8)
        var lines: [String] = []
        for part in ["ab", "c\nde", "f\n\n", "123456789", "0\nlast\n", "rest"] {
            Data(part.utf8).withUnsafeBytes { bytes in
                splitter.feed(bytes) { line in lines.append(line.withBytes { String(decoding: $0, as: UTF8.self) }) }
            }
        }
        XCTAssertEqual(lines, ["abc", "def", "last"], "an empty line and one too long are skipped")
    }

    func testBytesAreComparedAndWiped() {
        let (one, same, other) = (SecretBytes("пароль"), SecretBytes("пароль"), SecretBytes("Пароль"))
        XCTAssertTrue(one.matches(same) && one.matches(one) && !one.matches(other))
        XCTAssertEqual(one.characters, 6)
        XCTAssertEqual(one.count, 12)
        one.wipe()
        XCTAssertTrue(one.isEmpty && !one.matches(same))
    }
}
