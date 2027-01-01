import Foundation

/// GlauxMail: messages and payments straight between two wallets, over I2P or
/// by IP, agreed on with a signed invitation.
public struct Mail: Sendable, Equatable {
    /// I2P alone never falls back to an IP address.
    public enum Route: String, Sendable, CaseIterable { case auto, i2p, direct }

    public let route: Route
    /// It receives now.
    public let enabled: Bool
    /// The owner switched it on; it may still not receive.
    public let configured: Bool
    /// The address is found by the wallet itself.
    public let auto: Bool
    public let i2p: String
    /// `off`, `starting`, `ready`, `unavailable`, `error`, `key_error`.
    public let i2pState: String
    public let canInvite: Bool
    /// `searching`, `public`, `router`, `ipv6`, `local`, `none`.
    public let reach: String
    public let carrierNat: Bool
    public let also: String
    public let punch: String
    public let stun: String
    public let listen: String
    public let advertise: String
    public let invite: String?
    public let destinations: String?
    public let expires: Date?
    /// `no_connection`, `no_receipt`, `other`.
    public let problem: String
    public let detail: String
    public let inbox: String
    public let damaged: Bool
    /// Two contacts name one encryption key: one of them is not reached.
    public let sharedKey: Bool
    /// The wallet goes over Tor, and the owner agreed to connect beside it.
    public let torRoute: Bool
    public let besideTor: Bool


    init(_ read: JSONValue) {
        route = Route(rawValue: read["route"].string ?? "") ?? .direct
        enabled = read["enabled"].isTrue
        configured = read["configured"].isTrue
        auto = read["auto"].isTrue
        i2p = read["i2p"].string ?? ""
        i2pState = read["i2p_state"].string ?? "off"
        canInvite = read["can_invite"].isTrue
        reach = read["reach"].string ?? ""
        carrierNat = read["carrier_nat"].isTrue
        also = read["also"].string ?? ""
        punch = read["punch"].string ?? ""
        stun = read["stun"].string ?? ""
        listen = read["listen"].string ?? ""
        advertise = read["advertise"].string ?? ""
        invite = read["invite"].filled
        destinations = read["destinations"].filled
        expires = read["expires"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }
        problem = read["problem"].string ?? ""
        detail = read["detail"].string ?? ""
        inbox = read["inbox"].string ?? ""
        damaged = read["damaged"].isTrue
        sharedKey = read["shared_key"].isTrue
        torRoute = read["tor_route"].isTrue
        besideTor = read["beside_tor"].isTrue
    }

    /// An invitation made just now.
    public struct Issued: Sendable, Equatable {
        public let card: String
        public let destinations: String?
        public let expires: Date
    }

    /// One that is still good, without its text.
    public struct Given: Sendable, Equatable {
        public let issued: Date
        public let expires: Date
        public let fromBoard: Bool
    }

    /// What a contact's invitation holds, checked by the wallet. The code is
    /// compared with the contact before saving.
    public struct Review: Sendable, Equatable {
        let invite: String
        let key: String
        /// The contact it renews, if there is one.
        let expected: String
        public let code: String
        public let endpoint: String
        public let direct: String?
        public let previous: String?
        public let previousDirect: String?
        public let withoutExpiry: Bool
        public var renews: Bool { !expected.isEmpty }
    }

    public static func isInvitation(_ text: String) -> Bool { (try? Rules.call("mail.invitation", ["text": .string(text)]))?.isTrue ?? false }

    /// The name a channel is saved under beside the contact it came from.
    public static func name(beside name: String) -> String { (try? Rules.call("mail.name", ["name": .string(name)]))?.string ?? name }

    /// The wallet's reason as a code; empty for one that is new.
    public static func refusal(_ reason: String) -> String { (try? Rules.call("mail.refusal", ["reason": .string(reason)]))?.string ?? "" }
}

extension Wallet {
    public func mail() async throws -> Mail { Mail(try Rules.call("mail.status", ["status": try await host.call("host.glaux.status")])) }

    /// GlauxMail over I2P is on where nobody has chosen yet. The helper looks
    /// once more, so a choice made meanwhile stays. True: nothing is left to do.
    public func startMailOnce() async -> Bool {
        guard let status = try? await host.call("host.glaux.status"),
              let params = try? Rules.call("mail.first", ["status": status]) else { return false }
        guard params.object != nil else { return true }
        return (try? await host.call("host.glaux.configure", params)) != nil
    }

    /// `besideTor`: the owner agreed that contacts see the address of this
    /// computer although the wallet uses Tor.
    public func configureMail(_ on: Bool, route: Mail.Route, listen: String, advertise: String, besideTor: Bool) async throws -> Mail {
        var params = try Rules.call("mail.configure", ["route": .string(route.rawValue), "enabled": .bool(on), "listen": .string(listen), "advertise": .string(advertise)]).object ?? [:]
        if on && besideTor && route != .i2p { params["beside_tor"] = true }
        return Mail(try Rules.call("mail.status", ["status": try await host.call("host.glaux.configure", .object(params))]))
    }

