import Foundation

/// The wallet by its own names: every question this window puts to the wallet
/// process. Nothing is worked out here about money. The order of the calls is
/// the order of the Slint window (`ui/app/src/live`).
public struct Wallet: Sendable {
    public let host: HostClient

    public init(host: HostClient) { self.host = host }

    // ----- the profile

    public struct Status: Sendable {
        /// `none`, `locked`, `unlocked`.
        public let profile: String
        public let network: Network?
        public let connection: Connection?
        public let chain: Part
        public let transport: Part
        public let onionConfigured: Bool
        public let torOff: Bool
        /// The folder of this wallet's own settings; only of an open wallet.
        public let scope: String?
        public let shortPassword: Bool
        /// Nothing is received until the recovery words are written down.
        public let wordsDue: Bool
        /// The key to the coins is away (ADR-098).
        public let moneyLocked: Bool
        public let storageShared: Bool
        public let raw: JSONValue

        init(_ value: JSONValue) {
            profile = value["profile"].string ?? ""
            network = value["network"].string.flatMap(Network.init(rawValue:))
            connection = Connection(value["connection"])
            chain = Part(value["chain"])
            transport = Part(value["transport"])
            onionConfigured = value["onion"]["configured"].isTrue
            torOff = value["tor_off"].isTrue
            scope = value["ui_scope"].filled
            shortPassword = value["short_password"].isTrue
            wordsDue = value["words_due"].isTrue
            moneyLocked = value["money_locked"].isTrue
            storageShared = value["profile_storage_shared"].isTrue
            raw = value
        }
    }

    public func status() async throws -> Status { Status(try await host.call("host.status")) }

    /// Makes a wallet. It stays locked. Its words are asked for at the first
    /// "Receive": until then the wallet takes no money.
    public func create(password: SecretBytes, network: Network, words: Int, allowShort: Bool) async throws {
        _ = try await host.call("host.profile.create", [
            "network": .string(network.rawValue), "allow_short_password": .bool(allowShort),
            "require_backup_confirmation": true, "word_count": .integer(Int64(words)),
        ], secrets: [Secret("password", password)], wait: .slow)
    }

    /// The words that wait to be written down; `nil`: they are already.
    public func dueWords(password: SecretBytes) async throws -> [String]? {
        do {
            return try Self.words(await host.call("host.profile.resume_backup", secrets: [Secret("password", password)], wait: .slow))
        } catch let error as HostError where error.name == "backup_not_pending" { return nil }
    }

    /// `numbered`: "3 word 11 word 20 word", as they were written down.
    public func completeBackup(password: SecretBytes, numbered: SecretBytes) async throws {
        _ = try await host.call("host.profile.complete_backup", secrets: [Secret("password", password), Secret("words", numbered)], wait: .slow)
    }

    public struct TransferFile: Sendable {
        public let path: String
        public let password: SecretBytes
        public init(path: String, password: SecretBytes) {
            self.path = path
            self.password = password
        }
    }

    public func restore(words: SecretBytes, password: SecretBytes, network: Network, allowShort: Bool, copy: TransferFile?) async throws -> JSONValue {
        var params: [String: JSONValue] = ["network": .string(network.rawValue), "allow_short_password": .bool(allowShort)]
        guard let copy else {
            return try await host.call("host.profile.restore", .object(params),
                                       secrets: [Secret("password", password), Secret("mnemonic", words)], wait: .slow)
        }
        params["transfer_path"] = .string(copy.path)
        return try await host.call("host.profile.restore_transfer", .object(params),
                                   secrets: [Secret("password", password), Secret("mnemonic", words), Secret("transfer_password", copy.password)], wait: .slow)
    }

