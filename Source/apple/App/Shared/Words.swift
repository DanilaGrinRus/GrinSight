import Foundation
import GrinSightKit

/// The languages of the window, in the order of the list.
enum Language: String, CaseIterable, Identifiable {
    case en, ru, de, fr, zh, ko, ja, tr, es
    var id: String { rawValue }

    /// Each language by its own name.
    var title: String {
        switch self {
        case .en: return "English"
        case .ru: return "Русский"
        case .de: return "Deutsch"
        case .fr: return "Français"
        case .zh: return "中文"
        case .ko: return "한국어"
        case .ja: return "日本語"
        case .tr: return "Türkçe"
        case .es: return "Español"
        }
    }

    /// The folder of its words in the program.
    var folder: String { self == .zh ? "zh-Hans" : rawValue }

    static var ofSystem: Language {
        let code = Locale.preferredLanguages.first.map { String($0.prefix(2)) } ?? "en"
        return Language(rawValue: code) ?? .en
    }
}

/// The words of the chosen language. English is the key: a missing word is
/// shown in English, and `scripts/strings.py` does not let one be missing.
@MainActor
enum Words {
    private static var bundle: Bundle?
    static private(set) var language = Language.en

    static func use(_ language: Language) {
        self.language = language
        let path = language == .en ? nil : Bundle.main.path(forResource: language.folder, ofType: "lproj")
        bundle = path.flatMap { Bundle(path: $0) }
    }

    static func say(_ key: String) -> String { bundle?.localizedString(forKey: key, value: key, table: "Localizable") ?? key }

    /// For a table: the day and the time without a zone, in UTC.
    static func utc(_ date: Date) -> String {
        let clock = ISO8601DateFormatter()
        clock.formatOptions = [.withFullDate, .withTime, .withColonSeparatorInTime, .withDashSeparatorInDate, .withSpaceBetweenDateAndTime]
        return clock.string(from: date)
    }

    static func date(_ date: Date, time: Bool) -> String {
        date.formatted(Date.FormatStyle(date: .abbreviated, time: time ? .shortened : .omitted, locale: Locale(identifier: language.folder)))
    }
}

/// The words for `key` with `args` in the places of `{}`, in their order. The
/// key is always written out: `scripts/strings.py` collects them.
@MainActor
func L(_ key: String, _ args: String...) -> String {
    let words = Words.say(key)
    if args.isEmpty { return words }
    var out = ""
    var rest = args[...]
    for (index, part) in words.components(separatedBy: "{}").enumerated() {
        if index > 0 { out += rest.popFirst() ?? "" }
        out += part
    }
    return out
}

/// 4118626 as "4 118 626".
func spaced(_ number: UInt64) -> String {
    let digits = String(number)
    var out = ""
    for (index, digit) in digits.enumerated() {
        if index > 0, (digits.count - index).isMultiple(of: 3) { out.append(" ") }
        out.append(digit)
    }
    return out
}

/// What a refusal means to a person. The wallet's names are stable; its
/// English reasons are never shown.
@MainActor
enum Say {
    static func error(_ error: any Error) -> String {
        if let error = error as? HostError { return host(error) }
        if let error = error as? RuleError { return rule(error) }
        return L("The wallet refused")
    }

