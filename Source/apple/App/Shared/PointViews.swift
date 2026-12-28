import GrinSightKit
import SwiftUI

extension Say {
    /// The state of giving public proofs out, by the codes of the shared rules.
    static func share(_ share: PointShare) -> String {
        var lines: [String] = []
        let bundle = share.bundle.map { Self.bundle($0, why: share.bundleWhy) }
        let settled = ["idle", "received", "verified", "applied", "m6_waiting", "m6_applied", "m6_rejected"].contains(share.phase)
        if let bundle, settled {
            lines.append(bundle)
        } else {
            if share.phase == "m6_rejected", let issue = share.issue { lines.append(range(issue)) } else { lines.append(phase(share.phase)) }
            if let bundle { lines.append(bundle) }
        }
        if share.phase != "m6_rejected", let issue = share.issue { lines.append(range(issue)) }
        if let height = share.bundleHeight { lines.append(L("Active set") + " · " + spaced(height)) }
        if let needed = share.needed { lines.append(L("To restore block {}, use exact copies of the built-in .gsz and .gsk51 files.", spaced(needed))) }
        if let ranges = share.ranges { lines.append(L("Active range proof") + " · " + spaced(ranges)) }
        if share.serving {
            let what = share.sharesRanges ? L("\nSharing headers, kernels and range proofs") : L("\nSharing headers and kernels only")
            lines.append(what.trimmingCharacters(in: .newlines))
        }
        return lines.joined(separator: "\n")
    }

    private static func bundle(_ stage: String, why: String) -> String {
        let words: String
        switch stage {
        case "received": words = L("Files received. Checking four proofs.")
        case "verified": words = L("Proofs verified. Checking the selected chain…")
        case "waiting": words = why == "m6_before_archive" ? L("Checkpoint proofs verified.") : L("Proofs verified. Waiting for local state.")
        case "applied": words = L("Checkpoint applied")
        default: words = why.isEmpty || why == "other" ? phase("verification") : L("Checkpoint rejected")
        }
        let detail: String
        switch why {
        case "", "other": return words
        case "m6_before_archive": detail = range("before_archive")
        case "m6_bitmap_unavailable": detail = range("bitmap")
        case "m6_bitmap", "m6_branch", "m6_header_roots": detail = range("chain")
        case "m6_headers": detail = L("Waiting for headers")
        case "m6_waiting_blocks": detail = L("Waiting for blocks")
        case "m6_unavailable": detail = L("Waiting for the archive")
        case "m6_storage": detail = range("storage")
        default: detail = phase(why)
        }
        return words + " " + detail
    }

    private static func range(_ issue: String) -> String {
        switch issue {
        case "missing": return L("No source supplied a range proof for this pair.")
        case "network": return L("Could not download the range proof. Check the connection.")
        case "timeout": return L("Range proof request timed out.")
        case "storage": return L("Could not save the range proof. Check available storage.")
        case "chain": return L("The range proof does not match the selected chain.")
        case "before_archive": return L("The range proof predates the archive. Later changes require local verification.")
        case "bitmap": return L("The output bitmap at the range proof height is unavailable.")
        case "retry": return L("The range proof could not be applied. Retry after sync.")
        case "failed": return L("Range proof failed verification.")
        default: return L("Range proof status unavailable.")
        }
    }

    private static func phase(_ code: String) -> String {
        switch code {
        case "lan_failed": return L("No private IPv4 address or free local port. Check your network.")
        case "lan_expired": return L("Local sharing stopped")
        case "lan_live": return L("Sharing verified checkpoints locally")
        case "history_unavailable": return L("This checkpoint predates the available sums. Local verification is required.")
        case "m6_waiting": return L("Rechecking sums before applying the range proof…")
        case "m6_applied": return L("Range proof verified and saved")
        case "m6_rejected": return L("The range proof could not be applied")
        case "idle": return L("No active transfer")
        case "search": return L("Looking for checkpoints")
        case "received": return L("Pair received. Checking proofs…")
        case "verified": return L("Proofs verified. Checking the selected chain…")
        case "linked": return L("Link to the selected chain verified")
        case "applied": return L("Checkpoint pair applied")
        case "clock": return L("Check the device clock before continuing.")
        case "storage": return L("Could not save the pair. Check available storage.")
        case "wrong_network": return L("The source serves a different network.")
        case "program": return L("Unsupported proof program.")
        case "framing": return L("Malformed or unsupported service response.")
        case "digest": return L("File checksum mismatch.")
        case "metadata": return L("The proofs contradict the catalogue.")
        case "boundary": return L("Header and kernel proofs refer to different blocks.")
        case "proof_m3": return L("Header proof failed verification.")
        case "proof_m5": return L("Kernel proof failed verification.")
        case "proof_m51", "history_required": return L("Import exact copies of the built-in .gsz and .gsk51 files.")
        case "proof_m6", "m6_invalid": return L("Range proof failed verification.")
        case "verification", "incomplete", "proof": return L("Checkpoint rejected. Use exact copies of the built-in files for Mainnet block 4 149 868.")
        case "invalid": return L("The pair failed verification.")
        case "no_source": return L("No compatible sources available.")
        case "old": return L("The candidate does not improve the current checkpoint.")
        case "conflict": return L("The pair conflicts with the selected chain.")
        case "import": return L("Keeping the checkpoint you imported.")
        case "network": return L("Transfer interrupted. Check the connection.")
        case "configuration": return L("Check the route, addresses and ports.")
        case "busy": return L("The service is busy. Try again in a few seconds.")
        default: return L("Status unavailable")
        }
    }