    /// `newGuard`: the owner confirmed that the rollback guard is replaced.
    public func unlock(password: SecretBytes, newGuard: Bool = false) async throws -> Status {
        var params: [String: JSONValue] = ["setup_pending": false]
        if newGuard { params["reset_guard"] = true }
        _ = try await host.call("host.unlock", .object(params), secrets: [Secret("password", password)], wait: .slow)
        // It is open now. A state that does not come at once is asked for again:
        // it does not make the unlocking fail.
        for _ in 0..<4 {
            do { return try await status() } catch HostError.gone { throw HostError.gone } catch {
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
        return try await status()
    }

    public func lock() async throws { _ = try await host.call("host.lock", wait: .slow) }

    /// The window was not used for a while: it asks for the password again and
    /// the wallet goes on working behind it (ADR-083). One that does not say
    /// that the window is locked is closed altogether, and the answer is `false`.
    public func lockUnused() async throws -> Bool {
        let answer = try? await host.call("host.window.suspend", ["keep_payouts": true])
        if answer?["profile"].string == "locked" { return true }
        try await lock()
        return false
    }

    /// Puts the key to the coins away; letters go on. Refused while a payment
    /// is under way, and while the till or the payouts take money by themselves.
    public func lockMoney() async throws { _ = try await host.call("host.money.lock") }

    public func unlockMoney(password: SecretBytes) async throws {
        _ = try await host.call("host.money.unlock", secrets: [Secret("password", password)], wait: .slow)
    }

    public func words(password: SecretBytes) async throws -> [String] {
        try Self.words(await host.call("host.profile.mnemonic", secrets: [Secret("password", password)], wait: .slow))
    }

    private static func words(_ answer: JSONValue) throws -> [String] {
        let words = (answer["mnemonic"].string ?? "").split(whereSeparator: \.isWhitespace).map(String.init)
        guard [12, 18, 24].contains(words.count) else { throw RuleError("no_words") }
        return words
    }

    public enum PasswordChange: Sendable { case done, unknown }

    /// A lost answer is not a refusal: the new password is tried once, and if
    /// that does not settle it, the result stays unknown.
    public func changePassword(old: SecretBytes, new: SecretBytes) async throws -> PasswordChange {
        do {
            _ = try await host.call("host.profile.change_password", secrets: [Secret("password", old), Secret("new_password", new)], wait: .slow)
            return .done
        } catch HostError.timeout {
            let confirmed = try? await host.call("host.profile.verify_password", secrets: [Secret("password", new)], wait: .slow)
            return confirmed == nil ? .unknown : .done
        } catch HostError.gone {
            return .unknown
        }
    }

    public func delete(password: SecretBytes) async throws {
        _ = try await host.call("host.profile.delete", ["words_kept": true], secrets: [Secret("password", password)], wait: .slow)
    }

    // ----- one look at everything

    public struct Look: Sendable {
        public var status: Status?
        public var home = Home.empty
        public var address: Rules.Address?
        public var npub: String?
        public var onion = Part.absent
        public var auto: Bool?
        /// Payments straight to the address, waiting for a yes or a no.
        public var asks: [Approval] = []
        /// The same payments by their number and sum, for the till.
        public var waiting: JSONValue = []
        public var torFailed: [String] = []
        public var taking: Taking?
        /// What a block costs the network; `nil` while the chain is not checked.
        public var difficulty: UInt64?
        /// `nil`: the chain process was not asked or did not answer.
        public var points: Points?
        /// Grin nodes the wallet is connected to.
        public var peers: UInt64?
        public var unread: [String: UInt64] = [:]
        /// Replies on the board the owner has not seen; `nil`: not known.
        public var boardUnseen: UInt64?
        /// What was answered, for the rules that look for troubles.
        var answers: [String: JSONValue] = [:]
    }

    /// `first`: the quick look of an opening, which the chain process is not
    /// asked for. It can show local money, never readiness.
    public func look(first: Bool, memory: JSONValue, clock: UInt64) async -> Look {
        var look = Look()
        let status = try? await self.status()
        look.status = status
        let chain = try? await host.call("paycore.wallet.chain_status")
        var args: [String: JSONValue] = ["now": .unsigned(clock), "memory": memory, "chain": chain ?? .null, "status": status?.raw ?? .null]
        if !first {
            args["checkpoint"] = (try? await host.call("paycore.chain.checkpoint_control", ["request": ["action": "status", "peer_addresses": true]])) ?? .null
        }
        look.difficulty = args["checkpoint"]?["mining"]["difficulty"].uint
        if let point = args["checkpoint"], point.isObject {
            look.peers = point["peer_discovery"]["connected"].uint
            look.points = (try? Rules.call("point.view", ["checkpoint": point, "status": status?.raw ?? .null])).map(Points.init)
        }
        if !first {
            // the states of the services, for the history of the connection
            let board = try? await host.call("host.board.status")
            look.boardUnseen = board.map { $0["enabled"].isTrue ? $0["unseen"].uint ?? 0 : 0 }
            args["services"] = ["board": board ?? .null, "exchange": (try? await host.call("host.exchange.status")) ?? .null, "mail": (try? await host.call("host.glaux.status")) ?? .null]
        }
        args["search"] = (try? await host.call("paycore.search.status")) ?? .null
        look.home = Home((try? Rules.call("view.home", .object(args))) ?? .null)
        look.answers = args
        if let key = (try? await host.call("paycore.address"))?["address"].string, let network = status?.network {
            look.address = Rules.address(key: key, network: network)
        }
        look.npub = (try? await host.call("paycore.identity.get"))?["npub"].filled
        let info = try? await host.call("paycore.info")
        look.answers["info"] = info ?? .null
        if let fields = info?.object, let since = fields["auto_receive_since"] {
            look.auto = since.isNull ? false : (since.uint != nil ? true : nil)
        }
        if status?.onionConfigured == true, let onion = try? await host.call("paycore.onion.status") {
            look.answers["onion"] = onion
            // `configured` is said by the host itself, the rest by the Tor process
            var fields = onion.object ?? [:]
            fields["configured"] = true
            look.onion = Part(.object(fields))
            look.asks = onion["asks"].array.compactMap { ask in
                guard let id = ask["id"].uint, let slate = ask["slate"].filled else { return nil }
                return Approval(way: .tor(id), slate: slate, from: nil, left: ask["left_secs"].uint)
            }
            look.waiting = .array(onion["asks"].array.compactMap { ask in
                guard let id = ask["id"].uint, let sum = ask["amount"].filled else { return nil }
                return ["id": .unsigned(id), "amount": .string(sum)]
            })
            look.torFailed = onion["sends"].array.filter { $0["state"].string == "failed" }.compactMap { $0["op"].filled }
            look.taking = Taking(onion["payouts"])
        }
        if let summary = try? await host.call("paycore.messages.summary") {
            for row in summary["conversations"].array {
                if let key = row["key"].filled { look.unread[key] = row["received_in_session"].uint ?? row["count"].uint ?? 0 }
            }
        }
        return look
    }

    /// The whole history. The wallet freezes it for the time of the reading;
    /// a page that fails means no history, never a shorter one.
    public func history(contacts: [Contact], torFailed: [String], catchingUp: Bool, hidden: UInt64, now: Date) async throws -> History {
        let full = try await pages("paycore.history", ["paged": true], cursor: "cursor", next: "next_cursor",
                                   lists: ["sends", "incoming", "found", "received_from", "past"], needed: ["sends", "incoming", "found"])
        return History(try Rules.call("view.history", [
            "history": full, "contacts": .array(contacts.map(\.asArgument)), "tor_failed": .array(torFailed.map(JSONValue.string)),
            "catching_up": .bool(catchingUp), "hidden": .unsigned(hidden), "now": .unsigned(Self.seconds(now)),
        ]), raw: full)
    }

    /// Joins the pages of a list. A cursor that comes twice, or a page without
    /// a list it must have, ends the reading with an error.
    func pages(_ method: String, _ params: [String: JSONValue], cursor: String, next: String, lists: [String], needed: [String]) async throws -> JSONValue {
        var full = try await host.call(method, .object(params)).object ?? [:]
        var seen = Set<String>()
        while true {
            for list in needed where full[list]?.isNull != false { throw HostError.gone }
            guard let at = full[next], !at.isNull else { return .object(full) }
            guard let token = at.filled, seen.insert(token).inserted else { throw HostError.gone }
            var params = params
            params[cursor] = at
            let page = try await host.call(method, .object(params))
            for list in lists {
                let more = page[list].array
                if needed.contains(list), page[list].isNull { throw HostError.gone }
                if !more.isEmpty { full[list] = .array((full[list]?.array ?? []) + more) }
            }
            full[next] = page[next]
        }
    }

    static func seconds(_ date: Date) -> UInt64 { UInt64(max(date.timeIntervalSince1970, 0)) }

    // ----- a payment out

    /// Whom a payment goes to.
    public enum Recipient: Sendable, Equatable {
        /// Passed on by hand; an address, if there is one, is for the proof.
        case byHand(Rules.Address?)
        /// Over Tor to an address.
        case address(Rules.Address)
        /// By the contact's channel.
        case contact(Contact)
    }

    public struct SendForm: Sendable, Equatable {
        public var amount: Rules.Amount
        public var includesFee: Bool
        /// Lower the amount to what the wallet has with the fee.
        public var lowerToFit: Bool
        public var recipient: Recipient
        /// The coins the owner chose; empty: the wallet chooses.
        public var inputs: [String]
        /// The owner agreed to spend a coin marked "not to be spent".
        public var spendKept: Bool
        /// The wallet compares a contact's reply with the payment and confirms
        /// it by itself while it is open.
        public var confirmsItself: Bool

        public init(amount: Rules.Amount, includesFee: Bool, lowerToFit: Bool, recipient: Recipient, inputs: [String] = [], spendKept: Bool = false,
                    confirmsItself: Bool = false) {
            self.amount = amount
            self.includesFee = includesFee
            self.lowerToFit = lowerToFit
            self.recipient = recipient
            self.inputs = inputs
            self.spendKept = spendKept
            self.confirmsItself = confirmsItself
        }

        var priceParams: [String: JSONValue] {
            var params: [String: JSONValue] = ["amount": .string(amount.nano), "amount_includes_fee": .bool(includesFee), "auto_fee": .bool(lowerToFit)]
            if !inputs.isEmpty {
                params["inputs"] = .array(inputs.map(JSONValue.string))
                if spendKept { params["spend_kept"] = true }
            }
            return params
        }
    }

    /// The wallet's price for one form. The payment is held to these numbers.
    public struct Price: Sendable, Equatable {
        public let amount: String
        public let fee: String
        public let lowered: Bool
        public let enteredText: String
        public let amountText: String
        public let feeText: String
        public let debitText: String
    }

    /// `replacing`: the payment cut short that this one takes the place of. The
    /// wallet counts its reserve as free and prices the coins as they will be
    /// after its cancel; without it the numbers would not fit `submit`.
    public func price(_ form: SendForm, replacing: String? = nil) async throws -> Price {
        var asked = form.priceParams
        if let replacing { asked["expired_contact_op"] = .string(replacing) }
        let quote = try await host.call("paycore.send.quote", .object(asked))
        let read = try Rules.call("send.quote", [
            "quote": quote, "typed": .string(form.amount.nano), "includes_fee": .bool(form.includesFee), "auto_fee": .bool(form.lowerToFit),
        ])
        guard let amount = read["amount"].string, let fee = read["fee"].string else { throw RuleError("quote_mismatch") }
        return Price(amount: amount, fee: fee, lowered: read["lowered"].isTrue, enteredText: read["entered_text"].string ?? "",
                     amountText: read["amount_text"].string ?? "", feeText: read["fee_text"].string ?? "", debitText: read["debit_text"].string ?? "")
    }

    public enum Submission: Sendable {
        /// Prepared, its money reserved. `tor` is set for a payment to an
        /// address: whether the Tor process took it, or why it did not.
        case prepared(op: String, slate: String, slateID: String?, tor: Result<Void, HostError>?)
        /// This payment had been prepared before; it is not made again.
        case recovered(op: String)
        /// Certainly nothing was made.
        case refused(HostError)
        /// The payment cut short is cancelled, and the new one was not made.
        case refusedAfterCancel(HostError)
        /// The answer was lost. A payment may exist: the owner looks at the
        /// payments before another try, and nothing is repeated here.
        case unknown
    }

    /// `replacing`: a payment cut short by a lock. It is cancelled first, and
    /// one that cannot be cancelled is not replaced.
    public func submit(_ form: SendForm, price: Price, replacing: String? = nil) async -> Submission {
        let op: String
        do {
            let intent = try await host.call("paycore.send.intent")
            if let pending = intent["pending"].filled { return .recovered(op: pending) }
            guard let id = intent["intent_id"].filled else { return .refused(.gone) }
            op = id
        } catch {
            // nothing was asked to be prepared yet
            return .refused(error as? HostError ?? .gone)
        }
        if let replacing {
            // what would refuse the new payment anyway is found out while the old one still stands
            do { try await readyToReplace(for: form.recipient) } catch { return .refused(error as? HostError ?? .gone) }
            do { try await cancel(op: replacing) } catch {
                // a lost answer may have cancelled it: the payments say so
                return .refused(error as? HostError ?? .gone)
            }
        }
        var params = form.priceParams
        params["intent_id"] = .string(op)
        params["expected_amount"] = .string(price.amount)
        params["expected_fee"] = .string(price.fee)
        var overTor = false
        switch form.recipient {
        case .byHand(let address):
            if let key = address?.key { params["proof_to"] = .string(key) }
        case .address(let address):
            guard let key = address.key else { return .refused(.refused(name: "invalid_params", code: 0, reason: "")) }
            params["proof_to"] = .string(key)
            overTor = true
        case .contact(let contact):
            params["deliver_to"] = .string(contact.key)
            if let key = contact.addressKey { params["proof_to"] = .string(key) }
            if form.confirmsItself { params["auto_finalize"] = true }
        }
        let prepared: JSONValue
        do {
            prepared = try await host.call("paycore.send.prepare", .object(params), wait: .sign)
        } catch {
            guard let error = error as? HostError, Rules.nothingWasPrepared(error) else { return .unknown }
            return replacing == nil ? .refused(error) : .refusedAfterCancel(error)
        }
        guard prepared["op"].string == op else { return .unknown }
        if prepared["replayed"].isTrue { return .recovered(op: op) }
        guard let slate = prepared["slate"].filled else { return .unknown }
        let id = (try? await host.call("paycore.slate.read", ["slate": .string(slate)]))?["slate_id"].filled
        var tor: Result<Void, HostError>?
        if overTor {
            // the payment is prepared whatever Tor says; what Tor says decides
            // only how its text travels
            do {
                _ = try await host.call("paycore.onion.send", ["op": .string(op)])
                tor = .success(())
            } catch {
                tor = .failure(error as? HostError ?? .gone)
            }
        }
        return .prepared(op: op, slate: slate, slateID: id, tor: tor)
    }

    private func readyToReplace(for recipient: Recipient) async throws {
        let chain = try await host.call("paycore.wallet.chain_status")
        if chain["state"] == "unknown" || chain["signing_wait"] == "preliminary" || chain["signing_wait"] == "comparison" {
            throw HostError.refused(name: "refused", code: 0, reason: "waiting for verified chain history before reserving inputs")
        }
        guard case .contact(let contact) = recipient, !contact.isGlaux else { return }
        let channel = try await status().transport
        if channel.configured, ["starting", "down"].contains(channel.phase) { throw HostError.refused(name: "transport_starting", code: 0, reason: "") }
    }

    /// The window has shown the payment: its receipt is not offered again.
    public func acknowledge(op: String) async { _ = try? await host.call("paycore.send.ack", ["op": .string(op)]) }

    public func sendOverTor(op: String) async throws { _ = try await host.call("paycore.onion.send", ["op": .string(op)]) }

    /// What the owner sees before confirming a payment.
    public struct Review: Sendable, Equatable {
        public enum Who: Sendable, Equatable {
            case contact(Rules.Shown, Rules.Address?)
            case unknown(Rules.Address?)
            case noAddress
            case broken
        }
        public let op: String
        public let amountText: String
        public let feeText: String
        public let totalText: String
        public let who: Who
        public let canCancel: Bool
    }

    /// Keeps the recipient's reply, when one is given, and reads the payment's
    /// own numbers from the wallet. Nothing is signed.
    public func review(op: String, reply: String?, contacts: [Contact]) async throws -> Review {
        var held: [String: JSONValue] = ["op": .string(op)]
        if let reply { held["slate"] = .string(reply) }
        _ = try await host.call("paycore.send.hold_reply", .object(held), wait: .sign)
        let review = try await host.call("paycore.send.review", ["op": .string(op)])
        guard let network = try await status().network else { throw RuleError("network_unknown") }
        let read = try Rules.call("review.payment", [
            "review": review, "op": .string(op), "network": .string(network.rawValue), "contacts": .array(contacts.map(\.asArgument)),
        ])
        guard let amount = read["amount_text"].filled, let fee = read["fee_text"].filled, let total = read["total_text"].filled else {
            throw RuleError("review_mismatch")
        }
        let address = Rules.Address(read["who"]["address"])
        let who: Review.Who
        switch read["who"]["kind"].string {
        case "contact": who = .contact(Rules.Shown(read["who"]["name"]), address)
        case "unknown": who = .unknown(address)
        case "no_address": who = .noAddress
        default: who = .broken
        }
        return Review(op: op, amountText: amount, feeText: fee, totalText: total, who: who, canCancel: read["can_cancel"].isTrue)
    }

    public enum Confirmation: Sendable, Equatable {
        case done
        /// The wallet waits for the checked chain; nothing is signed yet.
        case waits
        case refused(HostError)
        /// No answer in time: it may be signed. Its state is asked, and it is
        /// neither repeated nor cancelled here.
        case unknown
    }

    /// The owner confirmed: signs once and hands the payment to the network.
    public func confirm(op: String) async -> Confirmation {
        do {
            _ = try await host.call("paycore.send.finalize_held", ["op": .string(op)], wait: .sign)
        } catch {
            guard let error = error as? HostError else { return .unknown }
            if case .refused(let name, _, _) = error, name != "unknown_outcome" {
                return Rules.waitsForChain(error) ? .waits : .refused(error)
            }
            return .unknown
        }
        // a hand-over that fails is repeated by the wallet itself
        _ = try? await host.call("paycore.send.broadcast", ["op": .string(op)], wait: .sign)
        return .done
    }

    /// The state of one payment, by its own number, after an answer was lost.
    public func state(op: String) async -> String? { (try? await host.call("paycore.send.status", ["op": .string(op)]))?["state"].filled }

    public func cancel(op: String) async throws { _ = try await host.call("paycore.send.cancel", ["op": .string(op)]) }

    /// Gives up the reserve of a payment that cannot be signed any more. Only
    /// after the owner read what that means.
    public func release(op: String) async throws {
        _ = try await host.call("paycore.send.cancel", ["op": .string(op), "release_locked": true])
    }

    public enum Broadcast: String, Sendable { case accepted, rejected, unknown }

    /// Hands the same signed payment to the network again. Nothing is signed.
    /// `again`: the owner was warned that a payment the wallet had stopped may
    /// already have been paid by a second one, and wants it sent.
    public func broadcast(op: String, again: Bool = false) async throws -> Broadcast {
        var params: [String: JSONValue] = ["op": .string(op)]
        if again { params["again"] = true }
        let answer = try await host.call("paycore.send.broadcast", .object(params), wait: .sign)
        return answer["outcome"].string.flatMap(Broadcast.init(rawValue:)) ?? .unknown
    }

    public struct Texts: Sendable {
        public let slate: String
        public let slateID: String?
        public let requestID: String?
        /// It can go over Tor: it names an address and is not a contact's.
        public let canGoOverTor: Bool
    }

    /// The text of a prepared payment, to pass on again.
    public func preparedText(op: String) async throws -> Texts {
        let review = try await host.call("paycore.send.review", ["op": .string(op)])
        guard let slate = review["slate"].filled else { throw RuleError("no_text") }
        return Texts(slate: slate, slateID: review["slate_id"].filled, requestID: review["request_id"].filled,
                     canGoOverTor: !review["receiver_address"].isNull && !review["to_contact"].isTrue)
    }

    /// The final text of a signed payment, as proof.
    public func signedText(op: String) async throws -> String {
        guard let slate = try await host.call("paycore.send.result", ["op": .string(op)])["slate"].filled else { throw RuleError("no_text") }
        return slate
    }

    public func downloadKernelHistory(op: String, bytes: String) async throws {
        _ = try await host.call("paycore.history.download_kernel", ["op": .string(op), "bytes": .string(bytes)])
    }

    public struct ReturnPlan: Sendable {
        public let amountText: String
        public let feeText: String
        let quote: JSONValue
    }

    /// What sending the money of an unfinished payment back to oneself takes.
    public func planReturn(op: String) async throws -> ReturnPlan {
        let quote = try await host.call("paycore.invoice.return", ["op": .string(op), "plan": true])
        guard quote["replaces"].string == op, let amount = Rules.amountText(quote["amount"]), let fee = Rules.amountText(quote["fee"]) else {
            throw RuleError("quote_mismatch")
        }
        return ReturnPlan(amountText: amount, feeText: fee, quote: quote)
    }

    public func confirmReturn(op: String, plan: ReturnPlan) async throws {
        _ = try await host.call("paycore.invoice.return", ["op": .string(op), "quote": plan.quote], wait: .sign)
    }

    public func closeInterrupted(_ payment: Payment) async throws {
        if payment.incoming {
            _ = try await host.call("paycore.invoice.close_interrupted", ["slate_id": .string(payment.slate)])
        } else {
            _ = try await host.call("paycore.send.close_interrupted", ["op": JSONValue(payment.op)])
        }
    }

    // ----- a payment in

    public struct Incoming: Sendable, Equatable {
        /// `S1` a payment, `S2` a recipient's reply, `I1` an invoice, `I2` its payer's answer.
        public let stage: String
        public let slateID: String?
        public let amountText: String?
        public let name: Rules.Shown?
        public let address: Rules.Address?
        /// `declared`, `checked`, `differs`, `differs_from_checked`, `none`.
        public let addressNote: String
        public let text: String
    }

    /// Reads a text somebody gave. Nothing is answered.
    public func read(slate: String, from: Contact?) async throws -> Incoming {
        let read = try await host.call("paycore.slate.read", ["slate": .string(slate)])
        guard let network = try await status().network else { throw RuleError("network_unknown") }
        let shown = try Rules.call("review.incoming", ["read": read, "network": .string(network.rawValue), "from": from?.asArgument ?? .null])
        guard let stage = shown["stage"].filled else { throw RuleError("not_a_payment") }
        return Incoming(stage: stage, slateID: shown["slate_id"].filled, amountText: shown["amount_text"].filled,
                        name: shown["name"].isObject ? Rules.Shown(shown["name"]) : nil, address: Rules.Address(shown["address"]),
                        addressNote: shown["address_note"].string ?? "declared", text: slate)
    }

    public enum Accepted: Sendable, Equatable {
        /// The reply went back by itself.
        case sent
        /// The reply is kept; its delivery is not confirmed. The same text can
        /// be passed on by hand.
        case kept(slate: String, retried: Bool)
        /// To pass on by hand: nobody else carries it.
        case byHand(slate: String)
        /// The sender no longer waits for it.
        case expired
        /// Whether it was sent is not known: the same reply is sent again on
        /// another try, never another one.
        case unconfirmed
    }

    /// The owner said yes. `way` is `nil` for a pasted text.
    public func accept(_ incoming: Incoming, way: Approval.Way?) async throws -> Accepted {
        if case .tor(let id)? = way {
            guard let slateID = incoming.slateID else { throw RuleError("not_a_payment") }
            let answer = try await host.call("paycore.onion.accept", ["id": .unsigned(id), "slate_id": .string(slateID)], wait: .sign)
            if answer["reply_queued"].isTrue { return .sent }
            guard let slate = answer["slate"].filled else { return .unconfirmed }
            return .kept(slate: slate, retried: false)
        }
        let draft = try await host.call("paycore.receive.draft", ["slate": .string(incoming.text)], wait: .sign)
        guard let slate = draft["slate"].filled else { throw RuleError("no_text") }
        guard case .delivery(let id)? = way else { return .byHand(slate: slate) }
        let reply = try await host.call("paycore.delivery.reply", ["id": .string(id), "slate": .string(slate)], wait: .sign)
        if reply["sent"].isTrue { return .sent }
        if reply["expired"].isTrue { return .expired }
        return reply["stored"].isTrue ? .kept(slate: slate, retried: true) : .unconfirmed
    }

    public func decline(_ way: Approval.Way) async throws {
        switch way {
        case .tor(let id): _ = try await host.call("paycore.onion.decline", ["id": .unsigned(id)])
        case .delivery(let id): _ = try await host.call("paycore.delivery.ack", ["id": .string(id)])
        }
    }

    public func setAutoReceive(_ on: Bool) async throws { _ = try await host.call("paycore.receive.set_auto", ["on": .bool(on)]) }

    public func replyText(slateID: String) async throws -> String { try await text("paycore.receive.reply", slateID) }
    public func senderText(slateID: String) async throws -> String { try await text("paycore.receive.request", slateID) }
    public func invoiceText(slateID: String) async throws -> String { try await text("paycore.invoice.text", slateID) }

    private func text(_ method: String, _ slateID: String) async throws -> String {
        guard let slate = try await host.call(method, ["slate_id": .string(slateID)])["slate"].filled else { throw RuleError("no_text") }
        return slate
    }

    public func abandonIncoming(slateID: String) async throws { _ = try await host.call("paycore.receive.abandon", ["slate_id": .string(slateID)]) }

    // ----- invoices and signed requests

    public func issueInvoice(_ amount: Rules.Amount) async throws -> (slateID: String, slate: String) {
        let made = try await host.call("paycore.invoice.issue", ["amount": .string(amount.nano)])
        guard let id = made["slate_id"].filled, let slate = made["slate"].filled else { throw RuleError("no_text") }
        return (id, slate)
    }

    /// A request signed for one payer, whose address the owner has.
    public func issueRequest(_ amount: Rules.Amount, payer: Rules.Address) async throws -> String {
        let made = try await host.call("paycore.request.issue", ["amount": .string(amount.nano), "payer": .string(payer.full)])
        guard let request = made["request"].filled else { throw RuleError("no_text") }
        return request
    }

    /// The payer's answer to an invoice made here: signs and sends it.
    public func finishInvoice(slateID: String, answer: String) async throws {
        _ = try await host.call("paycore.invoice.finalize", ["slate_id": .string(slateID), "slate": .string(answer)], wait: .sign)
    }

    /// The payer's text for a signed request: gives the reply to pass back.
    public func answerRequest(_ text: String) async throws -> String {
        guard let slate = try await host.call("paycore.request.receive", ["slate": .string(text)], wait: .sign)["slate"].filled else { throw RuleError("no_text") }
        return slate
    }

    public struct Bill: Sendable, Equatable {
        public let isRequest: Bool
        public let text: String
        let amount: String
        let fee: String
        public let amountText: String
        public let feeText: String
        public let totalText: String
        public let untilBlock: UInt64?
        public let address: Rules.Address?
        /// The payment already recorded for it: it is gone on with, not made anew.
        public let recordedOp: String?
        public let finished: Bool
    }

    /// What paying an invoice or a signed request takes, by the wallet's own
    /// numbers. Nothing is paid.
    public func reviewBill(_ text: String, isRequest: Bool) async throws -> Bill {
        let read: JSONValue
        if isRequest {
            guard let network = try await status().network else { throw RuleError("network_unknown") }
            let review = try await host.call("paycore.request.review", ["request": .string(text)])
            read = try Rules.call("review.request", ["review": review, "network": .string(network.rawValue)])
        } else {
            let review = try await host.call("paycore.invoice.review", ["slate": .string(text)])
            read = try Rules.call("review.invoice", ["review": review])
        }
        guard let amount = read["amount"].filled, let fee = read["fee"].filled, let amountText = read["amount_text"].filled,
              let feeText = read["fee_text"].filled, let totalText = read["total_text"].filled else { throw RuleError("review_mismatch") }
        let recorded = read[isRequest ? "existing_op" : "paid_op"].filled
        return Bill(isRequest: isRequest, text: text, amount: amount, fee: fee, amountText: amountText, feeText: feeText, totalText: totalText,
                    untilBlock: read["until_block"].uint, address: Rules.Address(read["address"]), recordedOp: recorded,
                    finished: isRequest ? read["finished"].isTrue : recorded != nil)
    }

    public enum Paid: Sendable, Equatable {
        /// The reply for whoever issued the invoice.
        case invoice(slate: String)
        /// The payment text for the recipient of a signed request.
        case request(op: String, slate: String, slateID: String?)
        case waits
        case refused(HostError)
        /// It may be signed. Reading the same invoice again gives the same
        /// reply and pays nothing twice.
        case unknown
    }

    /// Pays what the owner agreed to: both numbers of the review are the most.
    public func pay(_ bill: Bill) async -> Paid {
        var params: [String: JSONValue] = ["max_amount": .string(bill.amount), "max_fee": .string(bill.fee)]
        params[bill.isRequest ? "request" : "slate"] = .string(bill.text)
        if bill.isRequest, let op = bill.recordedOp { params["existing_op"] = .string(op) }
        let answer: JSONValue
        do {
            if bill.isRequest {
                answer = try await host.call("paycore.request.pay", .object(params), wait: .sign)
            } else {
                answer = try await host.call("paycore.invoice.pay", .object(params), wait: .sign)
            }
        } catch {
            guard let error = error as? HostError, case .refused(let name, _, _) = error, name != "unknown_outcome" else { return .unknown }
            return Rules.waitsForChain(error) ? .waits : .refused(error)
        }
        guard let slate = answer["slate"].filled else { return .unknown }
        guard bill.isRequest else { return .invoice(slate: slate) }
        guard let op = answer["op"].filled, bill.recordedOp == nil || bill.recordedOp == op else { return .unknown }
        return .request(op: op, slate: slate, slateID: answer["slate_id"].filled)
    }

    /// The reply to an invoice that was paid before.
    public func paidInvoiceText(op: String) async throws -> String { try await signedText(op: op) }

    // ----- coins

    public struct Coin: Sendable, Equatable, Identifiable {
        public let commit: String
        public let amountText: String
        public let height: UInt64?
        /// `spendable`, `reserved`, `immature`, `held`.
        public let state: String
        public let kept: Bool
        /// Nanogrin, as digits: only the rules add them up.
        let nano: String
        /// `false`: on a path other wallets do not look at.
        public let standard: Bool?
        /// It was spent before and is on the chain again.
        public var returned = false
        public var id: String { commit }
        public var canBeSpent: Bool { state == "spendable" }
    }

    public struct Coins: Sendable, Equatable {
        public let list: [Coin]
        /// The wallet knows enough to move coins to the standard paths.
        public let standardReady: Bool
        public static let none = Coins(list: [], standardReady: false)
    }

    public func coins() async throws -> Coins {
        let all = try await host.call("paycore.outputs.list")
        let list = try Rules.call("view.outputs", ["outputs": all["outputs"]]).array.compactMap { row -> Coin? in
            guard let commit = row["commit"].filled else { return nil }
            return Coin(commit: commit, amountText: row["amount_text"].string ?? "", height: row["height"].uint,
                        state: row["state"].string ?? "held", kept: row["kept"].isTrue, nano: row["nano"].string ?? "", standard: row["main_account"].bool, returned: row["returned"].isTrue)
        }
        return Coins(list: list, standardReady: all["standard_ready"].isTrue)
    }

    /// What several coins into one comes to. The wallet is held to it.
    public struct Collection: Sendable, Equatable {
        public let count: UInt64
        public let amountText: String
        public let feeText: String
        let quote: JSONValue
        let inputs: [String]?
    }

    /// `coins`: the ticked ones, or `nil` for all that can be spent.
    public func planCollection(_ coins: [Coin]?) async throws -> Collection {
        let inputs = coins.map { $0.map(\.commit).sorted() }
        var params: [String: JSONValue] = ["plan": true]
        if let inputs { params["inputs"] = .array(inputs.map(JSONValue.string)) }
        let plan = try await host.call("paycore.outputs.collect", .object(params))
        let read = try Rules.call("view.collect", ["plan": plan, "chosen": inputs.map { .unsigned(UInt64($0.count)) } ?? .null])
        guard let count = read["count"].uint, let amount = read["amount_text"].filled, let fee = read["fee_text"].filled else { throw RuleError("no_plan") }
        return Collection(count: count, amountText: amount, feeText: fee, quote: plan, inputs: inputs)
    }

    /// One payment of the wallet to itself, for exactly the plan that was shown.
    public func collect(_ collection: Collection) async -> Confirmation {
        var params: [String: JSONValue] = ["quote": collection.quote]
        if let inputs = collection.inputs { params["inputs"] = .array(inputs.map(JSONValue.string)) }
        do {
            _ = try await host.call("paycore.outputs.collect", .object(params), wait: .sign)
            return .done
        } catch let error as HostError {
            if case .refused(let name, _, _) = error, name != "unknown_outcome" { return Rules.waitsForChain(error) ? .waits : .refused(error) }
            return .unknown
        } catch { return .unknown }
    }

    public func keep(_ commit: String, _ on: Bool) async throws { _ = try await host.call("paycore.outputs.keep", ["commit": .string(commit), "on": .bool(on)]) }
    public func searchOldMoney() async throws { _ = try await host.call("paycore.search.start") }
    public func setConfirmations(_ count: UInt64) async throws { _ = try await host.call("paycore.settings.confirmations", ["count": .unsigned(count)]) }

    /// The wallet keeps the number of confirmations and the word about small
    /// coins only while it is open. Its history says what it goes by: it is told
    /// again whenever that is not what the owner chose. `true`: it was told now.
    public func keep(confirmations: UInt64?, gather: Bool, by history: History) async -> Bool {
        var told = false
        if let count = confirmations.map({ min($0, 1000) }), count > 0, let now = history.raw["k_conf"].uint, now != count {
            told = (try? await setConfirmations(count)) != nil
        }
        if let now = history.raw["gather"].bool, now != gather, (try? await setGather(gather)) != nil { told = true }
        return told
    }

    /// Payments take the wallet's small coins along (K196). The wallet keeps
    /// this and the number of confirmations only while it is open.
    public func setGather(_ on: Bool) async throws { _ = try await host.call("paycore.settings.gather", ["on": .bool(on)]) }

    // ----- the connection

    public enum Route: Sendable, Equatable {
        /// Payments to an address over Tor; blocks and messages directly.
        case torForPayments
        /// Everything directly. The owner's choice.
        case direct
        /// Nothing for now.
        case offline
        /// Everything over Tor, for a wallet that already uses Tor.
        case everythingOverTor
    }

    /// The route the owner chose, in one write bound to the connection that was
    /// shown: a change made elsewhere meanwhile is refused by the wallet.
    public func choose(_ route: Route, from current: Connection) async throws -> Connection {
        let params: JSONValue
        switch route {
        case .torForPayments where current.isPending:
            params = ["action": "tor", "route_profile": 2, "way": "tor", "bridges": "", "checked": false, "sync_over_tor": false,
                      "nostr_direct": true, "confirmed": true, "consent": true,
                      "expected_way": .string(current.way), "expected_revision": JSONValue(current.revision)]
        case .torForPayments:
            params = ["action": "route_profile", "route_profile": 2, "confirmed": true, "expected_revision": JSONValue(current.revision)]
        case .everythingOverTor:
            params = ["action": "route_profile", "route_profile": 1, "confirmed": true, "expected_revision": JSONValue(current.revision)]
        case .direct:
            params = ["action": "direct", "consent": true, "expected_way": .string(current.way), "expected_revision": JSONValue(current.revision)]
        case .offline:
            params = ["action": "offline", "expected_way": .string(current.way), "expected_revision": JSONValue(current.revision)]
        }
        guard let now = Connection(try await host.call("host.connection", params, wait: .slow)) else { throw RuleError("connection") }
        return now
    }

    // ----- people

    public func contacts(now: Date) async throws -> [Contact] {
        guard let network = try await status().network else { throw RuleError("network_unknown") }
        let list = try await host.call("paycore.contacts.list")["contacts"]
        return try Rules.call("view.contacts", ["contacts": list, "network": .string(network.rawValue), "now": .unsigned(Self.seconds(now))])
            .array.compactMap(Contact.init)
    }

    /// `false`: this person was in the book already.
    public func addContact(npub: String, name: String, address: Rules.Address?) async throws -> Bool {
        var params: [String: JSONValue] = ["npub": .string(npub), "name": .string(name)]
        if let key = address?.key { params["address"] = .string(key) }
        return try await host.call("paycore.contacts.add", .object(params))["added"].bool != false
    }

    public func changeContact(_ contact: Contact, name: String, address: Rules.Address?) async throws {
        var params: [String: JSONValue] = ["key": .string(contact.key), "name": .string(name)]
        if let key = address?.key { params["address"] = .string(key) }
        _ = try await host.call("paycore.contacts.set", .object(params))
    }

    public func removeContact(_ contact: Contact) async throws { _ = try await host.call("paycore.contacts.remove", ["key": .string(contact.key)]) }

    /// The six words both sides compare aloud. Shown whole or not at all.
    public func checkWords(_ contact: Contact) async throws -> [String] {
        let words = try await host.call("paycore.contacts.code", ["key": .string(contact.key)])["words"].array.compactMap(\.string)
        guard words.count == 6, words.allSatisfy({ (1...8).contains($0.count) && $0.allSatisfy { $0.isASCII && $0.isLowercase } }) else { throw RuleError("no_words") }
        return words
    }

    public func markChecked(_ contact: Contact, _ on: Bool) async throws {
        _ = try await host.call("paycore.contacts.check", ["key": .string(contact.key), "on": .bool(on)])
    }

    public func createMessageKey() async throws { _ = try await host.call("paycore.identity.create") }

    public struct Message: Sendable, Equatable, Identifiable {
        public let id: String
        public let mine: Bool
        public let at: Date
        public let text: String
        /// `received`, `waiting`, `relay_accepted`, `expired`.
        public let state: String
        /// A payment text inside, ready to be opened.
        public let payment: String?
        /// A signed GlauxMail invitation.
        public let invitation: String?
        /// A request for GRIN, with what became of it.
        public let ask: ChatAsk?
    }

    /// `history` tells whether a request in the conversation may be paid already.
    public func messages(with contact: Contact, history: History) async throws -> [Message] {
        let rows = try await host.call("paycore.messages.list", ["key": .string(contact.key)])["messages"].array
        let shown = Rules.clean(rows.map { $0["text"].string ?? "" }, as: .message)
        let asks = Rules.asks(rows, with: contact, history: history, now: Date())
        return zip(rows, shown).enumerated().compactMap { index, pair -> Message? in
            let (row, shown) = pair
            let raw = row["text"].string ?? ""
            let read = Rules.recognise(raw)
            // a message of a group stands in the group, an answer on its request
            let card = asks.indices.contains(index) ? asks[index] : JSONValue.null
            if read.kind == .group || card.bool == false { return nil }
            var ask: ChatAsk?
            if let amount = card["amount_text"].filled {
                ask = ChatAsk(amountText: amount, exact: card["exact"].string ?? "", stand: card["stand"].string ?? "", link: raw)
            }
            return Message(id: row["id"].filled ?? "\(index)", mine: row["dir"].string == "out",
                           at: Date(timeIntervalSince1970: TimeInterval(row["at"].uint ?? 0)), text: shown.text,
                           state: row["state"].string ?? "", payment: read.kind == .payment ? read.text : nil,
                           invitation: Mail.isInvitation(raw.trimmingCharacters(in: .whitespacesAndNewlines)) ? raw : nil, ask: ask)
        }
    }

    public func send(message: String, to contact: Contact) async throws {
        _ = try await host.call("paycore.messages.send", ["key": .string(contact.key), "text": .string(message)])
    }

    // ----- the board

    public struct Listing: Sendable, Equatable, Identifiable {
        public let id: String
        public let title: String
        public let text: String
        public let category: String
        public let priceText: String?
        public let place: String
        public let own: Bool
        public let external: Bool
        public let archived: Bool
        public let bookmarked: Bool
        public let pending: Bool
        /// No relay took it yet: it can be sent again as it is.
        public let retryable: Bool
        /// Replies to an own listing call for the owner.
        public let notifies: Bool
        public let unseen: UInt64
        /// The author's hashtags, by spaces.
        public let tags: String
        /// In seconds.
        public let created: UInt64
        /// The price in nanogrin, to sort by.
        public let price: UInt64?
        /// The name of its picture.
        public let icon: String

        init?(_ value: JSONValue) {
            guard let id = value["id"].filled, id.utf8.count == 64 else { return nil }
            self.id = id
            title = Rules.clean(value["title"].string ?? "", as: .line).text
            guard !title.isEmpty else { return nil }
            text = Rules.clean(value["text"].string ?? "", as: .message).text
            category = value["category"].string ?? ""
            priceText = value["price"].filled.flatMap { try? Rules.amount(typed: $0) }?.text
            place = Rules.clean(value["location"].string ?? "", as: .line).text
            own = value["own"].isTrue
            external = value["others"].isTrue
            archived = value["archived"].isTrue || value["expired"].isTrue
            bookmarked = value["bookmarked"].isTrue
            pending = value["publication_pending"].isTrue || value["publication_working"].isTrue
            retryable = value["retryable_publication"].isTrue
            notifies = value["notifications"].isTrue
            unseen = value["unseen"].uint ?? 0
            tags = Rules.clean(value["tags"].array.prefix(8).compactMap(\.string).filter { $0 != "grinsight" && $0 != "grinsightlink" }.map { "#" + $0 }.joined(separator: " "), as: .line).text
            created = value["created_at"].uint ?? 0
            icon = value["icon"].filled ?? "other"
            price = value["price"].filled.flatMap { try? Rules.amount(typed: $0) }.flatMap { UInt64($0.nano) }
        }
    }

    public struct Board: Sendable, Equatable {
        public let available: Bool
        public let enabled: Bool
        /// `ready`, `starting`, `consent`, `off`, `unavailable`.
        public let phase: String
        /// `tor`, `direct`, `offline`.
        public let route: String
        public let directAllowed: Bool
        public let unseen: UInt64
        /// When the listings shown were read, while no relay has answered.
        public let kept: Date?
        /// The part of the board `kept` is about.
        public let keptOthers: Bool
        /// Whether a relay has answered for the listings shown; `nil`: none was asked yet.
        public let read: Bool?

        /// What a publication or a reply tells the wallet about the route: a
        /// direct one was agreed to. `nil`: it cannot be sent now.
        public var agreement: Bool? {
            switch route {
            case "tor": return false
            case "direct" where directAllowed: return true
            default: return nil
            }
        }
    }

    public func board() async throws -> Board {
        let status = try await host.call("host.board.status")
        return Board(available: status["available"].bool ?? true, enabled: status["enabled"].isTrue, phase: status["phase"].string ?? "unavailable",
                     route: status["route"].string ?? "offline", directAllowed: status["direct_allowed"].isTrue, unseen: status["unseen"].uint ?? 0,
                     kept: status["feed_read"].isTrue ? nil : status["feed_saved_at"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) },
                     keptOthers: status["feed_others"].isTrue, read: status["feed_read"].bool)
    }

    /// `direct`: the owner read that relays see the address of this computer.
    public func enableBoard(_ on: Bool, direct: Bool) async throws {
        var params: [String: JSONValue] = ["enabled": .bool(on), "confirmed": true]
        if on && direct { params["direct_allowed"] = true }
        _ = try await host.call("host.board.configure", .object(params))
    }

    public enum Shelf: String, Sendable, CaseIterable { case all = "public", mine, bookmarks, dialogs }

    public func listings(_ shelf: Shelf, others: Bool, refresh: Bool) async throws -> [Listing] {
        let key = switch shelf {
        case .all: "listings"
        case .mine: "my_listings"
        case .bookmarks: "bookmarks"
        case .dialogs: "dialogs"
        }
        var rows: [Listing] = []
        var offset: UInt64 = 0
        for page in 0..<32 {
            var params: [String: JSONValue] = ["others": .bool(others && shelf == .all), "view": .string(shelf.rawValue), "offset": .unsigned(offset)]
            if refresh && page == 0 { params["refresh"] = true }
            let answer = try await host.call("host.board.feed", .object(params))
            for row in answer[key].array.compactMap(Listing.init) where !rows.contains(where: { $0.id == row.id }) { rows.append(row) }
            guard let next = answer["next_offset"].uint, next > offset, next <= 500 else { break }
            offset = next
        }
        return rows
    }

    public func bookmark(_ listing: Listing, _ on: Bool) async throws {
        _ = try await host.call("host.board.bookmark", ["id": .string(listing.id), "enabled": .bool(on)])
    }

    /// Hides everything of this author.
    public func hide(_ listing: Listing) async throws { _ = try await host.call("host.board.hide", ["id": .string(listing.id)]) }

    public func withdraw(_ listing: Listing, agreed: Bool) async throws {
        _ = try await host.call("host.board.withdraw", ["id": .string(listing.id), "direct_confirmed": .bool(agreed)])
    }

    public struct Draft: Sendable, Equatable {
        public var title = ""
        public var text = ""
        /// `sell`, `buy`, `swap`, `services`, `work`, as the board writes them.
        public var category = "sell"
        public var price: Rules.Amount?
        public var place = ""
        public var tags: [String] = []
        var icon = ""
        public init() {}
    }

    /// Gives back when the board has taken the listing or its fate is with the wallet;
    /// a refusal is thrown, so that the form with the words stays.
    public func publish(_ draft: Draft, language: String, agreed: Bool) async throws {
        let made = try await host.call("host.board.publish", [
            "title": .string(draft.title), "text": .string(draft.text), "category": .string(draft.category),
            "price": JSONValue(draft.price?.text.replacingOccurrences(of: "\u{202F}", with: "")), "location": draft.place.isEmpty ? .null : .string(draft.place),
            "tags": .array(draft.tags.map(JSONValue.string)), "locale": .string(language), "direct_confirmed": .bool(agreed), "notifications": true, "icon": .string(draft.icon),
        ])
        guard let id = made["activity"]["id"].filled else { return }
        for _ in 0..<120 {
            try await Task.sleep(for: .milliseconds(500))
            guard let work = try? await host.call("host.board.status")["activity"], work["id"].string == id else { return }
            switch work["state"].string {
            case "working": continue
            case "refused": throw HostError.refused(name: "invalid_params", code: 0, reason: "")
            default: return
            }
        }
    }

    public struct Dialog: Sendable, Equatable, Identifiable {
        public struct Line: Sendable, Equatable, Identifiable {
            public let id: String
            public let mine: Bool
            public let text: String
            /// `text`, `contact_card`, `glaux_offer`.
            public let kind: String
            /// Where the wallet of a GlauxMail invitation is reached; `nil`: it is
            /// no invitation this version can check.
            public let destinations: String?
            public let accepted: Bool?
            /// A card that was accepted or declined.
            public let reviewed: Bool
            public let unseen: Bool
        }
        public let id: String
        public let name: String
        public let lines: [Line]
        /// The key of the person whose card was accepted here.
        public let person: String?
        /// Older messages stand before this one.
        public let older: UInt64?

        /// One that was removed, for the deals that are left of it.
        public static func removed(_ id: String) -> Dialog { Dialog(id: id, name: "", lines: [], person: nil, older: nil) }
    }

    /// The conversations about a listing, and who waits to be let in.
    public struct Dialogs: Sendable, Equatable {
        public let list: [Dialog]
        public let waiting: UInt64
        /// Some replies may not have been kept.
        public let overflow: Bool
        /// The message by which the next person is let in.
        public let next: String?
        /// The listing is the owner's: a conversation can be removed here.
        public let own: Bool
        /// Nobody is let in until so many conversations are removed.
        public let excess: UInt64
        /// Senders blocked under this listing.
        public let blocked: UInt64
        /// The first who waits: the message, and what it says.
        public let waiter: Waiter?
        public struct Waiter: Sendable, Equatable {
            public let id: String
            public let kind: String
            /// One line of a stranger's words.
            public let text: String
            /// How many messages of this person wait: all go together.
            public let count: UInt64
        }
        public static let none = Dialogs(list: [], waiting: 0, overflow: false, next: nil, own: false, excess: 0, blocked: 0, waiter: nil)
    }

    /// The conversations about a listing. The wallet gives the messages of one
    /// at a time: of `selected`, or of the first.
    public func dialogs(_ listing: Listing, selected: String?, before: UInt64? = nil, network: Network) async throws -> Dialogs {
        var params: [String: JSONValue] = ["id": .string(listing.id)]
        if let selected { params["thread"] = .string(selected) }
        if let before { params["before"] = .unsigned(before) }
        let read = try await host.call("host.board.thread", .object(params))
        let list = read["threads"].array.compactMap { thread -> Dialog? in
            guard let id = thread["id"].filled else { return nil }
            var person: String?
            if let card = thread["card"].filled, case .plain(let read)? = try? Rules.card(card, network: network) { person = read.key }
            return Dialog(id: id, name: Rules.clean(thread["name"].string ?? "", as: .name).text, lines: thread["messages"].array.compactMap { Self.line($0, network: network) },
                          person: person, older: thread["before"].uint)
        }
        return Dialogs(list: list, waiting: read["waiting"].uint ?? 0, overflow: read["overflow"].isTrue, next: read["next_request"].filled,
                       own: read["own"].isTrue, excess: read["to_remove"].uint ?? 0, blocked: read["blocked"].uint ?? 0,
                       waiter: read["next_waiting"]["id"].filled.map { id in
                           let kind = read["next_waiting"]["kind"].string ?? ""
                           let words = kind == "text" ? read["next_waiting"]["text"].string ?? "" : ""
                           return Dialogs.Waiter(id: id, kind: kind, text: Rules.clean(words, as: .line).text, count: read["next_waiting"]["count"].uint ?? 0)
                       })
    }

    private static func line(_ row: JSONValue, network: Network) -> Dialog.Line? {
        guard let id = row["id"].filled else { return nil }
        let kind = row["kind"].string ?? ""
        let raw = row["text"].string ?? ""
        var text = kind == "text" ? Rules.clean(raw, as: .message).text : ""
        if kind == "contact_card", case .plain(let card)? = try? Rules.card(raw, network: network) {
            text = [card.name, card.address?.full, card.npub].compactMap { $0 }.joined(separator: "\n")
        }
        let destinations = kind == "glaux_offer" ? (try? Rules.call("mail.offer", ["text": .string(raw)]))?.filled : nil
        var accepted: Bool?
        if row["delivery"].string == "accepted" { accepted = true }
        if row["delivery"].string == "refused" { accepted = false }
        return Dialog.Line(id: id, mine: !row["incoming"].isTrue, text: text, kind: kind, destinations: destinations, accepted: accepted, reviewed: row["reviewed"].isTrue,
                           unseen: row["incoming"].isTrue && row["unseen"].isTrue)
    }

    public func reply(_ text: String, listing: Listing, dialog: Dialog, agreed: Bool) async throws {
        _ = try await host.call("host.board.reply", [
            "id": .string(listing.id), "thread": .string(dialog.id), "text": .string(text), "direct_confirmed": .bool(agreed),
        ])
    }

    // ----- copies

    /// Saves everything but the coins into a file of its own password.
    public func exportCopy(to path: String, wallet: SecretBytes, file: SecretBytes, withoutExchange: Bool) async throws {
        let done = try await host.call("host.profile.export_transfer", ["path": .string(path), "without_exchange": .bool(withoutExchange)],
                                       secrets: [Secret("password", wallet), Secret("new_password", file), Secret("repeat_password", file.copy())], wait: .slow)
        guard let bytes = done["bytes"].uint, bytes > 0 else { throw RuleError("unconfirmed") }
    }

    /// The copy the wallet renews by itself in a folder chosen once. The words open it.
    public struct OwnCopy: Sendable, Equatable {
        public let available: Bool
        /// Empty: no folder was chosen.
        public let folder: String
        public let at: Date?
        /// A fixed code, if the last try did not succeed.
        public let problem: String?
        /// The name a newer copy found in the folder was kept under.
        public let kept: String?

        init(_ read: JSONValue) {
            available = read["available"].isTrue
            folder = read["folder"].string ?? ""
            at = read["at"].uint.map { Date(timeIntervalSince1970: TimeInterval($0)) }
            problem = read["problem"].filled
            kept = read["kept"].filled
        }
    }

    public func ownCopy() async throws -> OwnCopy { OwnCopy(try await host.call("host.copies.status")) }

    /// `nil` stops the copies; the file that is there stays.
    public func keepCopy(in folder: String?) async throws -> OwnCopy {
        OwnCopy(try await host.call("host.copies.choose", ["folder": folder.map { .string($0) } ?? .null], wait: .slow))
    }

    /// Whether a file is such a copy: it needs the words and no password.
    /// Only its first bytes are looked at; the wallet checks it all.
    public static func opensByWords(_ path: String) -> Bool {
        guard !path.isEmpty, let handle = FileHandle(forReadingAtPath: path) else { return false }
        defer { try? handle.close() }
        return (try? handle.read(upToCount: 17)) == Data("GrinSight-Move-1".utf8) + [2]
    }

    public struct Copy: Sendable, Equatable {
        public let made: Date
        public let contacts: UInt64
        public let messages: UInt64
        public let payments: UInt64
        public let groups: UInt64
        /// Payments that were not finished when the copy was made: they are not in it.
        public let unfinished: UInt64
        /// `nil`: this wallet's own address was not known to compare with.
        public let isOfThisWallet: Bool?
    }

    public func verifyCopy(at path: String, password: SecretBytes) async throws -> Copy {
        let found = try await host.call("host.profile.verify_transfer", ["path": .string(path)], secrets: [Secret("transfer_password", password)], wait: .slow)
        guard let made = found["created"].uint, made > 0, let address = found["address"].filled, let contacts = found["contacts"].uint,
              let messages = found["messages"].uint, let payments = found["payments"].uint, let groups = found["groups"].uint else {
            throw RuleError("transfer_contents")
        }
        let own = (try? await host.call("paycore.address"))?["address"].filled
        return Copy(made: Date(timeIntervalSince1970: TimeInterval(made)), contacts: contacts, messages: messages, payments: payments, groups: groups,
                    unfinished: found["unfinished"].uint ?? 0, isOfThisWallet: own.map { $0 == address })
    }
}
