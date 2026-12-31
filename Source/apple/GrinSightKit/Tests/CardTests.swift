import XCTest
@testable import GrinSightKit

/// Cards, requests and the message key. The key of the fixture is the public
/// point every handbook of the curve begins with: it belongs to nobody.
final class CardTests: XCTestCase {
    private static let npub = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d"
    private static let id = String(repeating: "a1", count: 32)
    private static let link = "grinsight:contact?v=2&d=abc"

    private static let preview: JSONValue = [
        "version": 2, "network": "test", "signature_valid": true, "verified": false, "id": .string(id), "glaux": .string(String(repeating: "b2", count: 32)),
        "serial": "7", "name": "Anna", "npub": .string(npub), "relays": ["wss://relay.example"], "address": nil, "i2p": false, "has_invitation": false,
        "upgrade_required": false, "legacy": [],
    ]

    private func card(_ wallet: Wallet) async throws -> ContactCard { try await wallet.review(card: Self.link, network: .test) }

    func testACardIsAddedByTheWordOfTheOwnerAndTellsNobody() async throws {
        let host = FakeHost { method, _ in method == "host.contact_v2.preview" ? .result(Self.preview) : .result(["added": true, "queued": false]) }
        let wallet = Wallet(host: await connected(host))
        let card = try await self.card(wallet)
        XCTAssertEqual(host.asked, ["host.contact_v2.preview"], "looking at a card saves nothing")
        let added = try await wallet.add(card, sharing: false, name: nil, code: "ignored")
        XCTAssertFalse(added.queued)
        XCTAssertEqual(host.params("host.contact_v2.add"), [["confirm_add": true, "introduce": false, "name": nil, "link": .string(Self.link)]], "neither a password nor an own card")
    }

    func testTheNameIsAskedBeforeAnybodyIsAddedAndALinkIsForOne() async throws {
        let host = FakeHost { method, params in
            switch method {
            case "host.contact_v2.preview": return .result(Self.preview)
            case "host.contact_v2.add": return .result(params["name"] == nil || params["name"] == .null ? ["added": false, "state": "name"] : ["added": true, "queued": true])
            case "host.contact_v2.share": return .result(["state": "ready", "link": .string(Self.link + "&i=" + String(repeating: "x", count: 22)), "lasts": 600])
            default: return .result(["ready": true, "doubts": [], "welcomed": []])
            }
        }
        let wallet = Wallet(host: await connected(host))
        let card = try await self.card(wallet)
        let asked = try await wallet.add(card, sharing: true, name: nil, code: "")
        XCTAssertTrue(asked.asksName)
        let added = try await wallet.add(card, sharing: true, name: "Boris", code: "")
        XCTAssertFalse(added.asksName)
        XCTAssertTrue(added.queued)
        let given = try await wallet.give(inPerson: true, name: nil)
        XCTAssertEqual(given.lasts, 600)
        XCTAssertEqual(host.params("host.contact_v2.share"), [["purpose": "meeting", "name": nil]])
        let said = try await wallet.settle(Requests.Doubt(id: "r", people: [.init(key: "a", name: "Boris", held: false), .init(key: "b", name: nil, held: true)], many: false), nil)
        XCTAssertTrue(said.doubts.isEmpty)
        XCTAssertEqual(host.params("host.chat_requests").last, ["action": "whose", "id": "r", "who": "nobody", "shown": 2])
    }

    func testADecisionIsBoundToItsRequestAndALostOneIsNotAYes() async throws {
        let introduction = Requests.Introduction(id: "r", isReply: false, name: "Anna")
        let cases: [(JSONValue, Bool)] = [(["accepted": true], true), (["accepted": false], false), ([:], false)]
        for (answer, good) in cases {
            let host = FakeHost { method, _ in method == "host.contact_v2.preview" ? .result(Self.preview) : .result(answer) }
            let wallet = Wallet(host: await connected(host))
            let card = try await self.card(wallet)
            let said = try? await wallet.decide(introduction, card: card, name: nil, accept: true, upgrade: true, linking: false, password: nil)
            XCTAssertEqual(said != nil, good)
            let params = try XCTUnwrap(host.params("host.contact_v2.decide").first)
            XCTAssertEqual(params["id"], "r")
            XCTAssertTrue(params["password"].isNull, "the open window is enough")
            XCTAssertEqual(params["confirm_upgrade"], false, "no upgrade is agreed to where none is asked for")
        }
    }

