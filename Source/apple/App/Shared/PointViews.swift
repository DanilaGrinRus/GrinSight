import GrinSightKit
import SwiftUI

extension Say {
    /// What became of a point, by the codes of the shared rules.
    static func point(_ code: String, _ height: UInt64? = nil) -> String {
        let block = height.map(spaced) ?? "—"
        switch code {
        case "in_force", "taken": return L("Point in use: block {}", block)
        case "waiting_headers": return L("The point at block {} is saved. The wallet starts to use it when its own headers reach that block.", block)
        case "below_start": return L("Loading earlier headers to compare them with the point at block {}.", block)
        case "ahead_of_clock": return L("The block of this point is dated later than the clock of this device. Check the time.")
        case "other_branch", "point_other_branch": return L("This point belongs to another chain.")
        case "missing": return L("This wallet has no point of the chain yet. Choose a point file.")
        case "point_retired": return L("This point was made for an earlier version and is no longer accepted.")
        case "point_unbalanced": return L("This point does not prove the amount of coins. Choose the base.gszkr that does.")
        case "point_described": return L("The source described another point than it sent.")
        case "point_not_better", "nothing_new": return L("The point in use is not older.")
        case "point_storage": return L("Could not save the point. Check free space.")
        case "point_unreadable", "point_path": return L("Could not read the file.")
        case "asking", "checking": return L("Asking the source…")
        case "held": return L("The point of the source is here already.")
        case "error": return L("The points of this wallet cannot be read. Check access to the files.")
        case "home_over_tor": return L("This address is on your home network and cannot be reached over Tor. Name an address on the internet.")
        case "broken": return L("The source does not answer. The wallet will ask again.")
        default: return L("The point did not pass the check.")
        }
    }

    /// The state of giving the point out.
    static func share(_ code: String) -> String {
        switch code {
        case "idle": return L("No active transfer")
        case "sharing": return L("Sharing is on")
        case "sharing_waits": return L("The point is given out when the wallet is at the tip of the network.")
        case "lan_live": return L("Sharing verified checkpoints locally")
        case "lan_expired": return L("Local sharing stopped")
        case "lan_failed": return L("No private IPv4 address or free local port. Check your network.")
        case "network": return L("Transfer interrupted. Check the connection.")
        case "configuration": return L("Check the route, addresses and ports.")
        case "point_source": return L("Enter an IP address or a site name, and a port from 1024 to 65535.")
        case "storage": return L("Could not save the setting. Check free space.")
        default: return L("Status unavailable")
        }
    }

    static func point(import error: any Error) -> String {
        if (error as? RuleError)?.code == "file" { return L("Choose one readable .gszkr file.") }
        let name = (error as? HostError)?.name ?? ""
        switch name {
        case "invalid_params": return L("Choose one readable .gszkr file.")
        case "checkpoint_unavailable", "locked": return L("Wallet service is unavailable.")
        case "chain_busy": return L("The wallet is still checking the chain. Choose the file again in a moment.")
        case "checkpoint_import_refused": return point("point_refused")
        case _ where name.hasPrefix("point_"): return point(name)
        default: return L("Import not confirmed. Check the point in use before trying again.")
        }
    }

    static func point(save error: any Error) -> String {
        if (error as? RuleError)?.code == "folder" { return L("Could not check the destination. Choose a writable folder.") }
        switch (error as? HostError)?.name ?? "" {
        case "checkpoint_export_unavailable": return L("The chain is not ready to export this checkpoint. Check Details.")
        case "checkpoint_export_refused": return L("Could not create the file. Choose a new filename in a writable folder.")
        default: return L("Could not confirm the export. Check the chosen folder.")
        }
    }
}

/// The point this wallet's chain is compared with: save, bring, give out.
struct PointsView: View {
    @Environment(Session.self) private var session
    @State private var note = ""
    @State private var error = ""
    @State private var asks: Asking?
    @State private var previous: PreviousChain?

    enum Asking { case waypoint, transfer, previous }

    private var points: Points { session.points }

