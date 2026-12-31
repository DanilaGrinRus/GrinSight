import GrinSightKit
import SwiftUI

extension Say {
    /// What a trouble is called, and what to do about it.
    static func trouble(_ kind: String) -> (title: String, help: String) {
        switch kind {
        case "anchor_storage":
            return (L("The wallet could not access the anchor files"), L("Check free space and access to the wallet folder, then retry sync."))
        case "archive_storage":
            return (L("The new archive could not be saved"), L("Check free space and access to the wallet folder, then retry sync."))
        case "history_read":
            return (L("Payment history could not be refreshed"), L("Check All payments again after the wallet responds."))
        case "contacts_read":
            return (L("Contacts could not be refreshed"), L("Open Contacts again after the wallet responds."))
        case "payment_command":
            return (L("Payment preparation could not be confirmed"), L("Check All payments before starting another payment."))
        case "message_send":
            return (L("Message submission could not be confirmed"), L("Check the conversation before sending the message again."))
        case "no_answer":
            return (L("The wallet does not answer"), L("Wait a few seconds. If it stays, lock the wallet and open it again."))
        case "offline_connection":
            return (L("No connection"), L("The wallet shows saved data."))
        case "relay_probe_fallback":
            return (L("No Nostr relays answered"), L("The wallet will use its built-in relays. Check them in connection settings."))
        case "legacy_bridges_unreadable":
            return (L("Could not import the old Tor bridges"), L("The old bridge file could not be read. Choose a connection method to continue."))
        case "no_chain":
            return (L("The network check is missing"), L("A part of the program is missing, so the balance cannot be checked. Start the program from its own folder or install it again."))
        case "chain_down":
            return (L("The network check stopped"), L("The wallet starts it again by itself. If this repeats, check the internet connection and free disk space."))
        case "chain_silent":
            return (L("The network check stopped answering"), L("It did not answer in time, so the wallet stopped it and starts it again by itself. This happens when the device is very busy or the disk is slow. The balance and history shown are the last checked ones. If this repeats, close other heavy programs, check the free disk space and send the error report."))
        case "chain_failing":
            return (L("The network check does not start"), L("It failed several times in a row. The wallet keeps trying, now with pauses of up to five minutes. The balance and history shown are the last checked ones; payments wait. Check the free disk space and the antivirus, then press “Restart the wallet”. If it does not help, send the error report."))
        case "chain_held":
            return (L("Another GrinSight process holds the files of the network check"), L("This wallet is open in another window, or a process of the last run has not ended yet — it happens when the wallet is opened again right after it was closed. Close the other window if there is one, then press “Restart the wallet”: its processes are started anew and the password is asked for again. One wallet is opened in one place at a time."))
        case "not_sent":
            return (L("A transaction is not sent yet"), L("It is sent again by itself. Check the connection. Open the payment in All payments: there you can send it to the network again now. If Tor is closed on this network: try Tor bridges, or switch Tor off — the node then sees your address."))
        case "delivery_down":
            return (L("Message delivery stopped"), L("Payments still go by hand (Slatepack). It is started again by itself; Tor may be blocked on this network."))
        case "delivery_failing":
            return (L("Message delivery does not start"), L("It failed several times in a row. The wallet keeps trying, now with pauses of up to two minutes. Payments still go by hand (Slatepack). Check the internet connection; Tor may be blocked on this network — then choose another connection in the network settings. If it does not help, send the error report."))
        case "relays_partly":
            return (L("Some delivery servers do not answer"), L("Messages and payments go through the servers that work. If a server stays silent for long, replace it in the connection settings."))
        case "delivery_problem":
            return (L("Message delivery is hindered"), L("The delivery server or Tor does not answer. Sending is retried; a payment can go by hand meanwhile."))
        case "branch_budget":
            return (L("This wallet has opened many key branches"), L("More than 100 key branches were opened: after restores from the words, rollbacks of the wallet files or copies on other devices. Each new branch adds a very small chance that a key repeats. Payments still work. When convenient, move the money to a wallet made from new words."))
        case "keys_elsewhere":
            return (L("These words are used in another wallet too"), L("Keys of these words that this wallet did not give out appeared on the chain: another wallet (grin-wallet or a second GrinSight) uses the same words. Do not keep both open at the same time: both may try to spend the same coins, and a payment can fail."))
        case "coin_returned":
            return (L("A coin you had spent is back"), L("A payment arrived with a key that this wallet had already used and spent. The old transaction that spent it can be sent again, and this coin would then go to its former recipient. Your next payment spends it first, unless you marked it “not to be spent” or it is worth less than its fee. You can also find it under “Manage coins”, marked “came back after it was spent”, and move it to a new key."))
        case "wallet_storage":
            return (L("The wallet cannot write its file"), L("The disk is full, or the folder of the wallet cannot be written. Until the wallet is opened again it follows neither the chain nor payments, and nothing can be sent. The money is not affected. Free some space, then press “Restart the wallet”."))
        case "copy_stopped":
            return (L("The copy of your contacts is not renewed"), L("For a day or longer the wallet has not been able to write it into the chosen folder. The money is not affected. Open “Save a copy” in Settings to see why, or choose another folder."))
        case "auto_receive_setup":
            return (L("Automatic receive could not be enabled"), L("The wallet could not save the setting. Check access to the wallet files. Incoming payments can still be approved manually."))
        case "address_quiet":
            return (L("Your address has not been announced through Tor"), L("Tor has been connecting or announcing your address for more than ten minutes. Until it is announced, payments to your address cannot arrive; a payment can go by hand (Slatepack). The wallet keeps trying by itself. Check the internet connection; if Tor is blocked on this network, add bridges or choose another connection in the network settings."))
        case "address_tor":
            return (L("Tor for your address does not work"), L("The wallet starts it again by itself. Meanwhile payments to an address go by hand: the Slatepack text. Check the internet connection if this stays."))
        case "no_peers":
            return (L("No Grin node is connected"), L("The wallet keeps looking for nodes by itself. Check the internet connection. If Tor is closed on this network, try Tor bridges or another connection method in the connection settings."))
        case "sync_stalled":
            return (L("The chain check has not moved for a while"), L("Nodes are connected, but nothing new has been checked for 15 minutes. The wallet keeps trying by itself and no saved data is lost. Check the internet connection; the synchronisation block shows the details."))
        case "disk_space":
            return (L("Not enough free disk space"), L("The chain check is paused and goes on by itself once space is freed. The wallet deletes nothing."))
        case "clock_far":
            return (L("The clock of this device looks wrong"), L("Set the date, the time and the time zone, or turn on automatic time. Meanwhile the wallet takes the time from independent servers. If too few of them answer, it cannot confirm the chain tip."))
        case "stricter_ended":
            return (L("A stricter check of the chain has ended"), L("A file in the folder of this wallet had asked for an extra check before every payment. That check is no longer part of the wallet: payments go by the usual checks, the same as in every GrinSight wallet. Nothing is needed from you. This message goes away in a week."))
        case "tor_send":
            return (L("A payment did not reach the address over Tor"), L("The money stays reserved. Open “All payments”, show the payment's text and send it over Tor again or pass it by hand; or cancel the payment under “Waiting for you”."))
        default: return (L("A trouble this version does not know"), "")
        }
    }