    static func point(import error: any Error) -> String {
        if let error = error as? RuleError {
            switch error.code {
            case "pair": return L("Select one readable .gsz and one .gsk51 file from the same checkpoint.")
            case "incomplete": return L("Use four readable files with the same name and different extensions. To import only two, choose headers and kernel history.")
            default: break
            }
        }
        switch (error as? HostError)?.name ?? "" {
        case "checkpoint_import_refused": return L("Checkpoint rejected. Use exact copies of the built-in files for Mainnet block 4 149 868.")
        case "checkpoint_unavailable", "locked": return L("Wallet service is unavailable.")
        case "invalid_params": return L("Select one readable .gsz and one .gsk51 file from the same checkpoint.")
        default: return L("Kernel history import not confirmed. Check the active checkpoint and free space before trying again.")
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

/// The public proofs this wallet starts from: save, bring back, give out.
struct PointsView: View {
    @Environment(Session.self) private var session
    @State private var picking = false
    @State private var files: Points.Files = .headers
    @State private var chosen: PointFiles?
    @State private var note = ""
    @State private var error = ""
    @State private var asks: Asking?
    @State private var previous: PreviousChain?

    enum Asking { case waypoint, transfer, previous }

    private var points: Points { session.points }

    var body: some View {
        Panel(title: L("Proof checkpoints")) {
            if let proof = points.proof {
                Hint(points.matched
                    ? L("Headers from the first block to block {} are covered by a zero-knowledge proof (RISC Zero). The wallet checked the proof on this device, and its chain passes through that block.", spaced(proof))
                    : L("Matching the chain with the zero-knowledge proof up to block {}.", spaced(proof)))
            }
            if !Platform.isPhone { saving }
            if session.network == .main { Divider(); bringing }
            if !note.isEmpty { Text(note).textSelection(.enabled).fixedSize(horizontal: false, vertical: true) }
            ErrorLine(text: error)
            if points.waypoint != nil || (points.canDecline && !Platform.isPhone) || points.canRetry { Divider(); older }
            if let previous, previous.copies > 0 { Divider(); chain(previous) }
            Divider()
            SharePoints()
        }
        .task { previous = try? await session.wallet.previousChain() }
    }

    @ViewBuilder private var saving: some View {
        Hint(points.height != nil ? L("Only verified public files are included. Each proof is a separate file.") : L("Saving will be available after the wallet verifies a checkpoint."))
        Row {
            WorkButton(L("Save all checkpoints")) { await save(points.all) }
            Button(L("Save selectively")) { picking.toggle() }
        }
        .disabled(points.height == nil)
        if picking && points.height != nil {
            Toggle(L("Block headers"), isOn: file(.headers))
            if points.hasKernels { Toggle(points.history != nil ? L("Transaction kernel history") + " (M5 + M5.1)" : L("Transaction kernels"), isOn: file(.kernels)) }
            if points.ranges { Toggle(L("Range proofs"), isOn: file(.ranges)) }
            if points.history != nil { Hint(L("To import a checkpoint, keep block headers and kernel history together.")) }
            WorkButton(L("Save selected"), prominent: false) { await save(files.intersection(points.all)) }.disabled(files.intersection(points.all).isEmpty)
        }
    }

    private func file(_ one: Points.Files) -> Binding<Bool> {
        Binding(get: { files.contains(one) }, set: { if $0 { files.insert(one) } else { files.remove(one) } })
    }

    @ViewBuilder private var bringing: some View {
        if let chosen {
            Hint(chosen.isBundle
                ? L("Four files selected. This wallet will require kernel history after import. Range proofs apply only after a local state check.")
                : L("Two files selected. After import this wallet will require kernel history. Older checkpoints without it will no longer work."))
            Row {
                WorkButton(L("Verify and import checkpoint")) { await bring(chosen) }
                Button(L("Cancel")) { self.chosen = nil }
            }
        } else {
            Hint(L("Only exact copies of the built-in Mainnet checkpoint at block 4 149 868 are accepted. For the complete set, select one file on desktop or all four on Android.") + "\n.gsz · .gskpoint · .gsk51 · .gsrpoint")
            WorkButton(L("Choose a complete checkpoint"), prominent: false) { await choose(bundle: true) }
            WorkButton(L("Choose block headers and kernel history"), prominent: false) { await choose(bundle: false) }
        }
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
        if points.canDecline, !Platform.isPhone {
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
            Row {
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

    private func save(_ files: Points.Files) async {
        guard let folder = await Platform.chooseFolder() else { return }
        error = ""
        note = ""
        do { note = L("Saved: {}", try await session.wallet.savePoint(files, of: points, network: session.network, into: folder)) } catch { self.error = Say.point(save: error) }
    }

    private func choose(bundle: Bool) async {
        error = ""
        note = ""
        var paths: [String] = []
        for ending in bundle ? ["gsz"] : ["gsz", "gsk51"] {
            guard let path = await Platform.chooseFile(ending: ending, wholeSet: bundle) else { return }
            paths.append(path)
        }
        do { chosen = try Rules.pointFiles(paths, bundle: bundle) } catch { self.error = Say.point(import: error) }
    }

    private func bring(_ files: PointFiles) async {
        chosen = nil
        do {
            let height = try await session.wallet.bringPoint(files)
            note = files.isBundle ? L("Four proofs verified at block {}. Check local state and sync progress separately.", spaced(height))
                : L("Kernel history imported at block {}. Check synchronisation separately.", spaced(height))
        } catch { self.error = Say.point(import: error) }
        session.refresh()
    }
}

/// Gives the verified public files out while this is on the screen. It is
/// always off until the owner turns it on, and never works over Tor.
private struct SharePoints: View {
    @Environment(Session.self) private var session
    @State private var state: PointShare?
    @State private var lan: String?
    @State private var listen = ""
    @State private var drafting = false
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
            Hint(L("Only built-in checkpoints are accepted. Sharing stops when you leave the session or change routes."))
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
        Text(Say.share(state)).font(.callout.bold()).foregroundStyle(state.warns ? Paint.warn : Paint.text).fixedSize(horizontal: false, vertical: true)
        if let candidate = state.candidate { Hint(L("Candidate height") + " · " + spaced(candidate)) }
        Line("M3 + M5", number(state.height))
        Line("M5.1", number(state.history))
        Line("M6", number(state.ranges))
        Line(L("Archive"), number(state.archive))
        Line(L("Tip"), number(state.tip))
        Line(L("Active headers and kernels"), state.source == "local" ? L("Local") : state.source == "peer" ? L("Received from a peer") : "—")
        if let hash = state.hash { Text(hash).font(.system(.caption, design: .monospaced)).textSelection(.enabled) }
        Line(L("Last checked"), state.checked.map { Words.date($0, time: true) } ?? "—")
        Line(L("This session"), "↓ \(number(state.received))    ↑ \(number(state.sent))")
    }

    private var address: some View {
        VStack(alignment: .leading, spacing: 8) {
            TextField(L("This device’s IP address and port from 1024 to 65535"), text: $listen).textFieldStyle(.roundedBorder)
            Hint(L("This opens a listening port to share verified public checkpoints. Other devices can see your IP address."))
            Row {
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

    private func turn(_ sharing: Wallet.Sharing, failure: String? = nil) async {
        error = ""
        do {
            let read = try await session.wallet.share(points: sharing)
            state = read
            lan = read.lan
            drafting = false
        } catch { self.error = failure ?? Say.error(error) }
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
                Row {
                    if !Platform.isPhone { Button(L("Open folder")) { if !Platform.open(folder: folder, inside: session.profile) { error = L("Could not open the folder. Copy the path to open it yourself.") } } }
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
