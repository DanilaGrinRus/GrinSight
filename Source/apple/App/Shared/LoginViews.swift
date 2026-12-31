import GrinSightKit
import SwiftUI

struct RootView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Group {
            switch model.phase {
            case .starting:
                ProgressView(L("Starting the wallet…")).frame(maxWidth: .infinity, maxHeight: .infinity)
            case .broken(let why):
                VStack(spacing: 16) {
                    ErrorLine(text: why)
                    WorkButton(L("Try again")) { await model.retry() }
                    if model.choiceGone {
                        WorkButton(L("Use the default wallet folder"), prominent: false) { await model.useUsualFolder() }
                        FoundWallets()
                    }
                }
                .padding(40)
                .frame(maxWidth: 520, maxHeight: .infinity)
            case .locked: LoginView()
            case .create: CreateView()
            case .restore: RestoreView()
            case .opening:
                VStack(spacing: 16) {
                    ProgressView(L("Opening the wallet…"))
                    Button(L("Cancel")) { Task { await model.cancelOpening() } }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .open:
                if let session = model.session { MainView().environment(session) }
            }
        }
        // the words are not observed one by one: another language redraws all
        .id(model.language)
        .background(Backdrop())
        .themed(model.tint)
        .task { await model.start() }
    }
}

/// The frame of the pages before a wallet is open.
struct Front<Content: View>: View {
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(title).font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
                content
            }
            .frame(maxWidth: 460, alignment: .leading)
            .padding(32)
            .frame(maxWidth: .infinity)
        }
    }
}

struct LoginView: View {
    @Environment(AppModel.self) private var model
    @State private var password = ""
    @State private var newGuard = false

    var body: some View {
        Front(title: "GrinSight") {
            UpdateLine()
            walletPicker
            if !model.loginNote.isEmpty { Hint(model.loginNote) }
            if model.hasProfile {
                PasswordField(L("Password"), text: $password) { unlock() }
                HStack {
                    Button(L("Unlock")) { unlock() }
                        .buttonStyle(.main)
                        .disabled(password.isEmpty || model.busy)
                    if model.busy { ProgressView().controlSize(.small) }
                    if model.isUnlocking { Button(L("Cancel")) { Task { await model.cancelOpening() } }.disabled(model.openingCancelled) }
                }
                ErrorLine(text: model.loginError)
                if model.guardRefused { guardQuestion }
            } else {
                ErrorLine(text: model.loginError)
                HStack {
                    Button(L("Create a wallet")) { model.startCreate() }.buttonStyle(.main)
                    Button(L("I have the words")) { model.startRestore() }
                }
                .disabled(model.busy)
                DisclosureGroup(L("More")) {
                    VStack(alignment: .leading, spacing: 8) {
                        Toggle(L("Do not use Tor"), isOn: Binding(get: { model.withoutTor }, set: { model.withoutTor = $0 }))
                        Hint(L("Without Tor, Grin nodes and Nostr relays see your IP address. Receiving at a grin1 address requires Tor. Contact payments and manual Slatepack are available."))
                    }
                    .padding(.top, 8)
                }
            }
            Picker(L("Language"), selection: Binding(get: { model.language }, set: { model.save(language: $0) })) {
                ForEach(Language.allCases) { Text($0.title).tag($0) }
            }
            .frame(maxWidth: 260)
            ArchivedWallets()
            FoundWallets()
        }
    }

    @ViewBuilder private var walletPicker: some View {
        if let wallets = model.wallets, wallets.list.count > 1 || (wallets.list.count == 1 && wallets.free != nil) {
            Menu(model.currentTitle) {
                ForEach(wallets.list) { slot in
                    Button(label(slot)) { Task { await model.choose(slot.number) } }.disabled(slot.network == nil)
                }
                if wallets.free != nil {
                    Divider()
                    Button(L("Another wallet")) { Task { await model.addWallet() } }
                }
            }
            .disabled(model.busy)
            .accessibilityLabel(L("Wallet"))
        }
    }

    private func label(_ slot: Place.Slot) -> String {
        switch slot.network {
        case .main: return model.title(slot)
        case .test: return model.title(slot) + " · Testnet"
        case nil: return model.title(slot) + " · " + L("Unavailable")
        }
    }

    /// Only after the refusal, only with the owner's word, and for one try.
    @ViewBuilder private var guardQuestion: some View {
        VStack(alignment: .leading, spacing: 10) {
            Hint(L("The guard notices when the wallet's files were replaced by an older copy. Open this copy only if you put it here yourself: a payment made after that copy may be unknown to it."))
            Toggle(L("I understand and want to open this copy"), isOn: $newGuard)
            Button(L("Open with a new guard")) { unlock(newGuard: true) }.disabled(!newGuard || password.isEmpty || model.busy)
        }
        .padding(12)
        .carded(radius: 10)
        .onChange(of: password) { newGuard = false }
    }

    private func unlock(newGuard: Bool = false) {
        guard !password.isEmpty, !model.busy else { return }
        let confirmed = newGuard && self.newGuard
        guard !newGuard || confirmed else { return }
        self.newGuard = false
        let secret = taken($password)
        Task { await model.unlock(secret, newGuard: confirmed) }
    }
}