    static func rule(_ error: RuleError) -> String {
        switch error.code {
        case "empty": return L("Type an amount")
        case "characters": return L("Only digits and one point or comma in an amount")
        case "too_precise": return L("No more than nine digits after the point")
        case "too_large": return L("Too large an amount")
        case "zero": return L("The amount must be more than zero")
        case "quote_mismatch": return L("Cannot read the network fee")
        case "review_mismatch": return L("Cannot verify the details of this payment")
        case "no_words": return L("The wallet sent no words")
        case "no_text": return L("The wallet did not give the payment's text")
        case "not_a_payment": return L("This is not a payment that can be accepted")
        case "no_amount": return L("The payment names no amount")
        case "network_unknown": return L("Wallet network unavailable")
        case "settings_unreadable": return L("Network settings could not be read")
        case "nodes_unreadable": return L("The file with your nodes could not be read.")
        case "not_saved", "busy": return L("The settings could not be saved.")
        case "no_host": return L("A part of the program is missing. Install it again.")
        case "layout": return L("The wallet storage could not be opened. Close other copies of GrinSight and try again.")
        case "profile_choice": return L("The wallet you chose in the previous version is unavailable. Nothing was changed.")
        case "transfer_contents": return L("The file opened, but its contents do not pass the check of this version.")
        case "unconfirmed": return L("Could not confirm the transfer file was saved. Check the destination before trying again.")
        case "connection": return L("The connection preference could not be saved.")
        case "not_a_card": return L("This is not a GrinSight contact card")
        case "other_network": return L("An address of the other network")
        case "own_card": return L("This is your own contact card")
        case "card_unreadable": return L("Could not verify this card. Check the full link and the wallet network.")
        case "card_unavailable": return L("Could not verify the card. Check your channels and try again.")
        case "unconfirmed_contact": return L("Saving was not confirmed. Check the address book before retrying.")
        case "request_gone": return L("No signed requests to review.")
        case "move_unreadable": return L("Check the password, identity and signed data.")
        case "move_of_nobody": return L("No contact of this wallet has the old ID, or this contact has moved already. Nothing was changed.")
        case "no_key": return L("The wallet sent no key")
        case "no_contact": return L("No such contact")
        case "left_address": return leftAddress
        case "mail_payments_off": return L("Payments are switched off in GlauxMail.")
        default: return L("The wallet refused")
        }
    }

    static func address(_ error: any Error) -> String {
        switch (error as? RuleError)?.code {
        case "other_network": return L("An address of the other network")
        case "not_a_wallet": return L("This is not a Grin wallet address")
        case "left_address": return leftAddress
        case "mail_payments_off": return L("Payments are switched off in GlauxMail.")
        default: return L("Broken address: check all of it")
        }
    }

    static func host(_ error: HostError) -> String {
        switch error {
        case .timeout: return L("The wallet did not answer in time")
        case .gone: return L("The wallet is not running")
        case .refused(let name, _, let reason): return refused(name, reason)
        }
    }

    /// What stands in the way of a transfer file, on a line of its own.
    private static func pending(_ reason: String) -> String {
        let part = reason.split(separator: ":", maxSplits: 1).map(String.init)
        switch part.first ?? "" {
        case "payment", "automatic": return "\n" + L("Payment")
        case "mail", "glaux": return "\nGlauxMail"
        case "board": return "\n" + L("Board")
        case "order": return "\n" + L("Order in progress")
        case "exchange": return "\n" + (part.last == "order" ? L("Order in progress") : L("Exchange"))
        case "wallet": return "\n" + L("Wallet")
        default: return ""
        }
    }