    /// The line under a trouble: since when, how much is missing, or the
    /// helper's own words.
    static func detail(_ entry: Troubles.Entry, _ troubles: Troubles) -> String {
        if let since = entry.since { return entry.kind == "sync_stalled" ? L("last progress at {}", Words.date(since, time: true)) : L("since {}", Words.date(since, time: true)) }
        if entry.kind == "disk_space", entry.open, let space = troubles.space { return L("Need about {} GB, {} GB free", space.needed, space.free) }
        return entry.detail
    }

    static func part(_ part: String) -> String {
        switch part {
        case "chain": return L("Grin network")
        case "messages": return L("Messages")
        case "nodes": return L("Nodes")
        case "board": return L("Board")
        case "exchange": return L("Exchange")
        case "mail": return "GlauxMail"
        default: return L("Your address")
        }
    }

    static func move(_ move: Troubles.Move) -> String {
        Words.date(move.at, time: true) + " · " + part(move.part) + ": " + tone(move.tone) + (move.detail.isEmpty ? "" : " · " + move.detail)
    }

    static func tone(_ tone: String) -> String {
        switch tone {
        case "ready": return L("Ready")
        case "working": return L("In progress")
        case "off": return L("Off")
        default: return L("Unavailable")
        }
    }

    /// The report to pass on: names and times, no words of a helper, no
    /// address, no payment.
    static func report(_ troubles: Troubles) -> String {
        var lines = ["GrinSight " + (Bundle.main.object(forInfoDictionaryKey: "GrinSightRelease") as? String ?? "")]
        for row in troubles.report { lines.append(trouble(row.kind).title + " — " + timing(row)) }
        if !troubles.services.isEmpty { lines.append(L("Services at the last check") + " — " + troubles.services) }
        return lines.joined(separator: "\n")
    }

    static func timing(_ row: Troubles.Row) -> String {
        let start = Words.date(row.episodes > 1 ? row.last : row.first, time: true)
        var parts = [row.isCommand ? L("Failed {}", start) : row.resolved != nil && row.episodes > 1 ? L("Last seen {}", start) : L("Since {}", start)]
        if row.episodes > 1 { parts.append(L("{} occurrences", String(row.episodes))) }
        if let resolved = row.resolved {
            let end = Words.date(resolved, time: true)
            parts.append(row.isCommand ? L("Successful attempt {}", end) : L("Cleared {}", end))
        }
        return parts.joined(separator: " · ")
    }

