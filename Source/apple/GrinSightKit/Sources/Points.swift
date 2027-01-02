import Foundation

/// The point this wallet's chain is compared with, and what is left of
/// starting points of earlier versions.
public struct Points: Sendable, Equatable {
    /// The block of the point that can be saved; `nil`: not yet.
    public let height: UInt64?
    /// The block of the point in use.
    public let proof: UInt64?
    /// What keeps a point from being in use, and its block.
    public let waits: String?
    public let waitsHeight: UInt64?
    /// `waiting`, `matched`, `conflict`: the comparison with another device.
    public let waypoint: String?
    public let waypointHeight: UInt64?
    public let canDecline: Bool
    public let canRetry: Bool
    /// The folder where a starting point of an earlier version was put aside.
    public let retired: String?
    /// The starting point is so many blocks below the checked chain.
    public let old: UInt64?

    init(_ read: JSONValue) {
        height = read["height"].uint
        proof = read["proof"].uint
        waits = read["waits"].filled
        waitsHeight = read["waits_height"].uint
        waypoint = read["waypoint"].filled
        waypointHeight = read["waypoint_height"].uint
        canDecline = read["can_decline"].isTrue
        canRetry = read["can_retry"].isTrue
        retired = read["retired"].filled
        old = read["old"].uint
    }

    public static let none = Points(.null)
}

/// The state of giving the point out to other devices and of asking a source
/// on this one for newer points. Everything in it is a code of this window: a word of the worker or of a source is not shown.
public struct PointShare: Sendable, Equatable {
    public let isMain: Bool
    public let tor: Bool
    public let serving: Bool
    /// `local`, `share`, `lan`.
    public let mode: String
    public let phase: String
    public let warns: Bool
    public let canLan: Bool
    public let canShare: Bool
    public let lan: String?
    public let canReceive: Bool
    /// The nodes named in the program are asked; `nil` when it names nobody.
    public let listed: Bool?
    /// The source the owner named, and what came of asking it.
    public let from: String?
    public let news: String?
    public let height: UInt64?
    public let waits: String?
    public let waitsHeight: UInt64?
    public let archive: UInt64?
    public let tip: UInt64?
    public let hash: String?
    public let received: UInt64?
    public let sent: UInt64?

    init(_ read: JSONValue) {
        isMain = read["main"].isTrue
        tor = read["tor"].isTrue
        serving = read["serving"].isTrue
        mode = read["mode"].string ?? "local"
        phase = read["phase"].string ?? ""
        warns = read["warns"].isTrue
        canLan = read["can_lan"].isTrue
        canShare = read["can_share"].isTrue
        lan = read["lan"].filled
        canReceive = read["can_receive"].isTrue
        listed = read["listed"].isNull ? nil : read["listed"].isTrue
        from = read["from"].filled
        news = read["news"].filled
        height = read["height"].uint
        waits = read["waits"].filled
        waitsHeight = read["waits_height"].uint
        archive = read["archive"].uint
        tip = read["tip"].uint
        hash = read["hash"].filled
        received = read["received"].uint
        sent = read["sent"].uint
    }
}

/// What became of a point the wallet took.
public struct TakenPoint: Sendable, Equatable {
    /// `in_force`, or what it waits for.
    public let state: String
    public let height: UInt64?
}

public struct PreviousChain: Sendable, Equatable {
    public let copies: UInt64
    public let bytes: UInt64
}

extension Rules {
    public static func isListenAddress(_ text: String) -> Bool { (try? call("point.listen", ["text": .string(text)]))?.isTrue ?? false }

    public static func isPointSource(_ text: String) -> Bool { (try? call("point.source", ["text": .string(text)]))?.isTrue ?? false }
}

extension Wallet {
    private func control(_ request: JSONValue, wait: Wait = .quick) async throws -> JSONValue {
        try await host.call("paycore.chain.checkpoint_control", ["request": request], wait: wait)
    }