    func testTheVerdictIsOnTheWordsThatWereShown() async throws {
        let words = ["able", "acid", "also", "area", "army", "away"]
        let host = FakeHost { method, _ in method.hasSuffix(".words") ? .result(["words": .array(words.map(JSONValue.string))]) : .result(["checked": false]) }
        let wallet = Wallet(host: await connected(host))
        let shown = try await wallet.personWords(Self.id, password: SecretBytes("p"))
        try await wallet.compared(Self.id, words: shown, match: false, password: SecretBytes("p"))
        XCTAssertEqual(host.params("host.contact_v2.compare").first?["words"], .array(words.map(JSONValue.string)))
        // the wallet did not mark it: that is not a match
        do {
            try await wallet.compared(Self.id, words: shown, match: true, password: SecretBytes("p"))
            XCTFail("the wallet did not mark the words, but the window took them for a match")
        } catch {}
    }

    func testAMoveOfNobodyIsNotSigned() async throws {
        let mover: @Sendable (JSONValue) -> JSONValue = { known in
            var fields = Self.preview.object ?? [:]
            fields["move"] = ["from": .string(String(repeating: "c3", count: 32)), "to": .string(Self.id), "time": 5, "known": known]
            return .object(fields)
        }
        let record = String(repeating: "r", count: 274)
        let cases: [(JSONValue, String)] = [(.null, "move_of_nobody"), (["name": "Old Anna", "checked": true], "")]
        for (known, code) in cases {
            let host = FakeHost { _, _ in .result(mover(known)) }
            let wallet = Wallet(host: await connected(host))
            do {
                let move = try await wallet.review(movedCard: Self.link, record: record, network: .test)
                XCTAssertEqual(move.contact, "Old Anna")
                XCTAssertEqual(code, "")
            } catch { XCTAssertEqual((error as? RuleError)?.code, code) }
        }
    }

    func testAChangeOfWhoMayAskNamesTheRequestsItClears() async throws {
        let id = String(repeating: "ab", count: 16)
        let host = FakeHost { _, _ in
            .result(["ready": true, "mode": "card", "incoming": [["id": .string(id), "npub": .string(Self.npub), "name": "Anna", "text": "hi", "address": ""]]])
        }
        let wallet = Wallet(host: await connected(host))
        let requests = try await wallet.requests()
        XCTAssertEqual(requests.incoming.map(\.text), ["hi"])
        _ = try await wallet.setRequests("off", clearing: requests.incoming)
        XCTAssertEqual(host.params("host.chat_requests").last?["confirmed_incoming"], [.string(id)])
        _ = try await wallet.block(contact: Self.id, peer: nil, true)
        XCTAssertEqual(host.params("host.chat_requests").last, ["action": "block-contact", "key": .string(Self.id), "peer": ""])
    }

    func testTheMessageKeyGoesBesideThePasswordAndOnlyAKeyIsShown() async throws {
        let host = FakeHost { method, _ in method == "host.identity.export" ? .result(["nsec": "something else"]) : .result(["npub": .string(Self.npub)]) }
        let wallet = Wallet(host: await connected(host))
        let shown = try? await wallet.messageKey(password: SecretBytes("p"))
        XCTAssertNil(shown)
        let now = try await wallet.bringMessageKey(SecretBytes("nsec1x"), password: SecretBytes("p"))
        XCTAssertEqual(now, Self.npub)
        XCTAssertEqual(host.params("host.identity.import"), [["password": "p", "nsec": "nsec1x"]])
    }
}