    private static func refused(_ name: String, _ reason: String) -> String {
        switch name {
        case "wrong_password": return L("Could not unlock the profile. Check the wallet, keyboard layout and spaces. The profile file may also be damaged.")
        case "no_profile": return L("There is no wallet in this folder")
        case "profile_exists": return L("There is a wallet here already — a new one is not made over it")
        case "password_mark": return L("Could not save the change request. The password is unchanged.")
        case "already_unlocked": return L("The wallet is already open")
        case "guard": return L("The rollback guard does not match this wallet or is damaged. The wallet was not opened.")
        case "bad_mnemonic": return L("The words failed the check: check each word and their order")
        case "profile_damaged", "no_journal": return L("The wallet's files are damaged")
        case "profile_io": return L("The wallet's files could not be read or written")
        case "profile_busy", "busy_other_copy": return L("The wallet is open in another copy of GrinSight, possibly an older version. Close it and try again.")
        case "new_password_too_short": return L("Use at least twelve characters for the new password.")
        case "locked": return L("The wallet is locked")
        case "busy": return L("The wallet is busy, try again in a minute")
        case "insufficient_funds": return L("Not enough money with the fee")
        case "fee_consumes_amount": return L("The amount must be greater than the network fee")
        case "fee_shortfall":
            guard let missing = Rules.amountText(.string(reason)) else { return L("Not enough money with the fee") }
            return L("Need {} GRIN more to cover the amount and the fee", missing)
        case "send_quote_changed": return L("The payment amounts changed. Review the new fee before sending.")
        case "repeated_commitment": return L("Stopped: this key and amount would repeat an output the wallet already has. Nothing was made or sent. This should not happen: please report it.")
        case "bad_slate": return L("The text failed the check: it is another payment or it is damaged")
        case "codec": return L("This is not Slatepack text this wallet can read")
        case "not_found": return L("No such payment")
        case "conflict": return L("Another reply was already chosen for this payment")
        case "unknown_outcome": return L("Reopen the wallet and open this payment in All payments. If available, close the interrupted signing or send the funds back to yourself.")
        case "no_mailbox": return L("Delivery over Tor is not set up — send by hand")
        case "transport_starting": return L("Message delivery is starting")
        case "no_chain": return L("No connection to the chain")
        case "no_onion": return L("Tor for payments to an address is not set up — pass the text by hand")
        case "till_not_saved": return L("The order could not be saved. Nothing was accepted.")
        case "till_unavailable": return L("The orders could not be read. The wallet itself works.")
        case "till_same_sums": return L("Too many open orders of this sum. Close some of them.")
        case "till_too_small": return L("The smallest sum of an order is 0.001 GRIN.")
        case "till_gone": return L("The buyer's wallet no longer waits. Ask them to send the payment again.")
        case "till_other_sum": return L("The sum of this payment is not the sum of the order.")
        case "till_paid": return L("This order already has its payment or is closed.")
        case "till_old_payment": return L("This payment was received before. It does not pay this order.")
        case "till_not_accepted": return L("The payment was not accepted. Ask the buyer to send it again.")
        case "transfer_path": return L("Choose a local .gst file.")
        case "transfer_read": return L("The file could not be read.")
        case "transfer_write": return L("The file could not be written")
        case "transfer_not_a_file": return L("This is not a GrinSight transfer file.")
        case "transfer_format": return L("This transfer file has a format this version does not read.")
        case "transfer_other_network": return L("This transfer file is of another network (Mainnet or Testnet).")
        case "transfer_other_wallet": return L("This copy is of another wallet: it does not fit these words. No wallet was made.")
        case "transfer_password": return L("A file password has at least 12 characters.")
        case "transfer_damaged": return L("The file is damaged: its length does not fit. It may be cut off or joined with something else.")
        case "transfer_words_or_damaged": return L("The copy did not open: it is of another wallet, or the file was changed.")
        case "transfer_password_or_damaged": return L("The file did not open: the password is wrong or the file was changed. The two cannot be told apart.")
        case "transfer_contents": return L("The file opened, but its contents do not pass the check of this version.")
        case "transfer_invalid": return L("The wallet could not verify all profile data. No file was saved.")
        case "transfer_exchange_unreadable": return L("The exchange data of this wallet cannot be read here. No file was saved. You can save everything else without it.")
        case "transfer_limit": return L("The profile exceeds the 64 MiB limit. No file was saved.")
        case "transfer_pending": return L("Resolve the pending operation before saving the profile.") + pending(reason)
        case "till_full": return L("The point of sale holds 5,000 orders that may still be paid. Cancel some of them to take a new one.")
        case "till_wallet_silent", "deal_wallet_silent": return L("The wallet did not answer. Try again.")
        case "deal_unavailable": return L("The deals could not be read. The wallet and the board work.")
        case "deal_not_saved": return L("The deal could not be saved.")
        case "deal_full": return L("2,000 deals are kept and no more are taken.")
        case "deal_other": return L("This payment belongs to another deal.")
        case "deal_other_sum": return L("The sum of this payment is not the sum of the deal.")
        case "deal_no_payment": return L("The wallet has no such payment.")
        case "deal_settled": return L("This deal already has its payment or is closed.")
        case "board_direct_relays": return L("No relays are configured for direct classifieds.")
        case "board_private_reference": return L("Remove your wallet address and messaging key. Share contact details with a private contact card.")
        case "money_locked": return L("The money is locked: enter the password.")
        case "words_first": return L("Write the words down first: until then the wallet takes no money.")
        case "storage": return L("The wallet could not write its file. Free some disk space and open the wallet again.")
        case "board_no_key": return L("Your message key is not made yet, and the card carries it. Press “Create a message key” in My contact card first.")
        case "board_glaux_settings", "board_glaux_consent": return L("GlauxMail is not set up. Check it in Connection.")
        case "board_reply_length": return L("Reply is too long. Shorten the text.")
        case "board_listings_full": return L("The active listings limit has been reached.")
        case "board_contact_exists": return L("Your contact is published already. Withdraw it first, then publish a new one.")
        case "board_favorites_full": return L("The saved listings limit has been reached.")
        case "board_hidden_full": return L("The hidden list is full. Unhide an author to make room.")
        case "board_bookmarks_full": return L("Remove a bookmark to save another listing.")
        case "board_storage", "exchange_storage": return L("The module could not read its saved data.")
        case "own_point_save_unconfirmed": return L("Could not confirm that the wallet saved its starting point. Check Details and try again.")
        case "refused": return why(reason)
        default: return L("The wallet refused")
        }
    }