/// Wallets a clean installation put aside, offered to be brought back.
private struct ArchivedWallets: View {
    @Environment(AppModel.self) private var model
    @State private var list: [Place.Archived] = []
    @State private var picked = Set<String>()
    @State private var note = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !list.isEmpty {
                Text(L("From the archive: {}", String(list.count))).fontWeight(.semibold)
                Hint(L("A clean installation put these wallets aside. Tick the ones to bring back; they become wallets of this device again."))
                ForEach(list) { wallet in
                    Toggle(Words.date(wallet.changed, time: true) + (wallet.network == .test ? " · Testnet" : "") + " · " + wallet.archive,
                           isOn: Binding(get: { picked.contains(wallet.id) }, set: { on in if on { picked.insert(wallet.id) } else { picked.remove(wallet.id) } }))
                }
                HStack {
                    WorkButton(L("Bring back the ticked")) { await bring(list.filter { picked.contains($0.id) }) }.disabled(picked.isEmpty)
                    WorkButton(L("Bring back all"), prominent: false) { await bring(list) }
                }
                .disabled(model.busy)
            }
            if !note.isEmpty { Hint(note) }
        }
        .onAppear { list = model.archived() }
    }

    private func bring(_ wallets: [Place.Archived]) async {
        note = await model.bringBack(wallets)
        list = model.archived()
        picked = []
    }
}

/// Wallets of other installations. Moving one takes its protection along and
/// is asked about once more.
private struct FoundWallets: View {
    @Environment(AppModel.self) private var model
    @State private var found: [Place.Found]?
    @State private var asking: String?
    @State private var note = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            WorkButton(L("Find profiles"), prominent: false) { await search() }.disabled(model.busy)
            if let found {
                if found.isEmpty { Hint(L("No profiles were found in the known folders.")) }
                ForEach(found) { one in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(one.path).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                        Hint((one.network.map { $0 + " · " } ?? "") + state(one))
                        if one.state == "collected" && !one.current { WorkButton(L("Choose this profile"), prominent: false) { await take(one) } }
                        if one.state == "ready" {
                            if asking == one.id {
                                Hint(L("Move this wallet and its protection into the new folder?"))
                                HStack {
                                    WorkButton(L("Move")) { await take(one) }
                                    Button(L("Cancel")) { asking = nil }
                                }
                            } else { Button(L("Move profile")) { asking = one.id } }
                        }
                    }
                }
            }
            if !note.isEmpty { Hint(note) }
        }
    }

    private func state(_ one: Place.Found) -> String {
        switch one.state {
        case "ready": return L("Ready to move")
        case "collected": return one.current ? L("Currently selected") : L("In the new folder")
        case "guard_missing": return L("Wallet protection was not found")
        case "ambiguous": return L("Several copies were found")
        default: return L("This profile is unavailable")
        }
    }

    private func search() async {
        asking = nil
        do {
            found = try await model.search()
            note = ""
        } catch { note = L("Could not search for profiles.") }
    }

    private func take(_ one: Place.Found) async {
        note = await model.take(one)
        found = nil
        asking = nil
    }
}

/// The new password, twice, with the choice of a short one.
struct NewPassword: View {
    @Binding var first: String
    @Binding var second: String
    @Binding var allowShort: Bool

    var body: some View {
        PasswordField(L("New password"), text: $first)
        PasswordField(L("The password again"), text: $second)
        Toggle(L("Allow a password shorter than 12 characters"), isOn: $allowShort)
        if allowShort { Hint(L("A short password is easy to guess for whoever gets a copy of the wallet's files.")) }
    }
}

struct CreateView: View {
    @Environment(AppModel.self) private var model
    @State private var first = ""
    @State private var second = ""
    @State private var allowShort = false
    @State private var network = Network.main
    @State private var count = 24
    @State private var error = ""

    var body: some View {
        Front(title: L("Choose a password")) {
            Hint(L("It opens the wallet on this computer."))
            NewPassword(first: $first, second: $second, allowShort: $allowShort)
            DisclosureGroup(L("More")) {
                VStack(alignment: .leading, spacing: 12) {
                    Picker(L("Your recovery words"), selection: $count) {
                        Text(L("24 words")).tag(24)
                        Text(L("18 words")).tag(18)
                        Text(L("12 words")).tag(12)
                    }
                    NetworkPicker(network: $network)
                }
                .padding(.top, 8)
            }
            ErrorLine(text: error)
            HStack {
                WorkButton(L("Done")) { await create() }
                Button(L("Back")) { model.back() }.disabled(model.busy)
            }
        }
    }

    private func create() async {
        let (password, again) = (taken($first), taken($second))
        defer { again.wipe() }
        if let problem = problem(password: password, again: again, allowShort: allowShort) {
            password.wipe()
            error = problem
            return
        }
        error = ""
        do {
            // on success the model opens the wallet with them and wipes them
            try await model.create(password: password, network: network, words: count, allowShort: allowShort)
        } catch {
            password.wipe()
            self.error = Say.error(error)
        }
    }
}