    public func saveStun(_ servers: String) async throws -> Mail {
        Mail(try Rules.call("mail.status", ["status": try await host.call("host.glaux.stun", ["servers": .string(servers.trimmingCharacters(in: .whitespacesAndNewlines))])]))
    }

    /// Good for 1, 7 or 30 days, and only on the route that was on the screen.
    public func issueInvitation(days: Int64, route: Mail.Route) async throws -> Mail.Issued {
        let reply = try await host.call("host.glaux.issue", ["days": .integer(days), "expected_route": .string(route.rawValue)])
        guard let card = reply["invite"].filled, let expires = reply["expires"].uint else { throw RuleError("invitation") }
        let destinations = try Rules.call("mail.issued", ["card": .string(card), "route": .string(route.rawValue)]).filled
        return Mail.Issued(card: card, destinations: destinations, expires: Date(timeIntervalSince1970: TimeInterval(expires)))
    }

    public func invitations() async throws -> [Mail.Given] {
        let list = try await host.call("host.glaux.invitations")["invitations"]
        return try Rules.call("mail.invitations", ["list": list]).array.compactMap { row in
            guard let issued = row["issued"].uint, let expires = row["expires"].uint else { return nil }
            return Mail.Given(issued: Date(timeIntervalSince1970: TimeInterval(issued)), expires: Date(timeIntervalSince1970: TimeInterval(expires)), fromBoard: row["source"].string == "board")
        }
    }

    /// Files of the inbox that fail their check are put aside, with a copy.
    public func archiveDamagedMail() async throws { _ = try await host.call("host.glaux.archive_damaged", wait: .sign) }

    /// `contact`: only an invitation of this very contact is taken.
    public func review(invitation: String, of contact: Contact?) async throws -> Mail.Review {
        let invite = invitation.trimmingCharacters(in: .whitespacesAndNewlines)
        guard Mail.isInvitation(invite) else { throw RuleError("unsigned") }
        var params: [String: JSONValue] = ["invite": .string(invite)]
        if let contact { params["expected_key"] = .string(contact.key) }
        let reply = try await host.call("host.glaux.preview", .object(params))
        let read = try Rules.call("mail.review", ["reply": reply, "expected": .string(contact?.key ?? "")])
        guard let key = read["key"].filled, let code = read["code"].filled, let endpoint = read["endpoint"].filled else { throw RuleError("invitation") }
        return Mail.Review(invite: invite, key: key, expected: contact?.key ?? "", code: code, endpoint: endpoint, direct: read["direct"].filled,
                           previous: read["previous"].filled, previousDirect: read["previous_direct"].filled, withoutExpiry: read["without_expiry"].isTrue)
    }

    /// One that came in a conversation: of somebody new, or of a contact that
    /// is saved already and then renewed.
    public func review(received invitation: String, contacts: [Contact]) async throws -> (review: Mail.Review, contact: Contact?) {
        do { return (try await review(invitation: invitation, of: nil), nil) } catch let error as HostError {
            guard case .refused(_, _, let reason) = error, Mail.refusal(reason) == "existing" else { throw error }
            for contact in contacts where contact.isGlaux {
                if let found = try? await review(invitation: invitation, of: contact) { return (found, contact) }
            }
            throw error
        }
    }

    /// Saves what was reviewed, with the very addresses that were shown.
    public func save(_ review: Mail.Review, name: String) async throws {
        var params: [String: JSONValue] = ["invite": .string(review.invite), "name": .string(name), "endpoint": .string(review.endpoint)]
        if !review.expected.isEmpty { params["expected_key"] = .string(review.expected) }
        if let direct = review.direct { params["direct_endpoint"] = .string(direct) }
        guard try await host.call("host.glaux.add", .object(params))["key"].string == review.key else { throw RuleError("not_confirmed") }
    }

    /// Lets GlauxMail connect again beside a route over Tor that paused it.
    public func resumeMail(from current: Connection) async throws -> Connection {
        guard let revision = current.revision, current.mailPaused, !current.isPending else { throw RuleError("connection") }
        let answer = try await host.call("host.connection", ["action": "glaux_resume", "confirmed": true, "expected_revision": .unsigned(revision)], wait: .slow)
        guard let now = Connection(answer), !now.mailPaused, now.way == current.way, now.revision == revision + 1 else { throw RuleError("connection") }
        return now
    }
}

extension Connection {
    /// The route the owner chose does not let GlauxMail connect.
    public var mailPaused: Bool { raw["glaux_paused"].isTrue }
}
