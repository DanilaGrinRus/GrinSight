import XCTest
@testable import GrinSightKit

/// The contact book: what is sealed, what comes back, and that a failure in the
/// middle says what was done.
final class BookTests: XCTestCase {
    private static let npub = "npub10xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqpkge6d"
    private static let key = String(repeating: "a", count: 64)

    private func contact() throws -> Contact {
        try XCTUnwrap(Contact(["key": .string(Self.key), "name": ["text": "Ada"], "raw_name": "Ada", "npub": .string(Self.npub), "active": true]))
    }

    private static func answers(_ method: String, _ params: JSONValue) -> FakeHost.Answer {
        switch method {
        case "paycore.contacts.list": return .result(["contacts": [["key": .string(key), "chat_only": false]]])
        case "paycore.messages.list": return .result(["messages": [["id": .string(String(repeating: "b", count: 64)), "dir": "in", "at": 5, "text": "hello"]]])
        case "host.book.seal": return .result(["piece": "sealed"])
        case "paycore.identity.get": return .result(["npub": "npub1own"])
        case "paycore.contacts.add": return .result(["added": true])
        case "paycore.messages.archive": return .result(["added": 1])
        default: return .refusal("unexpected")
        }
    }

    func testABookGoesOutAndComesBack() async throws {
        let host = FakeHost(Self.answers)
        let wallet = Wallet(host: await connected(host))
        let ada = try contact()
        let file = try await wallet.book(contacts: [ada], own: nil, payments: [:], network: .main, password: nil)
        XCTAssertEqual(ContactBook.isSealed(file), false)
        let taken = try await wallet.take(book: file, password: nil, walletPassword: nil, shown: [], network: .main, unnamed: "Contact {}")
        XCTAssertEqual([UInt64(taken.added), taken.messages], [1, 1])
        XCTAssertNil(taken.key)
        let sealed = try await wallet.book(contacts: [ada], own: nil, payments: nil, network: .main, password: SecretBytes("p"))
        XCTAssertEqual(ContactBook.isSealed(sealed), true)
        XCTAssertEqual(host.params("host.book.seal").first?["password"], "p")
    }

    func testAFailureInTheMiddleSaysWhatWasDone() async throws {
        let host = FakeHost(Self.answers)
        let wallet = Wallet(host: await connected(host))
        let file = try await wallet.book(contacts: [try contact()], own: nil, payments: [:], network: .main, password: nil)
        let stopping = FakeHost { method, params in method == "paycore.messages.archive" ? .refusal("busy") : Self.answers(method, params) }
        do {
            _ = try await Wallet(host: await connected(stopping)).take(book: file, password: nil, walletPassword: nil, shown: [], network: .main, unnamed: "Contact {}")
            XCTFail("the wallet was busy")
        } catch let stopped as ContactBook.Stopped {
            XCTAssertEqual(stopped.taken.added, 1)
            XCTAssertEqual((stopped.why as? HostError)?.name, "busy")
        }
    }