struct NetworkPicker: View {
    @Binding var network: Network

    var body: some View {
        Toggle(isOn: Binding(get: { network == .test }, set: { network = $0 ? .test : .main })) { Text(verbatim: "Testnet") }
        if network == .test { Hint(L("Testnet coins have no value: this network is for trying things out.")) }
    }
}

struct RestoreView: View {
    @Environment(AppModel.self) private var model
    @State private var words = ""
    @State private var first = ""
    @State private var second = ""
    @State private var allowShort = false
    @State private var network = Network.main
    @State private var withCopy = false
    @State private var copyPath = ""
    @State private var copyPassword = ""
    @State private var made = ""
    @State private var error = ""

    var body: some View {
        Front(title: L("Restore from words")) {
            Text(L("When was the wallet made?")).font(.headline)
            Picker(L("When was the wallet made?"), selection: $made) {
                Text(L("I do not remember: search everything")).tag("")
                ForEach(years, id: \.self) { year in Text(verbatim: year).tag(year) }
            }
            .labelsHidden()
            Hint(made.isEmpty ? L("With a year the wallet downloads less, sometimes by several hundred megabytes. If you are not sure, choose an earlier one.") : madeNote)
            if !made.isEmpty { Text(L("If the year is wrong, older coins may not be found. If something is missing, open \"Connection\" and repeat the search for old money.")).font(.callout).foregroundStyle(Paint.warn) }
            Hint(L("Type 12, 18 or 24 words separated by spaces. Capital letters and extra spaces do not matter."))
            TextField(L("Your recovery words"), text: $words, axis: .vertical)
                .lineLimit(3...6)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .privateScreen()
            let hints = WordList.complete(words)
            if !hints.isEmpty {
                HStack {
                    ForEach(hints, id: \.self) { word in Button { words = WordList.take(word, into: words) } label: { Text(verbatim: word) } }
                }
                .controlSize(.small)
                .privateScreen()
            }
            NewPassword(first: $first, second: $second, allowShort: $allowShort)
            NetworkPicker(network: $network)
            Toggle(L("I have a transfer file with contacts and messages"), isOn: $withCopy)
            if withCopy {
                HStack {
                    Text(copyPath.isEmpty ? L("No file chosen") : (copyPath as NSString).lastPathComponent).lineLimit(1).truncationMode(.middle)
                    Button(L("Choose the file")) { Task { if let path = await Platform.chooseFile(ending: "gst") { copyPath = path } } }
                }
                if Wallet.opensByWords(copyPath) {
                    Hint(L("This copy opens with the words. It needs no password."))
                } else {
                    PasswordField(L("File password"), text: $copyPassword)
                }
            }
            ErrorLine(text: error)
            HStack {
                WorkButton(L("Restore a wallet from words")) { await restore() }
                Button(L("Back")) { model.back() }.disabled(model.busy)
            }
        }
    }

    /// The years to choose from, oldest first.
    private var years: [String] {
        let now = UInt64(Date().timeIntervalSince1970)
        return (try? Rules.call("words.years", ["network": .string(network.rawValue), "now": .unsigned(now)]))?.array.compactMap(\.string) ?? []
    }

    /// The year chosen, or why it cannot be taken.
    private func readMade() throws -> JSONValue {
        try Rules.call("words.made", ["text": .string(made), "network": .string(network.rawValue), "now": .unsigned(UInt64(Date().timeIntervalSince1970))])
    }

    private var madeNote: String {
        do {
            guard let shown = try readMade()["shown"].string else { return "" }
            return L("The wallet looks for its coins from {} on, and a month earlier to be sure.", shown)
        } catch { return refusal(error) }
    }

    private func refusal(_ error: Error) -> String {
        switch (error as? RuleError)?.code {
        case "month_early": return L("Grin did not exist yet then: it began in January 2019.")
        case "month_late": return L("This month has not come yet.")
        default: return L("Write a year or a month with a year, for example 2025 or 03.2025.")
        }
    }

    private func restore() async {
        let (password, again, filePassword) = (taken($first), taken($second), taken($copyPassword))
        let list = words.split(whereSeparator: \.isWhitespace)
        let secret = SecretBytes(list.joined(separator: " "))
        defer { for bytes in [password, again, filePassword, secret] { bytes.wipe() } }
        if let problem = problem(password: password, again: again, allowShort: allowShort) {
            error = problem
            return
        }
        guard [12, 18, 24].contains(list.count) else {
            error = L("12, 18 or 24 words separated by spaces are needed")
            return
        }
        if withCopy && copyPath.isEmpty {
            error = L("Choose a local .gst file.")
            return
        }
        let born: UInt64?
        do { born = try readMade()["month"].uint } catch {
            self.error = refusal(error)
            return
        }
        error = ""
        do {
            let copy = withCopy ? Wallet.TransferFile(path: copyPath, password: filePassword) : nil
            try await model.restore(words: secret, password: password, network: network, allowShort: allowShort, copy: copy, born: born)
            words = ""
        } catch {
            self.error = Say.error(error)
        }
    }
}
