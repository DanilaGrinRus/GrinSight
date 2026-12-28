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
            case .create:
                if let backup = model.backup { BackupView(backup: backup) } else { CreateView() }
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
                Row {
                    Button(L("Unlock")) { unlock() }
                        .buttonStyle(.main)
                        .disabled(password.isEmpty || model.busy)
                    if model.busy { ProgressView().controlSize(.small) }
                    if model.isUnlocking { Button(L("Cancel")) { Task { await model.cancelOpening() } }.disabled(model.openingCancelled) }
                }
                ErrorLine(text: model.loginError)
                if model.guardRefused { guardQuestion }
            } else {
                Text(Platform.isPhone ? L("There is no wallet on this phone yet.") : L("There is no wallet on this computer yet."))
                ErrorLine(text: model.loginError)
                Row {
                    Button(L("Create a wallet")) { model.startCreate() }.buttonStyle(.main)
                    Button(L("Restore from words")) { model.startRestore() }
                }
                .disabled(model.busy)
            }
            Picker(L("Language"), selection: Binding(get: { model.language }, set: { model.save(language: $0) })) {
                ForEach(Language.allCases) { Text($0.title).tag($0) }
            }
            .frame(maxWidth: 260)
            if !Platform.isPhone {
                ArchivedWallets()
                FoundWallets()
            }
        }
        .onChange(of: model.departures) { password = "" }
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
                Row {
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
                                Row {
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
        Front(title: L("New wallet")) {
            Hint(Platform.isPhone ? L("The password opens the wallet on this phone. If you forget it, only the words shown next will bring the wallet back.")
                : L("The password opens the wallet on this computer. If you forget it, only the words shown next will bring the wallet back."))
            if let note = Platform.backupNote { Hint(note) }
            NewPassword(first: $first, second: $second, allowShort: $allowShort)
            Picker(L("Your recovery words"), selection: $count) {
                Text(L("24 words")).tag(24)
                Text(L("18 words")).tag(18)
                Text(L("12 words")).tag(12)
            }
            NetworkPicker(network: $network)
            ErrorLine(text: error)
            Row {
                WorkButton(L("Create a wallet")) { await create() }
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
            // on success the model keeps the bytes until the words are confirmed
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
        Picker(L("Network"), selection: $network) {
            Text(verbatim: "Mainnet").tag(Network.main)
            Text(verbatim: "Testnet").tag(Network.test)
        }
        .pickerStyle(.segmented)
        if network == .test { Hint(L("Testnet coins have no value: this network is for trying things out.")) }
    }
}

struct BackupView: View {
    @Environment(AppModel.self) private var model
    let backup: Backup
    @State private var written = false
    @State private var typed = ["", "", ""]
    @State private var error = ""

    var body: some View {
        if written { check } else { show }
    }

    private var show: some View {
        Front(title: L("Write down the recovery words")) {
            Hint(L("These words are the wallet. Whoever has them has the money. Write them on paper, in this order, and keep it away from other people. They are not copied to the clipboard."))
            WordsGrid(words: backup.words)
            Button(L("I wrote the words down")) { written = true }.buttonStyle(.main)
        }
    }

    private var check: some View {
        Front(title: L("Check the words")) {
            Hint(L("Type three of the words, so that a mistake on the paper is found now."))
            ForEach(Array(backup.asked.enumerated()), id: \.offset) { index, number in
                TextField(L("Word No. {}", String(number)), text: $typed[index])
                    .textFieldStyle(.roundedBorder)
                    .plainField()
            }
            ErrorLine(text: error)
            Row {
                WorkButton(L("Check")) { await confirm() }
                Button(L("Show the words again")) {
                    error = ""
                    written = false
                }
            }
        }
        .privateScreen()
    }

    private func confirm() async {
        do {
            try await model.confirmBackup(typed)
            typed = ["", "", ""]
        } catch BackupError.word(let number) {
            error = L("Word No. {} does not match. Check your copy or look at the words again.", String(number))
        } catch {
            self.error = Say.error(error)
        }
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
    @State private var error = ""

    var body: some View {
        Front(title: L("Restore from words")) {
            Hint(L("Type 12, 18 or 24 words separated by spaces. Capital letters and extra spaces do not matter."))
            TextField(L("Your recovery words"), text: $words, axis: .vertical)
                .lineLimit(3...6)
                .textFieldStyle(.roundedBorder)
                .plainField()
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
                PasswordField(L("File password"), text: $copyPassword)
            }
            ErrorLine(text: error)
            Row {
                WorkButton(L("Restore a wallet from words")) { await restore() }
                Button(L("Back")) { model.back() }.disabled(model.busy)
            }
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
        error = ""
        do {
            let copy = withCopy ? Wallet.TransferFile(path: copyPath, password: filePassword) : nil
            try await model.restore(words: secret, password: password, network: network, allowShort: allowShort, copy: copy)
            words = ""
        } catch {
            self.error = Say.error(error)
        }
    }
}