    private static func why(_ reason: String) -> String {
        switch reason {
        case "the search for old outputs is not over":
            return L("The wallet is still searching the chain for your old money (see Connection → Search for old money). Sending opens when the search is over: until then the balance is not final.")
        case "chain state unknown":
            return L("The wallet has not taken its first block yet. Wait until the main screen says “Verified”.")
        case "a contested operation exists: wait until its outcome is known":
            return L("An earlier payment is contested. If it stands under “Waiting for you”, decide about it there. Otherwise sending opens by itself in about 12 hours.")
        case "the invoice needs too many small outputs":
            return L("This invoice would take too many small outputs at once.")
        case "this payment is being taken back already", "this payment is being taken back":
            return L("This payment is being taken back already: the wallet does not send it again")
        case "the chosen outputs do not cover the amount and its fee":
            return L("The chosen outputs do not cover the amount and its fee: choose more, or let the wallet choose")
        case "a chosen output is marked not to be spent":
            return L("One of the chosen outputs is marked “not to be spent”")
        case "a chosen output cannot be spent now":
            return L("One of the chosen outputs cannot be spent now: it is held by another payment or is not mature yet")
        case "too many open drafts":
            return L("16 incoming payments or invoices are not finished, and the wallet takes no more. Cancel one you no longer need in “All payments” and try again.")
        case "invoice was abandoned":
            return L("You cancelled this invoice here. No payment was made on it. Issue a new one.")
        case "signing session ended; start a new exchange":
            return L("The exchange for this payment was cut short. Check the original payment before starting a new Slatepack.")
        case "the wallet has no transport identity":
            return L("Create a message key first")
        case "not a contact", "the recipient is not a contact":
            return L("This contact is no longer in the list: add it again")
        case "a payment to this contact still waits for its reply":
            return L("A payment to this contact still waits for the reply. Wait for it or cancel the payment first.")
        case "contact is not usable":
            return L("This contact cannot be saved: the name is too long or the key is damaged. Shorten the name and check the key.")
        case "that is this wallet's own key":
            return L("This is the key of this wallet, not of a contact.")
        case "too many contacts":
            return L("The contact list is full. Delete a contact you no longer need.")
        case "message is not usable":
            return L("The message is empty or too long")
        case "too many messages are waiting for this contact":
            return L("Too many messages to this contact are still waiting to be delivered: wait until they are")
        case "the mark belongs to the signed card":
            return L("This mark comes from the signed card. Take it off in “Saved cards”: compare the words there and answer that they differ.")
        case "payment request names another wallet":
            return L("This request names a different wallet.")
        case "payment request is for another network":
            return L("An address of the other network")
        default:
            if reason.contains("Tor is not ready yet") { return L("Tor is still connecting. Try again in a minute or pass the text by hand") }
            if reason.contains("the sender no longer waits") { return L("The sender's wallet no longer waits for the answer. No payment was made; ask them to send again") }
            if reason.contains("has left this address") { return leftAddress }
            if reason.contains("a reply is already here") { return L("The reply is already here — confirm the payment under “Waiting for you”") }
            return L("The wallet will not do this now: for example, the chain is not verified yet or the payment is closed")
        }
    }

    static var leftAddress: String {
        L("This person moved to another identity and left this address. Pay the new contact, or put the new address into this one.")
    }

