import GrinSightKit
import SwiftUI

/// The nodes of the Grin network this wallet is connected to. Their addresses
/// are shown only when asked for.
struct PeersView: View {
    @Environment(Session.self) private var session
    @State private var peers: Peers?
    @State private var limits = Peers.Limits()
    @State private var column = Peers.Column.address
    @State private var turned = false
    @State private var revealed = false
    @State private var targets = ""
    @State private var replacing = false
    @State private var error = ""

    var body: some View {
        Panel(title: L("Grin peers")) {
            ErrorLine(text: error)
            if let peers {
                HStack {
                    if let overTor = peers.overTor { Text(overTor ? "Tor" : L("Direct")).font(.callout.bold()) }
                    Text(verbatim: "↓ " + peers.down + "   ↑ " + peers.up + " " + L("KiB/s")).font(.callout).monospacedDigit()
                    Spacer()
                    Button(revealed ? L("Hide addresses") : L("Show addresses")) { Task { await read(.look, reveal: !revealed) } }
                }
                HStack {
                    Picker(L("Sort"), selection: $column) { ForEach(Peers.Column.allCases, id: \.self) { Text(title($0)).tag($0) } }.fixedSize()
                    Button { turned.toggle() } label: { Image(systemName: turned ? "arrow.up" : "arrow.down") }.accessibilityLabel(L("Sort"))
                }
                if peers.rows.isEmpty { Hint(L("No connected peers.")) }
                ForEach(peers.rows) { row($0) }
                WorkButton(L("Replace slow peers"), prominent: false) { await read(.replace, reveal: revealed) }.disabled(!peers.canReplace)
                if let words = replacement(peers) { Hint(words) }
            } else if error.isEmpty { Hint(L("Checking peers…")) }
            DisclosureGroup(L("Thresholds")) {
                VStack(alignment: .leading, spacing: 8) {
                    Stepper(L("Minimum KiB/s") + ": " + String(limits.rate), value: $limits.rate, in: 8...4096, step: 8)
                    Stepper(L("Maximum ms") + ": " + String(limits.delay), value: $limits.delay, in: 50...10000, step: 50)
                    WorkButton(L("Apply"), prominent: false) { await read(.limits, reveal: revealed) }
                    Hint(L("The last minute counts. Speed is checked only during sustained downloads. Response is the median time to a work report after a ping."))
                    Hint(L("The wallet looks for replacements automatically and keeps each peer until a suitable one connects."))
                }
                .padding(.top, 8)
            }
            DisclosureGroup {
                VStack(alignment: .leading, spacing: 8) {
                    Hint(L("Grin P2P nodes only. Up to 8 addresses for this session. Applying replaces the list."))
                    TextField(text: $targets, prompt: Text(verbatim: "….onion:3414"), axis: .vertical) { Text(verbatim: ".onion") }.labelsHidden().lineLimit(2...8).textFieldStyle(.roundedBorder).autocorrectionDisabled()
                    HStack {
                        WorkButton(L("Apply"), prominent: false) { await read(.onions(targets), reveal: true) }.disabled(targets.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        WorkButton(L("Clear"), prominent: false) {
                            targets = ""
                            await read(.onions(""), reveal: revealed)
                        }
                    }
                }
                .padding(.top, 8)
            } label: { Text(verbatim: ".onion" + (peers.map { "  " + String($0.onionLive) + "/" + String($0.onions) } ?? "")) }
        }
        .task(id: "\(column.rawValue)\(turned)") {
            while !Task.isCancelled && !session.ended {
                await read(.look, reveal: revealed)
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
            }
        }
    }

    private func title(_ column: Peers.Column) -> String {
        switch column {
        case .address: return L("Peer")
        case .download: return L("Download")
        case .upload: return L("Upload")
        case .response: return L("Response")
        case .height: return L("Height")
        case .uptime: return L("Uptime")
        }
    }

    private func row(_ peer: Peers.Row) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(peer.address).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                Text(peer.way == "onion" ? "Tor · .onion" : peer.way == "tor" ? "Tor · IP" : "IP").font(.caption).foregroundStyle(Paint.muted)
                Spacer()
                Text(verbatim: "↓ " + peer.down + "  ↑ " + peer.up).font(.callout).monospacedDigit()
            }
            Text([state(peer.state), role(peer.role), peer.delay.map { String($0) + " " + L("ms") } ?? "—", L("Height") + " " + (peer.height.map { String($0) } ?? "—"), L("Uptime") + " " + Say.span(peer.age)]
                .joined(separator: " · "))
                .font(.caption).foregroundStyle(Paint.muted)
        }
        .accessibilityElement(children: .combine)
    }

    private func state(_ state: String) -> String {
        switch state {
        case "sampling": return L("Observing")
        case "rate": return L("Low download speed")
        case "delay": return L("Slow response")
        case "active": return L("Downloading")
        default: return L("Standing by")
        }
    }

    private func role(_ role: String) -> String {
        switch role {
        case "bulk": return L("Data only")
        case "headers": return L("Headers")
        case "sync": return L("Sync")
        default: return L("Chain tip")
        }
    }

    private func replacement(_ peers: Peers) -> String? {
        if peers.pending > 0 { return L("Looking for replacements ·") + " " + String(peers.pending) }
        if peers.requested == 0 { return replacing ? L("No persistently slow peers.") : nil }
        let done = L("Peers replaced ·") + " " + String(peers.done) + "/" + String(peers.requested)
        return peers.done < peers.requested ? done + ". " + L("We only disconnect a slow peer once a suitable replacement is connected.") : done
    }

    private func read(_ request: Peers.Request, reveal: Bool) async {
        do {
            let read = try await session.wallet.peers(request, limits: limits, reveal: reveal, sort: column, turned: turned)
            guard !Task.isCancelled else { return }
            peers = read
            revealed = reveal
            if request == .replace { replacing = true }
            error = ""
        } catch {
            guard !Task.isCancelled else { return }
            if case .onions = request { self.error = L("Check the Tor route and v3 addresses.") } else {
                peers = nil
                self.error = L("Peer information is unavailable.")
            }
        }
    }
}