    func testTwoAddressesAreNotOnePerson() async throws {
        let host = FakeHost { _, _ in .result([:]) }
        let one = try XCTUnwrap(Contact(["key": "a", "address_key": "1"]))
        let other = try XCTUnwrap(Contact(["key": "b", "address_key": "2", "glaux": true]))
        do {
            try await Wallet(host: await connected(host)).link(one, other, true)
            XCTFail("the addresses differ")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("other_address")) }
        XCTAssertEqual(host.asked, [])
    }

    private func person(_ key: String, _ more: [String: JSONValue] = [:]) throws -> Contact {
        var fields: [String: JSONValue] = ["key": .string(key), "raw_name": "Ada", "reads": "ada", "name": ["text": "Ada"], "active": true]
        fields.merge(more) { $1 }
        return try XCTUnwrap(Contact(.object(fields)))
    }

    func testAPaymentKeptFromGlauxMailGoesToTheLinkedEntry() throws {
        let mail = try person("g", ["glaux": true, "linked_key": "n"])
        let nostr = try person("n", ["linked_key": "g"])
        let both = [mail, nostr]
        XCTAssertEqual(mail.payee(in: both, mailPays: true)?.key, "g")
        XCTAssertEqual(mail.payee(in: both, mailPays: false)?.key, "n")
        XCTAssertEqual(nostr.payee(in: both, mailPays: false)?.key, "n")
        XCTAssertNil(mail.payee(in: [mail, try person("n", ["active": false])], mailPays: false))
        XCTAssertNil(try person("g", ["glaux": true]).payee(in: both, mailPays: false))
    }

    func testARequestTakesTheSpareWayAndNeverALeftAddress() throws {
        let address: JSONValue = ["full": "tgrin1example", "key": "1"]
        let nostr = try person("n", ["linked_key": "g"])
        let linked = try person("g", ["glaux": true, "linked_key": "n", "address": address])
        // the linked channel comes before a text passed on by hand
        XCTAssertEqual(linked.asked(in: [linked, nostr], mailPays: false), .chat(nostr))
        XCTAssertEqual(linked.asked(in: [linked, nostr], mailPays: true), .chat(linked))
        let alone = try person("g", ["glaux": true, "address": address])
        XCTAssertEqual(alone.asked(in: [alone], mailPays: false), .address(try XCTUnwrap(alone.address)))
        let moved = try person("g", ["glaux": true, "address": address, "left_address": true])
        XCTAssertEqual(moved.asked(in: [moved], mailPays: false), .refused("left_address"))
        let bare = try person("g", ["glaux": true])
        XCTAssertEqual(bare.asked(in: [bare], mailPays: false), .refused("mail_payments_off"))
        // for anyone only when nobody was picked, never because the picked one is gone
        XCTAssertNil(Contact.asked(nil, in: [bare], mailPays: true))
        XCTAssertEqual(Contact.asked("gone", in: [bare], mailPays: true), .refused("no_contact"))
        XCTAssertEqual(Contact.asked("g", in: [bare], mailPays: true), .chat(bare))
        let silent = try person("n", ["active": false, "address": address, "left_address": true])
        XCTAssertEqual(silent.asked(in: [silent], mailPays: true), .refused("left_address"))
    }

    /// Whom each of the contacts is offered, in their order. The list is always
    /// the whole book, with the asked one in it, as the window has it.
    private func offered(_ book: [Contact]) -> [String?] { book.map { $0.alike(in: book)?.key } }

    func testTwoEntriesThatReadAlikeAreAskedAbout() throws {
        let nostr = try person("n")
        let mail = try person("g", ["glaux": true])
        XCTAssertEqual(offered([nostr, mail]), ["g", "n"])
        // the same address is enough, and another one contradicts the name
        let here = try person("n", ["address_key": "1"])
        XCTAssertEqual(offered([here, try person("g", ["glaux": true, "raw_name": "Eve", "reads": "eve", "address_key": "1"])]), ["g", "n"])
        XCTAssertEqual(offered([here, try person("g", ["glaux": true, "address_key": "2"])]), [nil, nil])
        // two on either side: nobody is offered anything
        XCTAssertEqual(offered([nostr, mail, try person("h", ["glaux": true])]), [nil, nil, nil])
        XCTAssertEqual(offered([nostr, try person("m"), mail]), [nil, nil, nil])
        // joined already, silent, moved away, or of the same kind
        XCTAssertEqual(offered([nostr, try person("g", ["glaux": true, "linked_key": "x"])]), [nil, nil])
        XCTAssertEqual(offered([nostr, try person("g", ["glaux": true, "active": false])]), [nil, nil])
        XCTAssertEqual(offered([nostr, try person("g", ["glaux": true, "left_address": true])]), [nil, nil])
        XCTAssertEqual(offered([nostr, try person("m")]), [nil, nil])
    }

    /// The names go through the rule of the other windows: letters of another
    /// alphabet, case, accents and hidden signs make no second person.
    func testLookAlikeLettersReadAsOneName() throws {
        for (other, asked) in [("ADA ", true), ("\u{0410}d\u{0430}", true), ("\u{00c1}da", true), ("A\u{200b}da", true), ("Adam", false), ("", false)] {
            let rows = try Rules.call("view.contacts", ["network": "test", "contacts": [
                ["key": "n", "name": "Ada", "channel_active": true],
                ["key": "g", "name": .string(other), "transport": "glaux", "channel_active": true, "needs_signed_invite": false],
            ]])
            let book = rows.array.compactMap(Contact.init)
            XCTAssertEqual(offered(book), asked ? ["g", "n"] : [nil, nil], other)
        }
    }

    func testAMeasurementNamesNoSecret() {
        let line = "obfs4 192.0.2.7:443 0123456789ABCDEF0123456789ABCDEF01234567 cert=secret iat-mode=0"
        XCTAssertEqual(Measure.bridges(TorCheck.Choice(way: .own, lines: line)).map(\.label), ["obfs4 · 192.0.2.7:443"])
        XCTAssertEqual(Measure.state(["phase": "relays", "rows": [["url": "wss://a", "ms": 12], ["url": "wss://b", "ms": .null]]]),
                       .relays([Measure.RelayTime(url: "wss://a", milliseconds: 12), Measure.RelayTime(url: "wss://b", milliseconds: nil)]))
        XCTAssertEqual(Rules.listingIcons().count, 40)
    }
}
