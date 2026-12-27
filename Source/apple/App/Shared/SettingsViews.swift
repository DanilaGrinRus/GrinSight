import GrinSightKit
import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var name = ""
    @State private var error = ""
    @State private var window: Window?
    /// Simple view: settings rarely needed wait behind one press.
    @State private var more = false

    enum Window: String, Identifiable {
        case password, words, coins, delete, updates, key
        var id: String { rawValue }
    }

    var body: some View {
        Form {
            Section(L("Wallet view")) {
                Picker(L("Wallet view"), selection: Binding(get: { session.detailed }, set: { session.save("view", $0 ? "detailed" : "simple") })) {
                    Text(L("Simple")).tag(false)
                    Text(L("Detailed")).tag(true)
                }
                .pickerStyle(.segmented).labelsHidden()
                Hint(L("This changes only what the windows show. No setting is switched on or off."))
            }
            Section(L("Wallet")) {
                HStack {
                    TextField(L("Name"), text: $name)
                    Button(L("Save")) { model.rename(model.current, name) }
                }
                Picker(L("Language"), selection: Binding(get: { model.language }, set: { model.save(language: $0) })) {
                    ForEach(Language.allCases) { Text($0.title).tag($0) }
                }
                LabeledContent(L("Version"), value: Platform.version)
                Button(L("Updates")) { window = .updates }
            }
            Section(L("Payments")) {
                Toggle(L("Confirm contacts' replies automatically"), isOn: Binding(
                    get: { session.confirmsItself }, set: { session.save("auto-finalize-contacts", $0 ? "on" : "off") }))
                Hint(L("The wallet checks the amount and the fee in the reply, then confirms by itself while it is open."))
                if let auto = session.receiving.auto {
                    WorkButton(auto ? L("Turn auto-receive off") : L("Turn auto-receive on"), prominent: false) { await receive(!auto) }
                    Hint(auto
                        ? L("Verified Nostr contacts are accepted automatically. Direct Tor payments require your approval.")
                        : L("off: you accept each payment"))
                }
                if all || (session.settings["received"] ?? "10") != "10" {
                    Picker(L("Confirmations until received"), selection: Binding(get: { session.settings["received"] ?? "10" }, set: { confirmations($0) })) {
                        ForEach(["1", "3", "6", "10", "20", "60"], id: \.self) { Text(verbatim: $0).tag($0) }
                    }
                }
                if all { Button(L("My coins")) { window = .coins } }
                if all, let tip = session.history.tip, session.history.hidden == 0 {
                    Button(L("Hide finished payments from the list")) { session.hideHistory(through: tip) }
                }
                if !session.detailed { Button(more ? L("Fewer settings") : L("More settings")) { more.toggle() } }
            }
            Section(L("Security")) {
                if session.shortPassword { Hint(L("The password is short. A longer one protects the wallet's files better.")) }
                if session.storageShared { Hint(L("Other users of this computer can read the wallet's folder.")) }
                Button(L("Change the password")) { window = .password }
                Button(L("Show the recovery words")) { window = .words }
                Button(L("Message key")) { window = .key }
                Button(L("Delete the wallet")) { window = .delete }
            }
            ErrorLine(text: error)
        }
        .formStyle(.grouped)
        .onAppear { name = model.wallets?.list.first { $0.number == model.current }?.name ?? "" }
        .sheet(item: $window) { window in
            switch window {
            case .password: PasswordChangeView()
            case .words: ShowWordsView()
            case .coins: CoinsView()
            case .delete: DeleteView()
            case .updates: UpdatesView()
            case .key: MessageKeyView()
            }
        }
    }

    private var all: Bool { session.detailed || more }

    private func receive(_ on: Bool) async {
        do {
            try await session.wallet.setAutoReceive(on)
            error = ""
        } catch { self.error = Say.error(error) }
        session.refresh()
    }

    private func confirmations(_ count: String) {
        session.save("received", count)
        guard let number = UInt64(count) else { return }
        Task {
            do { try await session.wallet.setConfirmations(number) } catch { self.error = Say.error(error) }
            session.refresh()
        }
    }
}