    var body: some View {
        Panel(title: L("Point of the chain")) {
            if let proof = points.proof {
                Hint(L("Headers from the first block to block {} are covered by a zero-knowledge proof (RISC Zero). The wallet checked the proof on this device, and its chain passes through that block.", spaced(proof)))
            } else if let waits = points.waits { Hint(Say.point(waits, points.waitsHeight)) }
            Hint(points.height != nil ? L("One public file: proof of all headers, kernels, outputs and the amount of coins. It holds no wallet data.")
                : L("Saving will be available when the point is in use and the coins agree with it."))
            HStack {
                WorkButton(L("Save the point")) { await save() }.disabled(points.height == nil)
                if session.network == .main { WorkButton(L("Choose a point file"), prominent: false) { await bring() } }
            }
            if !note.isEmpty { Text(note).textSelection(.enabled).fixedSize(horizontal: false, vertical: true) }
            ErrorLine(text: error)
            if points.waypoint != nil || points.canDecline || points.canRetry { Divider(); older }
            if let previous, previous.copies > 0 { Divider(); chain(previous) }
            Divider()
            SharePoints()
        }
        .task { previous = try? await session.wallet.previousChain() }
    }

    // what earlier versions left behind: shown only while it exists
    @ViewBuilder private var older: some View {
        if let state = points.waypoint, let height = points.waypointHeight {
            Line(L("Comparison with another device"), state == "matched" ? L("Matched at block {}.", spaced(height))
                : state == "conflict" ? L("The peers’ chain differs from the comparison point at block {}. Payments are not confirmed automatically for now.", spaced(height))
                : L("Waiting for block {}.", spaced(height)))
            if asks == .waypoint {
                confirm(L("Archive this comparison point? The wallet will stop checking this block against your other device."), L("Remove comparison point")) {
                    try await session.wallet.forgetWaypoint()
                    note = L("Comparison point archived.")
                }
            } else { Button(L("Remove comparison point")) { asks = .waypoint } }
        }
        if points.canDecline {
            if asks == .transfer {
                confirm(L("Discard the saved index for the transfer file? You can still use the verified checkpoint on this device."), L("Do not save the transfer file")) {
                    try await session.wallet.declineTransferFile()
                    note = L("The owner chose to skip the transfer file.")
                }
            } else { Button(L("Do not save the transfer file")) { asks = .transfer } }
        }
        if points.canRetry {
            WorkButton(L("Retry the transfer file"), prominent: false) {
                await act(L("Could not retry the transfer file. Check Details.")) {
                    try await session.wallet.retryTransferFile()
                    note = L("Retrying the transfer file.")
                }
            }
        }
    }

    @ViewBuilder private func chain(_ previous: PreviousChain) -> some View {
        Text(L("Previous chain data · Copies: {} · {} GB", String(previous.copies), Self.gigabytes(previous.bytes)))
        if asks == .previous {
            confirm(L("Delete saved copies of previous chain data? Your current chain and saved checkpoints will be kept."), L("Delete"),
                    failure: L("Could not finish deleting previous chain data. Reopen Details to check it.")) {
                self.previous = try await session.wallet.previousChain(delete: true)
                note = L("Previous chain data deleted.")
            }
        } else { Button(L("Delete previous chain data")) { asks = .previous } }
    }

    private static func gigabytes(_ bytes: UInt64) -> String {
        if bytes != 0 && bytes < 1_000_000 { return "<0.001" }
        let rest = String(bytes / 1_000_000 % 1000)
        return String(bytes / 1_000_000_000) + "." + String(repeating: "0", count: 3 - rest.count) + rest
    }

    private func confirm(_ question: String, _ yes: String, failure: String? = nil, _ action: @escaping @MainActor () async throws -> Void) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(question).fixedSize(horizontal: false, vertical: true)
            HStack {
                WorkButton(yes) {
                    await act(failure, action)
                    asks = nil
                }
                Button(L("Cancel")) { asks = nil }
            }
        }
        .panelled()
    }

    private func act(_ failure: String?, _ action: @MainActor () async throws -> Void) async {
        error = ""
        note = ""
        do { try await action() } catch { self.error = failure ?? Say.error(error) }
        session.refresh()
    }

    private func save() async {
        guard let height = points.height, let folder = await Platform.chooseFolder() else { return }
        error = ""
        note = ""
        do { note = L("Saved: {}", try await session.wallet.savePoint(height, into: folder)) } catch { self.error = Say.point(save: error) }
    }

    /// A file that does not pass changes nothing, so choosing it is the only question.
    private func bring() async {
        error = ""
        note = ""
        guard let path = await Platform.chooseFile(ending: "gszkr") else { return }
        do {
            let taken = try await session.wallet.bringPoint(path)
            note = Say.point(taken.state, taken.height)
        } catch { self.error = Say.point(import: error) }
        session.refresh()
    }
}

