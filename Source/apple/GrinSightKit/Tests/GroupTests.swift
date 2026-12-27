import XCTest
@testable import GrinSightKit

/// Groups are ordinary messages with a mark: this window neither shows them
/// between two people nor sends one of them twice.
final class GroupTests: XCTestCase {
    private static func key(_ byte: String) -> String { String(repeating: byte, count: 32) }
    private static let own = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d"

    private func host(_ send: @escaping @Sendable (JSONValue) -> FakeHost.Answer) -> FakeHost {
        FakeHost { method, params in
            switch method {
            case "paycore.messages.summary": return .result(["conversations": [], "group_choices": [:]])
            case "paycore.messages.list": return .result(["messages": []])
            case "paycore.messages.send": return send(params)
            default: return .result([:])
            }
        }
    }

    private func contacts() throws -> [Contact] {
        try ["02", "03"].map { byte in
            try XCTUnwrap(Contact(["key": .string(Self.key(byte)), "name": ["text": .string("n" + byte)], "raw_name": .string("n" + byte), "npub": .string("npub" + byte), "active": true]))
        }
    }

    func testANewGroupGoesToEachContactOnce() async throws {
        let host = host { _ in .result(["id": "x"]) }
        let wallet = Wallet(host: await connected(host))
        let people = try contacts()
        let talk = try await wallet.groups(GroupTalk(), own: Self.own, contacts: people)
        let keys = people.map(\.key)
        XCTAssertEqual(talk.usable, keys)
        let sent = try await wallet.createGroup(talk, name: "Friends", picked: keys, shown: keys, text: "hi")
        XCTAssertEqual(sent.missing, [])
        let asked = host.params("paycore.messages.send")
        XCTAssertEqual(asked.map { $0["key"].string }, keys)
        XCTAssertEqual(Set(asked.compactMap { $0["text"].string }).count, 1, "one message, several copies")
        XCTAssertTrue(asked.allSatisfy { $0["group_choice"].isTrue && $0["group_targets"].array.count == 2 })
    }

    func testACopyThatIsRefusedIsMissing() async throws {
        let last = Self.key("03")
        let host = host { params in params["key"].string == last ? .refusal("busy") : .result(["id": "x"]) }
        let wallet = Wallet(host: await connected(host))
        let people = try contacts()
        let keys = people.map(\.key)
        let talk = try await wallet.groups(GroupTalk(), own: Self.own, contacts: people)
        let sent = try await wallet.createGroup(talk, name: "", picked: keys, shown: keys, text: "hi")
        XCTAssertEqual(sent.missing, [last])
        XCTAssertEqual(host.params("paycore.messages.send").count, 2, "nothing is repeated by itself")
    }

    func testTicksForAnotherListOfContactsSendNothing() async throws {
        let host = host { _ in .result(["id": "x"]) }
        let wallet = Wallet(host: await connected(host))
        let people = try contacts()
        let talk = try await wallet.groups(GroupTalk(), own: Self.own, contacts: people)
        let keys = people.map(\.key)
        do {
            _ = try await wallet.createGroup(talk, name: "", picked: keys, shown: keys + [Self.key("04")], text: "hi")
            XCTFail("the list was another one")
        } catch { XCTAssertEqual((error as? RuleError)?.code, "changed") }
        XCTAssertEqual(host.params("paycore.messages.send").count, 0)
    }
}