struct PasswordChangeView: View {
    @Environment(Session.self) private var session
    @State private var old = ""
    @State private var first = ""
    @State private var second = ""
    @State private var error = ""
    @State private var done = false

    var body: some View {
        Panel(title: L("Change the password")) {
            if done {
                Text(L("The password is changed."))
            } else {
                PasswordField(L("Current password"), text: $old)
                PasswordField(L("New password"), text: $first)
                PasswordField(L("The password again"), text: $second)
                ErrorLine(text: error)
                WorkButton(L("Change the password")) { await change() }
            }
        }
    }

    private func change() async {
        let (present, password, again) = (taken($old), taken($first), taken($second))
        defer { for bytes in [present, password, again] { bytes.wipe() } }
        if let problem = problem(password: password, again: again, allowShort: false) {
            error = problem
            return
        }
        error = ""
        do {
            switch try await session.changePassword(old: present, new: password) {
            case .done: done = true
            case .unknown: error = AppModel.passwordUnsure
            }
        } catch { self.error = Say.error(error) }
    }
}

struct ShowWordsView: View {
    @Environment(Session.self) private var session
    @State private var password = ""
    @State private var words: [String] = []
    @State private var error = ""

    var body: some View {
        Panel(title: L("Your recovery words")) {
            Hint(L("These words are the wallet. Whoever has them has the money. Write them on paper, in this order, and keep it away from other people. They are not copied to the clipboard."))
            if words.isEmpty {
                PasswordField(L("Password"), text: $password)
                ErrorLine(text: error)
                WorkButton(L("Show the words")) { await show() }
            } else {
                WordsGrid(words: words)
            }
        }
        .onDisappear { words = [] }
    }

    private func show() async {
        let secret = taken($password)
        defer { secret.wipe() }
        do {
            words = try await session.wallet.words(password: secret)
            error = ""
        } catch { self.error = Say.error(error) }
    }
}

struct DeleteView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @State private var kept = false
    @State private var error = ""

    var body: some View {
        Panel(title: L("Delete the wallet")) {
            Text(L("The wallet's files are deleted from this computer. The money stays in the chain: only the recovery words bring it back. Contacts, messages and the history are brought back only by a transfer file."))
                .fixedSize(horizontal: false, vertical: true)
            Toggle(L("My recovery words are written down and I can find them"), isOn: $kept)
            PasswordField(L("Password"), text: $password)
            ErrorLine(text: error)
            WorkButton(L("Delete the wallet")) { await delete() }.disabled(!kept || password.isEmpty)
        }
    }

    private func delete() async {
        guard kept else { return }
        let secret = taken($password)
        defer { secret.wipe() }
        do {
            try await session.wallet.delete(password: secret)
            dismiss()
            await model.deleted()
        } catch { self.error = Say.error(error) }
    }
}

struct CoinsView: View {
    @Environment(Session.self) private var session
    @State private var coins: [Wallet.Coin] = []
    @State private var error = ""
    @State private var loaded = false

    var body: some View {
        Panel(title: L("My coins")) {
            Hint(L("A coin marked “not to be spent” is left alone by payments."))
            ErrorLine(text: error)
            if loaded && coins.isEmpty { Text(L("There are no coins to show.")).foregroundStyle(.secondary) }
            ForEach(coins) { coin in
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(coin.amountText + " GRIN").monospacedDigit()
                        Text(state(coin)).font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Toggle(L("Not to be spent"), isOn: Binding(get: { coin.kept }, set: { keep(coin, $0) })).toggleStyle(.switch)
                }
            }
        }
        .task { await read() }
    }

    private func state(_ coin: Wallet.Coin) -> String {
        let block = coin.height.map { L("block {}", spaced($0)) } ?? ""
        let words: String
        switch coin.state {
        case "spendable": words = L("Available")
        case "reserved": words = L("held by a payment under way")
        case "immature": words = L("a block reward that cannot be spent yet")
        default: words = L("cannot be spent now")
        }
        return block.isEmpty ? words : block + " · " + words
    }

    private func read() async {
        do {
            coins = try await session.wallet.coins()
            loaded = true
            error = ""
        } catch { self.error = Say.error(error) }
    }

    private func keep(_ coin: Wallet.Coin, _ on: Bool) {
        Task {
            do { try await session.wallet.keep(coin.commit, on) } catch { self.error = Say.error(error) }
            await read()
            session.refresh()
        }
    }
}