    /// What the wallet waits for before it signs.
    static func wait(_ code: String) -> String {
        switch code {
        case "": return ""
        case "catch_up": return L("Waiting for verification up to the chain tip.")
        case "comparison": return L("The comparison point disagrees with the chain. Check it in Settings.")
        case "preliminary": return L("Chain verification is still preliminary.")
        case "time": return L("Waiting for confirmed network time.")
        case "recovery": return L("Waiting for the search for your older funds to finish.")
        default: return L("Waiting for a connection to verify the chain.")
        }
    }

    /// The word for where the wallet stands with the chain.
    static func mark(_ home: Home) -> String {
        if home.calm { return L("Verified") }
        switch home.mark {
        case "verified", "new_block": return L("Verified")
        case "searching": return L("Search for old money")
        case "catching_up": return L("Catching up")
        case "checking": return L("the chain is still being checked")
        case "no_chain": return L("The network check is missing")
        default: return L("No data about the chain yet")
        }
    }

    static func markDetail(_ home: Home) -> String {
        switch home.mark {
        case "catching_up":
            if let at = home.block, let tip = home.tip, let left = home.left, left > 0 {
                return L("block {} of {} · {} to go", spaced(at), spaced(tip), spaced(left))
            }
            return home.block.map { L("block {} · waiting for the tip", spaced($0)) } ?? ""
        case "new_block": return L("a new block is being added")
        default: return home.block.map { L("block {}", spaced($0)) } ?? ""
        }
    }

    static func who(_ payment: Payment) -> String {
        if let name = payment.name { return name }
        switch payment.who {
        case "exchange": return "OrkoSwap"
        case "taking_back": return L("To yourself: taking a payment back")
        case "to_self": return L("To yourself: outputs collected")
        case "invoice": return L("Invoice payment")
        case "own_invoice": return L("Your invoice")
        case "reward": return L("a block reward")
        case "payout": return L("Payouts")
        case "elsewhere": return L("Spent outside GrinSight")
        default: return payment.incoming ? L("Incoming") : L("Outgoing")
        }
    }

    /// The state of a payment. A code this version does not know is said to
    /// be unknown.
    static func state(_ payment: Payment) -> String {
        if let back = payment.back {
            switch back {
            case "too_late": return L("did not work: the payment reached a block first")
            case "under_way": return L("being taken back — one of the two will be in a block")
            default: return L("taken back — the money is yours again")
            }
        }
        if payment.torFailed { return L("Did not get through Tor") }
        let n = payment.count.map(spaced) ?? "—"
        let of = payment.of.map(spaced) ?? "—"
        switch payment.state {
        case "uncovered": return L("Could not verify this payment. Part of the kernel history is missing.")
        case "interrupted": return L("The payment was interrupted before it was confirmed. Nothing went out.")
        case "session_ended": return L("The exchange was cut short. Check this payment before starting a new Slatepack.")
        case "awaits_owner": return L("waiting for you to confirm")
        case "awaits_wallet": return L("The wallet will confirm it itself")
        case "in_network": return L("On its way · in the network")
        case "before_restore": return L("from before the restore — cannot be confirmed, the money is reserved")
        case "released": return L("reserve released manually; the payment may still go through")
        case "with_issuer": return L("you confirmed — whoever issued the invoice sends it to the network")
        case "prepared": return L("prepared, waiting for the reply")
        case "cancelled": return L("cancelled")
        case "outcome_unknown": return L("It is not known whether this payment went out. Check it before trying again.")
        case "awaits_chain": return L("The wallet is checking the chain and will then finish. Funds are reserved.")
        case "signed": return L("going to the network")
        case "in_block": return L("in a block")
        case "contested": return L("The outcome of this payment is not known yet. Do not pay again.")
        case "stopped": return L("not sent by itself — decide what to do with it")
        case "failed": return L("failed")
        case "proved_at_least": return L("Kernel proved in history · at least {} confirmations", n)
        case "proved": return L("Kernel proved in history · confirmations: {}", n)
        case "found_by": return L("found by the search for old money · in the chain by block {}", n)
        case "settled": return payment.incoming ? L("received · in block {}", n) : L("in block {}", n)
        case "gaining": return payment.of == nil ? L("in a block · confirmations: {}", n) : L("in a block · confirmations: {} of {}", n, of)
        case "reading_history": return L("Checking payment in kernel history…")
        case "signing_unknown": return L("Check this invoice. It is not known whether its payment went through.")
        case "key_reused": return L("cancelled: its key is already used by another copy of this wallet. Issue it again.")
        case "abandoned": return L("abandoned")
        case "catching_up": return L("in a block · the wallet is catching up with the tip")
        case "received": return L("received")
        case "preliminary": return L("preliminary")
        case "rechecking": return L("not in a block yet · checked again once the wallet has found its earlier coins")
        case "not_in_block": return L("not in a block yet")
        case "auto_waiting": return L("Reply sent. Money not received yet.")
        case "auto_expired": return L("No payment received in seven days.")
        case "spent_elsewhere": return L("in block {} · outputs: {}", n, of)
        case "from_copy": return L("From the copy")
        default: return L("state unknown")
        }
    }