/// Gives the point out while this is on the screen, and asks one program on
/// this computer for newer points. Both are off until the owner turns them
/// on, and neither works over Tor.
private struct SharePoints: View {
    @Environment(Session.self) private var session
    @State private var state: PointShare?
    @State private var lan: String?
    @State private var listen = ""
    @State private var drafting = false
    @State private var from = ""
    @State private var error = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(L("GSZKR checkpoints")).font(.headline)
                Spacer()
                if let state { Text(state.tor ? "Tor" : L("Direct")).foregroundStyle(Paint.muted) }
            }
            if let state { controls(state) } else if error.isEmpty { Hint(L("Checking availability…")) }
            ErrorLine(text: error)
        }
        .task { await follow() }
        .onDisappear { leave() }
    }

    @ViewBuilder private func controls(_ state: PointShare) -> some View {
        if !state.isMain { Hint(L("Checkpoint transfers are available on Mainnet only.")) } else {
            Hint(L("The wallet checks every point itself. Sharing stops when you leave the session or change routes."))
            if state.tor { Hint(L("Checkpoint sharing is unavailable over Tor.")) }
            if state.serving || state.mode != "local" {
                HStack {
                    Text(state.serving ? L("Sharing is on") : L("Changing mode…"))
                    WorkButton(L("Stop transfers"), prominent: false) { await turn(.off, failure: L("Could not confirm that transfers stopped. Try again.")) }
                }
                if let lan, state.mode == "lan", state.serving {
                    Hint(L("Share this address with a compatible client. Keep this tab open."))
                    HStack {
                        Text(lan).font(.system(.title3, design: .monospaced)).textSelection(.enabled)
                        CopyButton(text: lan)
                    }
                }
            } else {
                if state.canLan && !drafting {
                    Hint(L("Use a trusted network. Devices matching the first three IPv4 numbers can fetch public checkpoints. Keep this tab open."))
                    WorkButton(L("Enable local network sharing"), prominent: false) { await turn(.localNetwork) }
                }
                if state.canShare { if drafting { address } else { Button(L("Share checkpoints")) { drafting = true } } }
            }
        }
        if state.canReceive { Divider(); receiving(state) }
        Divider()
        if let height = state.height { Text(Say.point("in_force", height)).font(.callout.bold()) }
        else if let waits = state.waits { Text(Say.point(waits, state.waitsHeight)).fixedSize(horizontal: false, vertical: true) }
        Text(Say.share(state.phase)).font(.callout).foregroundStyle(state.warns ? Paint.warn : Paint.muted).fixedSize(horizontal: false, vertical: true)
        Line(L("Archive"), number(state.archive))
        Line(L("Tip"), number(state.tip))
        if let hash = state.hash { Text(hash).font(.system(.caption, design: .monospaced)).textSelection(.enabled) }
        Line(L("This session"), "↓ \(number(state.received))    ↑ \(number(state.sent))")
    }

    @ViewBuilder private func receiving(_ state: PointShare) -> some View {
        if let listed = state.listed {
            Toggle(L("Get fresh points from nodes of the network"), isOn: Binding(get: { listed }, set: { on in Task { await receive(listed: on) } }))
            Hint(state.tor ? L("They are asked over Tor and do not see your IP address. The wallet checks every point itself.")
                : L("They see your IP address, as any Grin node does. The wallet checks every point itself."))
        }
        if let source = state.from {
            HStack {
                Text(L("Source of points: {}", source))
                WorkButton(L("Do not ask"), prominent: false) { await receive(nil) }
            }
            if let news = state.news { Hint(Say.point(news, ["waiting_headers", "below_start"].contains(news) ? state.waitsHeight : state.height)) }
        } else {
            TextField(L("Take new points from an address you choose"), text: $from, prompt: Text(verbatim: "IP:port")).textFieldStyle(.themed)
            Hint(state.tor ? L("An address on the internet. The source is asked over Tor and does not see your IP address. The wallet checks every point itself.")
                : L("This device, your home network or the internet. The source sees your IP address. The wallet checks every point itself."))
            WorkButton(L("Ask this source"), prominent: false) {
                let source = from.trimmingCharacters(in: .whitespacesAndNewlines)
                guard Rules.isPointSource(source) else { return error = Say.share("point_source") }
                await receive(source)
            }
            .disabled(from.isEmpty)
        }
    }

    private var address: some View {
        VStack(alignment: .leading, spacing: 8) {
            TextField(L("This device’s IP address and port from 1024 to 65535"), text: $listen).textFieldStyle(.themed)
            Hint(L("This opens a listening port to share verified public checkpoints. Other devices can see your IP address."))
            HStack {
                WorkButton(L("Enable sharing")) {
                    guard Rules.isListenAddress(listen) else { return error = L("Select a specific local IP and a port from 1024 to 65535.") }
                    await turn(.at(listen))
                }
                .disabled(listen.isEmpty)
                Button(L("Cancel")) { drafting = false }
            }
        }
    }

    private func number(_ value: UInt64?) -> String { value.map(spaced) ?? "—" }

    private func follow() async {
        while !Task.isCancelled && !session.ended {
            if let read = try? await session.wallet.pointShare(keeping: state?.serving == true && state?.mode == "lan" ? lan : nil) {
                state = read
                if read.mode != "lan" { lan = nil }
            }
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
        }
    }

    private func receive(listed on: Bool) async {
        error = ""
        do { state = try await session.wallet.receivePoints(fromListed: on) } catch { self.error = Say.error(error) }
    }

    private func turn(_ sharing: Wallet.Sharing, failure: String? = nil) async {
        error = ""
        do {
            let read = try await session.wallet.share(points: sharing)
            state = read
            lan = read.lan
            drafting = false
        } catch { self.error = failure ?? Say.error(error) }
    }

    private func receive(_ source: String?) async {
        error = ""
        do { state = try await session.wallet.receivePoints(from: source) } catch { self.error = Say.error(error) }
    }

    /// Leaving the page ends what was given out here.
    private func leave() {
        guard state?.mode != "local", state != nil, !session.ended else { return }
        let wallet = session.wallet
        Task { _ = try? await wallet.share(points: .off) }
    }
}