    static func log(_ log: [LoggedError]) -> String {
        log.map { line in Words.date(line.last, time: true) + (line.count > 1 ? " ×" + String(line.count) : "") + " · " + line.source + ": " + line.text }.joined(separator: "\n")
    }
}

/// What is wrong now and what was, the report to copy, the errors that were
/// shown, and how the connections went.
struct TroublesView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var part = Part.now
    @State private var log: [LoggedError] = []
    @State private var error = ""

    enum Part: String, CaseIterable, Identifiable {
        case now, report, log, moves
        var id: String { rawValue }
        @MainActor var title: String {
            switch self {
            case .now: return L("Problems")
            case .report: return L("Error report")
            case .log: return L("Logs")
            case .moves: return L("Connection")
            }
        }
    }

    var body: some View {
        let troubles = session.troubles
        Panel(title: L("Problems")) {
            Picker(L("Show"), selection: $part) { ForEach(Part.allCases) { Text($0.title).tag($0) } }.pickerStyle(.segmented).labelsHidden()
            switch part {
            case .now:
                if troubles.entries.isEmpty { Hint(L("No errors in this session.")) }
                ForEach(Array(troubles.entries.enumerated()), id: \.offset) { _, entry in row(entry, troubles) }
            case .report:
                if troubles.report.isEmpty { Hint(L("No errors to report.")) } else {
                    ForEach(Array(troubles.report.enumerated()), id: \.offset) { _, row in Line(Say.trouble(row.kind).title, Say.timing(row)) }
                    if !troubles.services.isEmpty { Line(L("Services at the last check"), troubles.services) }
                    HStack {
                        CopyButton(text: Say.report(troubles))
                        save(Say.report(troubles), "grinsight-problems.txt")
                    }
                }
            case .log:
                Hint(L("Every error of this session once, with how many times it came. Kept only until the wallet is closed; nothing is sent anywhere."))
                if log.isEmpty { Hint(L("No errors in this session.")) } else {
                    HStack {
                        CopyButton(text: Say.log(log))
                        save(Say.log(log), "grinsight-log.txt")
                    }
                }
                ForEach(Array(log.enumerated()), id: \.offset) { _, line in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(line.source + (line.count > 1 ? " ×" + String(line.count) : "") + " · " + Words.date(line.last, time: true)).font(.caption.bold())
                        Hint(line.text)
                    }
                    .accessibilityElement(children: .combine)
                }
            case .moves:
                if troubles.moves.isEmpty { Hint(L("Not checked")) } else { save(troubles.moves.map(Say.move).joined(separator: "\n"), "grinsight-network.txt") }
                ForEach(Array(troubles.moves.enumerated()), id: \.offset) { _, move in
                    Line(Words.date(move.at, time: true) + " · " + Say.part(move.part), Say.tone(move.tone) + (move.detail.isEmpty ? "" : " · " + move.detail))
                }
            }
            ErrorLine(text: error)
        }
        .task(id: part) { log = Troubles.log() }
    }

    private func save(_ text: String, _ name: String) -> some View {
        WorkButton(L("Save to a file"), prominent: false) { error = await Platform.save(Data((text + "\n").utf8), name: name) ?? "" }
    }

    private func row(_ entry: Troubles.Entry, _ troubles: Troubles) -> some View {
        let said = Say.trouble(entry.kind)
        let when = Words.date(entry.at, time: true)
        let detail = Say.detail(entry, troubles)
        return VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(said.title).fontWeight(entry.open ? .semibold : .regular)
                Spacer()
                Text(entry.mending ? L("{} · the wallet is fixing it", when) : entry.open ? when : L("{} · gone", when)).font(.caption).foregroundStyle(Paint.muted)
            }
            if entry.open {
                Hint(said.help)
                if entry.kind == "offline_connection" { Button(L("Connection")) { session.show(.connection) } }
                if entry.restart { WorkButton(L("Restart the wallet"), prominent: false) { await model.restart() } }
            }
            if !detail.isEmpty { Text(detail).font(.caption).foregroundStyle(Paint.muted).textSelection(.enabled) }
        }
        .panelled()
    }
}

/// One line on the first page while something needs the owner.
struct TroubleLine: View {
    @Environment(Session.self) private var session

    var body: some View {
        if let kind = session.troubles.headline {
            Card {
                VStack(alignment: .leading, spacing: 2) {
                    Text(Say.trouble(kind).title).fontWeight(.semibold)
                    if session.troubles.active > 1 { Hint(L("and {} more", String(session.troubles.active - 1))) }
                }
                Spacer()
                Button(L("Look")) { session.sheet = .troubles }
            }
        }
    }
}
