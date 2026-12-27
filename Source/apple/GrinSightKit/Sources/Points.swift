import Foundation

/// What of the proofs under this wallet's chain can be saved, and what is left
/// of starting points of earlier versions.
public struct Points: Sendable, Equatable {
    /// The block of the verified receipt; `nil`: nothing can be saved yet.
    public let height: UInt64?
    /// Transaction kernels can go with it.
    public let pair: Bool
    /// The block of the kernel history, which takes their place when there is one.
    public let history: UInt64?
    public let ranges: Bool
    /// The block the zero-knowledge proof reaches, and whether the chain of
    /// this wallet was matched with it.
    public let proof: UInt64?
    public let matched: Bool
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
        pair = read["pair"].isTrue
        history = read["history"].uint
        ranges = read["ranges"].isTrue
        proof = read["proof"].uint
        matched = read["matched"].isTrue
        waypoint = read["waypoint"].filled
        waypointHeight = read["waypoint_height"].uint
        canDecline = read["can_decline"].isTrue
        canRetry = read["can_retry"].isTrue
        retired = read["retired"].filled
        old = read["old"].uint
    }

    public static let none = Points(.null)

    /// Which of the public files to save, as a set.
    public struct Files: OptionSet, Sendable {
        public let rawValue: UInt64
        public init(rawValue: UInt64) { self.rawValue = rawValue }
        public static let headers = Files(rawValue: 1)
        public static let kernels = Files(rawValue: 2)
        public static let ranges = Files(rawValue: 4)
    }

    public var hasKernels: Bool { pair || history != nil }
    public var all: Files {
        var files: Files = .headers
        if hasKernels { files.insert(.kernels) }
        if ranges { files.insert(.ranges) }
        return files
    }
}

/// The state of giving the public proofs out to other devices. Everything in
/// it is a code of this window: a word of the worker or of a source is not shown.
public struct PointShare: Sendable, Equatable {
    public let isMain: Bool
    public let tor: Bool
    public let serving: Bool
    /// `local`, `share`, `lan`.
    public let mode: String
    public let phase: String
    /// Why the range proof is not in use.
    public let issue: String?
    public let bundle: String?
    public let bundleWhy: String
    public let bundleHeight: UInt64?
    public let needed: UInt64?
    public let warns: Bool
    public let canLan: Bool
    public let canShare: Bool
    public let lan: String?
    public let sharesRanges: Bool
    public let candidate: UInt64?
    public let source: String
    public let height: UInt64?
    public let history: UInt64?
    public let ranges: UInt64?
    public let archive: UInt64?
    public let tip: UInt64?
    public let hash: String?
    public let checked: Date?
    public let received: UInt64?
    public let sent: UInt64?

    init(_ read: JSONValue) {
        isMain = read["main"].isTrue
        tor = read["tor"].isTrue
        serving = read["serving"].isTrue
        mode = read["mode"].string ?? "local"
        phase = read["phase"].string ?? ""
        issue = read["issue"].filled
        bundle = read["bundle"].filled
        bundleWhy = read["bundle_why"].string ?? ""
        bundleHeight = read["bundle_height"].uint
        needed = read["needed"].uint
        warns = read["warns"].isTrue
        canLan = read["can_lan"].isTrue
        canShare = read["can_share"].isTrue
        lan = read["lan"].filled
        sharesRanges = read["shares_ranges"].isTrue
        candidate = read["candidate"].uint
        source = read["source"].string ?? ""
        height = read["height"].uint
        history = read["history"].uint
        ranges = read["ranges"].uint
        archive = read["archive"].uint
        tip = read["tip"].uint
        hash = read["hash"].filled
        checked = read["checked"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }
        received = read["received"].uint
        sent = read["sent"].uint
    }
}

/// Files the owner chose, ready to be checked by the wallet.
public struct PointFiles: Sendable, Equatable {
    /// All four files; otherwise block headers and kernel history.
    public let isBundle: Bool
    let request: JSONValue
}

public struct PreviousChain: Sendable, Equatable {
    public let copies: UInt64
    public let bytes: UInt64
}

extension Rules {
    public static func isListenAddress(_ text: String) -> Bool { (try? call("point.listen", ["text": .string(text)]))?.isTrue ?? false }

    /// `RuleError` `incomplete` or `pair`: these files do not make a set.
    public static func pointFiles(_ paths: [String], bundle: Bool) throws -> PointFiles {
        PointFiles(isBundle: bundle, request: try call("point.candidate", ["files": .array(paths.map(JSONValue.string)), "bundle": .bool(bundle)]))
    }
}

extension Wallet {
    private func control(_ request: JSONValue, wait: Wait = .quick) async throws -> JSONValue {
        try await host.call("paycore.chain.checkpoint_control", ["request": request], wait: wait)
    }

    /// Saves public files of one verified snapshot into a new folder inside
    /// `folder`; gives its path. Nothing half done stays there.
    public func savePoint(_ files: Points.Files, of points: Points, network: Network, into folder: String) async throws -> String {
        let history = files != .headers ? points.history : nil
        guard let height = history ?? points.height else { throw RuleError("not_exported") }
        var plan: [String: JSONValue] = ["height": .unsigned(height), "network": .string(network.rawValue), "history": .bool(history != nil),
                                         "files": .unsigned(files.rawValue), "folder": .string(folder)]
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

    /// Gives a set to the wallet, which checks every proof itself. The block.
    public func bringPoint(_ files: PointFiles) async throws -> UInt64 {
        let answer = try await host.call("host.import_zerorisk", files.request, wait: .slow)
        guard let height = try Rules.call("point.imported", ["answer": answer, "bundle": .bool(files.isBundle)]).uint else { throw RuleError("unconfirmed") }
        return height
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

    // ----- giving the public proofs out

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