/// What the wallet offers about its starting point, on the main page.
struct PointRows: View {
    @Environment(Session.self) private var session
    @State private var error = ""

    var body: some View {
        if let old = session.points.old, !session.pointMade {
            VStack(alignment: .leading, spacing: 8) {
                Text(L("Starting point")).font(.headline)
                Hint(L("is {} blocks below the checked chain — with a new one the wallet opens faster next time", spaced(old)))
                WorkButton(L("Make a new point"), prominent: false) {
                    do {
                        try await session.wallet.makeOwnPoint()
                        session.pointMade = true
                        error = ""
                    } catch { self.error = Say.error(error) }
                    session.refresh()
                }
                ErrorLine(text: error)
            }
            .panelled()
        }
        if let folder = session.points.retired, folder != session.retiredTaken {
            VStack(alignment: .leading, spacing: 8) {
                Hint(L("Starting points from files are now disabled. The wallet starts from its built-in checkpoint, from the first block, or from a point it made. Your previous starting point was moved to this folder."))
                Text(folder).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                HStack {
                    Button(L("Open folder")) { if !Platform.open(folder: folder, inside: session.profile) { error = L("Could not open the folder. Copy the path to open it yourself.") } }
                    WorkButton(L("Got it"), prominent: false) {
                        do {
                            try await session.wallet.tookRetiredPoint()
                            session.retiredTaken = folder
                            error = ""
                        } catch { self.error = L("Could not dismiss the notice. Try again.") }
                    }
                }
                ErrorLine(text: error)
            }
            .panelled()
        }
    }
}