    /// One step of a payment. Nobody is named for a confirmation that is done:
    /// the wallet may have given it by itself.
    static func step(_ step: Payment.Way.Step) -> String {
        let until = step.at.map { Words.date(Date(timeIntervalSince1970: TimeInterval($0)), time: true) }
        switch step.code {
        case "sent": return L("Sent to the recipient")
        case "not_reached": return L("The request did not reach the recipient in time")
        case "sending": return L("Being sent to the recipient")
        case "handing_over": return L("The payment text is on its way to the recipient")
        case "replied": return L("The recipient replied")
        case "no_reply": return until.map { L("The recipient did not reply by {}", $0) } ?? L("The recipient did not reply in time")
        case "awaiting_reply": return until.map { L("Waiting for a reply until {}. The recipient has to open their wallet", $0) } ?? L("Waiting for the recipient's reply")
        case "reply": return L("The recipient's reply")
        case "reply_confirmed": return L("Reply confirmed")
        case "confirmation": return L("Confirming the reply")
        case "checking_chain": return L("The wallet is checking the chain and will then finish")
        case "confirm": return L("You need to confirm")
        case "wallet_confirms": return L("The wallet will confirm it itself")
        case "handed_to_network": return L("Handed to the Grin network")
        case "going_to_network": return L("Going to the Grin network")
        case "network": return L("The Grin network")
        case "on_its_way": return L("On its way. It usually takes a few minutes")
        case "in_block": return L("In a block")
        case "you_replied": return L("You replied to the payment")
        case "sender_confirmed": return L("The sender confirmed the payment")
        case "awaiting_sender": return L("Waiting for the sender to confirm the payment and hand it to the network")
        case "almost_done": return L("Almost done")
        default: return L("state unknown")
        }
    }

    /// The line under the steps, about the money.
    static func note(_ code: String, reserved: String?) -> String {
        switch code {
        case "reserved_cancel": return L("{} GRIN is in reserve. Until the payment is confirmed by you or by the wallet, you can cancel it.", reserved ?? "—")
        case "reserved": return L("{} GRIN is in reserve until the payment is in a block.", reserved ?? "—")
        case "cancel": return L("Until the payment is confirmed by you or by the wallet, you can cancel it.")
        case "no_cancel": return L("This payment can no longer be cancelled.")
        case "hand_reply": return L("If the sender does not have your reply yet, hand its text to them. The money arrives when the payment is in a block.")
        case "comes_with_block": return L("The money arrives when the payment is in a block.")
        case "gaining": return L("The payment is in a block and becomes final after its confirmations.")
        default: return ""
        }
    }

    static func way(_ connection: Connection) -> String {
        switch connection.way {
        case "pending": return L("Not chosen yet")
        case "direct": return L("Work without Tor")
        case "tor": return L("Tor without bridges")
        case "obfs4": return L("Tor through obfs4 bridges")
        case "snowflake": return L("Tor through Snowflake")
        case "webtunnel": return L("Tor through WebTunnel")
        case "meek": return L("Tor through meek")
        case "own": return L("Tor through your own bridges")
        default: return L("state unknown")
        }
    }
}