    /// Saves the point in use into a new folder inside `folder`; gives its
    /// path. Nothing half done stays there.
    public func savePoint(_ height: UInt64, into folder: String) async throws -> String {
        var plan: [String: JSONValue] = ["height": .unsigned(height), "folder": .string(folder)]
        let made = try Rules.call("point.export", .object(plan))
        plan["folder"] = made["folder"]
        do {
            plan["answer"] = try await host.call("host.export_checkpoint", made["request"], wait: .slow)
        } catch {
            _ = try? Rules.call("point.exported", .object(plan))
            throw error
        }
        guard let saved = try Rules.call("point.exported", .object(plan)).filled else { throw RuleError("not_exported") }
        return saved
    }

    /// Gives a file to the wallet, which alone checks it.
    public func bringPoint(_ path: String) async throws -> TakenPoint {
        let request = try Rules.call("point.candidate", ["file": .string(path)])
        let answer = try await host.call("host.import_point", request, wait: .slow)
        let taken = try Rules.call("point.imported", ["answer": answer])
        guard let state = taken["state"].filled else { throw RuleError("unconfirmed") }
        return TakenPoint(state: state, height: taken["height"].uint)
    }

    /// The one address to ask for newer points; `nil`: none.
    public func receivePoints(from source: String?) async throws -> PointShare {
        let request: JSONValue = ["action": "gszkr", "receive_from": .string(source ?? "")]
        return PointShare(try Rules.call("point.share", ["answer": try await control(request)]))
    }

    /// Whether the nodes named in the program are asked for newer points.
    public func receivePoints(fromListed on: Bool) async throws -> PointShare {
        let request: JSONValue = ["action": "gszkr", "receive_listed": .bool(on)]
        return PointShare(try Rules.call("point.share", ["answer": try await control(request)]))
    }

    public func makeOwnPoint() async throws {
        let done = try await host.call("host.make_own_point")
        guard done["saved"].isTrue, done["height"].uint != nil else { throw HostError.refused(name: "own_point_save_unconfirmed", code: 0, reason: "") }
    }

    public func forgetWaypoint() async throws {
        guard try await host.call("host.remove_waypoint", wait: .slow)["removed"].isTrue else { throw RuleError("unconfirmed") }
    }

    public func declineTransferFile() async throws {
        guard try await host.call("host.decline_genesis_transfer", wait: .slow)["declined"].isTrue else { throw RuleError("unconfirmed") }
    }

    public func retryTransferFile() async throws {
        guard try await control(["action": "retry_genesis_transfer"], wait: .slow)["scheduled"].isTrue else { throw RuleError("unconfirmed") }
    }

    /// The owner read that an old starting point was put aside.
    public func tookRetiredPoint() async throws {
        guard try await control(["action": "ack_retired_points"])["cleared"].isTrue else { throw RuleError("unconfirmed") }
    }

    public func previousChain(delete: Bool = false) async throws -> PreviousChain {
        let params: JSONValue = delete ? ["confirmed": true] : [:]
        let read = try await host.call(delete ? "host.delete_previous_chain" : "host.previous_chain", params, wait: .slow)
        guard let copies = read["copies"].uint, let bytes = read["bytes"].uint else { throw RuleError("unconfirmed") }
        return PreviousChain(copies: copies, bytes: bytes)
    }

    // ----- giving the point out

    /// `keeping`: the address on the local network that is still on the page;
    /// without this word the wallet stops giving files out by itself.
    public func pointShare(keeping address: String? = nil) async throws -> PointShare {
        var request: [String: JSONValue] = ["action": "gszkr"]
        if let address { request["keep_lan"] = .string(address) }
        return PointShare(try Rules.call("point.share", ["answer": try await control(.object(request))]))
    }

    public enum Sharing: Sendable, Equatable {
        case off
        case localNetwork
        /// One address of this computer and a port, chosen by the owner.
        case at(String)
    }

    public func share(points sharing: Sharing) async throws -> PointShare {
        let request: JSONValue
        switch sharing {
        case .off: request = ["action": "gszkr", "mode": "local", "sources": []]
        case .localNetwork: request = ["action": "gszkr", "mode": "lan"]
        case .at(let address): request = ["action": "gszkr", "mode": "share", "sources": [], "listen": .string(address.trimmingCharacters(in: .whitespacesAndNewlines))]
        }
        return PointShare(try Rules.call("point.share", ["answer": try await control(request)]))
    }
}