/// The transfer file: contacts, messages, payments and groups under a password
/// of its own. The coins are not in it.
struct CopiesView: View {
    @Environment(Session.self) private var session
    @State private var wallet = ""
    @State private var first = ""
    @State private var second = ""
    @State private var withoutExchange = false
    @State private var offerWithout = false
    @State private var note = ""
    @State private var error = ""
    @State private var checkPath = ""
    @State private var checkPassword = ""
    @State private var found: Wallet.Copy?
    @State private var checkError = ""

    var body: some View {
        Form {
            Section(L("Save a copy")) {
                Hint(L("Coins are not in the file: they are restored from the recovery words."))
                PasswordField(L("Password of this wallet"), text: $wallet)
                PasswordField(L("File password"), text: $first)
                PasswordField(L("The password again"), text: $second)
                if offerWithout { Toggle(L("Save without the exchange"), isOn: $withoutExchange) }
                ErrorLine(text: error)
                if !note.isEmpty { Text(note).fixedSize(horizontal: false, vertical: true) }
                WorkButton(L("Save a copy")) { await save() }
            }
            Section(L("Check a copy")) {
                HStack {
                    Text(checkPath.isEmpty ? L("No file chosen") : (checkPath as NSString).lastPathComponent).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Button(L("Choose the file")) { Task { if let path = await Platform.chooseFile(ending: "gst") { checkPath = path; found = nil } } }
                }
                PasswordField(L("File password"), text: $checkPassword)
                ErrorLine(text: checkError)
                if let found { result(found) }
                WorkButton(L("Check"), prominent: false) { await check() }
            }
        }
        .formStyle(.grouped)
    }

    @ViewBuilder private func result(_ copy: Wallet.Copy) -> some View {
        switch copy.isOfThisWallet {
        case true?: Text(L("The copy can be read. It is of this wallet."))
        case false?: Text(L("The copy can be read, but it is of another wallet."))
        case nil: Text(L("The copy can be read."))
        }
        Hint(L("Made {}", Words.date(copy.made, time: true)))
        Hint(L("Contacts: {} · messages: {} · payments: {} · groups: {}", String(copy.contacts), String(copy.messages), String(copy.payments), String(copy.groups)))
    }

    private func save() async {
        let (own, password, again) = (taken($wallet), taken($first), taken($second))
        defer { for bytes in [own, password, again] { bytes.wipe() } }
        note = ""
        if let problem = problem(password: password, again: again, allowShort: false) {
            error = problem
            return
        }
        guard let path = await Platform.chooseDestination(name: "GrinSight.gst") else { return }
        error = ""
        do {
            try await session.wallet.exportCopy(to: path, wallet: own, file: password, withoutExchange: offerWithout && withoutExchange)
            note = L("Transfer file saved. Keep its password separate. Enter the file password once more to check that the copy can be read.")
            checkPath = path
            found = nil
            offerWithout = false
        } catch HostError.timeout {
            error = L("Could not confirm the transfer file was saved. Check the destination before trying again.")
        } catch {
            if (error as? HostError)?.name == "transfer_exchange_unreadable" { offerWithout = true }
            self.error = Say.error(error)
        }
    }

    private func check() async {
        let password = taken($checkPassword)
        defer { password.wipe() }
        found = nil
        guard !checkPath.isEmpty else {
            checkError = L("Choose a local .gst file.")
            return
        }
        checkError = ""
        do { found = try await session.wallet.verifyCopy(at: checkPath, password: password) } catch { checkError = Say.error(error) }
    }
}
