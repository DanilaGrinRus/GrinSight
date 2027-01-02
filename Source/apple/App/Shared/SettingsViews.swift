import GrinSightKit
import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var name = ""
    @State private var error = ""
    /// Simple view: settings rarely needed wait behind one press.
    @State private var more = false

    enum Window: String, Identifiable {
        case password, words, coins, delete, updates, key
        var id: String { rawValue }
    }

    /// A number the owner chose in another version stays among the choices.
    private static func confirmations(with chosen: String?) -> [String] {
        var counts: [UInt64] = [1, 3, 6, 10, 20, 60]
        if let chosen = chosen.flatMap({ UInt64($0) }), !counts.contains(chosen) { counts.append(chosen) }
        return counts.sorted().map { String($0) }
    }

    /// A page that takes payments by itself is hidden only with that turned
    /// off: a refusal leaves the page with its button.
    private func part(_ key: String, end: @escaping @MainActor () async throws -> Void) -> Binding<Bool> {
        Binding(get: { session.settings[key] == "on" }, set: { on in
            session.save(key, on ? "on" : "off")
            guard !on, key == "till" ? session.taking?.till == true : session.taking?.payouts == true else { return }
            Task {
                do { try await end() } catch {
                    session.save(key, "on")
                    self.error = Say.taking(error)
                }
                session.refresh()
            }
        })
    }

    var body: some View {
        @Bindable var session = session
        Form {
            Section(L("Colour")) { ThemePicker() }
            Section(L("Wallet")) {
                HStack {
                    TextField(L("Name"), text: $name)
                    Button(L("Save")) { model.rename(model.current, name) }
                }
                Picker(L("Language"), selection: Binding(get: { model.language }, set: { model.save(language: $0) })) {
                    ForEach(Language.allCases) { Text($0.title).tag($0) }
                }
                LabeledContent(L("Version"), value: Platform.version)
                Button(L("Updates")) { session.settingsWindow = .updates }
            }
            Section(L("Payments")) {
                if all || session.byHandOnly {
                    Toggle(L("Always send by hand"), isOn: Binding(get: { session.byHandOnly }, set: { session.save("delivery", $0 ? "hand" : "tor") }))
                    Hint(L("Every payment is a Slatepack text you pass on yourself; the wallet delivers none by itself. Receiving does not change."))
                }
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
                        ForEach(Self.confirmations(with: session.settings["received"]), id: \.self) { Text(verbatim: $0).tag($0) }
                    }
                }
                if all { Button(L("My coins")) { session.settingsWindow = .coins } }
                if all, let tip = session.history.tip, session.history.hidden == 0 {
                    Button(L("Hide finished payments from the list")) { session.hideHistory(through: tip) }
                }
                Button(more ? L("Fewer settings") : L("More settings")) { more.toggle() }
            }
            Section(L("Notices")) {
                Toggle(L("Notices on"), isOn: Binding(get: { !session.muted }, set: { session.save("notices", $0 ? nil : "off") }))
                Hint(session.muted ? L("Notices are off: they are kept in the journals, no counters") : L("Notices are on"))
                Toggle(L("Notifications of the system"), isOn: Binding(get: { session.systemNotices }, set: { on in Task { await session.turn(systemNotices: on) } }))
                Hint(L("Shown when the window is not in front. They name no person, no sum and no message."))
            }
            Section(L("For sellers")) {
                Toggle(L("Turn on point of sale mode"), isOn: part("till") { try await session.wallet.endTillByItself() })
                if session.pages.contains(.till) { Button(L("Open the point of sale")) { session.show(.till) } }
            }
            Section(L("For miners")) {
                Toggle(L("Show the page of miner payouts"), isOn: part("miner") { try await session.wallet.endPayoutsByThemselves() })
                if session.pages.contains(.payouts) { Button(L("Open miner payouts")) { session.show(.payouts) } }
            }
            if all || session.settings["other-coins"] == "on" {
                Section(L("Other networks")) {
                    Toggle(L("Show addresses for other networks"), isOn: Binding(get: { session.settings["other-coins"] == "on" }, set: { session.save("other-coins", $0 ? "on" : "off") }))
                    if session.settings["other-coins"] == "on" { Button(L("Receive other coins")) { session.sheet = .otherCoins } }
                }
            }
            Section(L("Security")) {
                if session.shortPassword { Hint(L("The password is short. A longer one protects the wallet's files better.")) }
                if session.storageShared { Hint(L("Other users of this computer can read the wallet's folder.")) }
                Picker(L("Lock automatically"), selection: Binding(get: { session.idleLock }, set: { session.save(idleLock: $0) })) {
                    ForEach(Session.idleChoices, id: \.self) { minutes in Text(Session.idleWord(minutes)).tag(minutes) }
                }
                Hint(session.locksMoney ? L("When the window is not used, it asks for the password again.")
                     : L("When the window is not used, it asks for the password again. The wallet goes on working: payments under way are finished and new ones are received."))
                Toggle(L("Lock the money when not in use"), isOn: Binding(get: { session.locksMoney }, set: { session.save("money-locks", $0 ? "on" : nil) }))
                Hint(L("After 5 minutes without use, and when the window locks, the key to your GRIN is wiped from memory. Messages keep coming, payments ask for the password."))
                if session.locksMoney, !session.moneyLocked {
                    WorkButton(L("Lock the money now"), prominent: false) { await session.lockMoney(byHand: true) }
                    if !session.moneyRefused.isEmpty { Hint(session.moneyRefused) }
                }
                Button(L("Change the password")) { session.settingsWindow = .password }
                Button(L("Show the recovery words")) { session.settingsWindow = .words }
                Button(L("Message key")) { session.settingsWindow = .key }
                Button(L("Delete the wallet")) { session.settingsWindow = .delete }
            }
            ErrorLine(text: error)
        }
        .themedForm()
        .onAppear { name = model.wallets?.list.first { $0.number == model.current }?.name ?? "" }
        .sheet(item: $session.settingsWindow) { window in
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

    private var all: Bool { more }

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
        } catch {
            self.error = Say.error(error)
            // the wallet locks before it removes anything: one that is not open any more is not shown as open
            if let status = try? await session.wallet.status(), status.profile != "unlocked" { await model.restart() }
        }
    }
}

/// The coins to pay with, ticked by the owner.
struct CoinPicker: View {
    let coins: [Wallet.Coin]
    @Binding var picked: Set<String>
    @Binding var spendKept: Bool

    private var chosen: [Wallet.Coin] { coins.filter { picked.contains($0.commit) } }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if coins.isEmpty { Hint(L("The wallet has no outputs yet")) }
            ForEach(coins) { coin in
                Toggle(isOn: Binding(get: { picked.contains(coin.commit) }, set: { on in if on { picked.insert(coin.commit) } else { picked.remove(coin.commit) } })) {
                    Text(coin.amountText + " GRIN · " + Say.coin(coin) + (coin.kept ? " · " + L("marked “not to be spent”") : ""))
                }
                .disabled(!coin.canBeSpent)
            }
            if !chosen.isEmpty { Text(L("Chosen: ") + Rules.sum(chosen) + " GRIN").font(.callout.bold()) }
            if chosen.contains(where: \.kept) {
                Hint(L("You chose an output you marked “not to be spent”. It is spent only if you say so here, for this payment."))
                Toggle(L("Spend it in this payment"), isOn: $spendKept)
            }
        }
        // the word is for one choice: another choice needs it again
        .onChange(of: picked) { spendKept = false }
    }
}

extension Say {
    static func coin(_ coin: Wallet.Coin) -> String {
        let words: String
        switch coin.state {
        case "spendable": words = L("Available")
        case "reserved": words = L("held by a payment under way")
        case "immature": words = L("a block reward that cannot be spent yet")
        default: words = L("cannot be spent now")
        }
        return (coin.height.map { L("block {}", spaced($0)) + " · " } ?? "") + words + (coin.returned ? " · " + L("came back after it was spent") : "")
    }
}

/// The coins of the wallet: the owner's marks, and several made one.
struct CoinsView: View {
    @Environment(Session.self) private var session
    @State private var coins = Wallet.Coins.none
    @State private var picked = Set<String>()
    @State private var plan: Wallet.Collection?
    @State private var error = ""
    @State private var done = ""
    @State private var loaded = false

    private var hidden: Int { coins.list.filter { $0.standard == false }.count }
    private var ticked: [Wallet.Coin] { coins.list.filter { picked.contains($0.commit) && $0.canBeSpent && !$0.kept } }

    var body: some View {
        Panel(title: L("Manage coins")) {
            Hint(L("Your money is kept in outputs: one for every payment you got and for the change of every payment you made. An output you mark “not to be spent” stays yours, but the wallet passes it by when it pays, and “Available” is shown without it. You take the mark off here whenever you like."))
            ErrorLine(text: error)
            HStack {
                WorkButton(L("Find coins"), prominent: false) {
                    do {
                        try await session.wallet.searchOldMoney()
                        error = ""
                    } catch { self.error = Say.error(error) }
                    session.refresh()
                }
                if session.home.searching { Hint(L("The search for your money is still running: the amount can grow.")) }
            }
            if loaded && coins.list.isEmpty { Text(L("There are no coins to show.")).foregroundStyle(Paint.muted) }
            ForEach(coins.list) { coin in
                HStack {
                    Toggle(isOn: Binding(get: { picked.contains(coin.commit) }, set: { on in if on { picked.insert(coin.commit) } else { picked.remove(coin.commit) } })) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(coin.amountText + " GRIN").monospacedDigit()
                            Text(Say.coin(coin) + (coin.standard == false ? " · " + L("only in GrinSight") : "") ).font(.caption).foregroundStyle(Paint.muted)
                        }
                    }
                    .disabled(!coin.canBeSpent || coin.kept || plan != nil)
                    Spacer()
                    Toggle(L("Not to be spent"), isOn: Binding(get: { coin.kept }, set: { keep(coin, $0) })).toggleStyle(.switch).disabled(plan != nil)
                }
            }
            Divider()
            Text(L("Many small outputs")).font(.headline)
            Hint(L("Every output a payment spends adds to its fee, and a wallet restored from the words shows each as a line of its own in other programs. You can make one output of many: the wallet pays itself, for a fee. It is one transaction in the chain, and whoever looks at the chain sees from it that these outputs had one owner."))
            if !done.isEmpty { Hint(done) }
            if let plan { confirm(plan) } else { ask }
        }
        .task { await read() }
        .onChange(of: picked) { plan = nil }
    }

    @ViewBuilder private var ask: some View {
        if hidden > 0 {
            Hint(L("Outputs seen only in GrinSight: {}. Move them to the standard wallet paths: other wallets may be incompatible with them.", String(hidden)))
            if !coins.standardReady { Hint(L("The move becomes possible once the wallet has followed the chain to the top and finished looking for old outputs.")) }
        }
        if !ticked.isEmpty {
            WorkButton(L("Move the selected to the standard wallet paths (m/0/0/n)"), prominent: false) { await prepare(ticked) }.disabled(!coins.standardReady)
        } else if hidden > 0 {
            WorkButton(L("Move to the standard wallet paths (m/0/0/n)"), prominent: false) { await prepare(coins.list.filter { $0.standard == false && $0.canBeSpent && !$0.kept }) }
                .disabled(!coins.standardReady)
        }
        WorkButton(L("Collect all into one"), prominent: false) { await prepare(nil) }
    }

    private func confirm(_ plan: Wallet.Collection) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Collect {} outputs into one of {} GRIN? The fee is {} GRIN. It is one transaction: whoever looks at the chain sees that these outputs had one owner, and that cannot be taken back. Marked outputs are left alone.",
                   String(plan.count), plan.amountText, plan.feeText))
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                WorkButton(L("Collect")) { await collect(plan) }
                Button(L("Cancel")) { self.plan = nil }
            }
        }
        .panelled()
    }

    private func prepare(_ chosen: [Wallet.Coin]?) async {
        done = ""
        do {
            plan = try await session.wallet.planCollection(chosen)
            error = ""
        } catch let error as RuleError where error.code == "no_plan" {
            self.error = L("The wallet did not return a collection plan.")
        } catch { self.error = Say.error(error) }
    }

    private func collect(_ collection: Wallet.Collection) async {
        error = ""
        switch await session.wallet.collect(collection) {
        case .done: done = L("Collected. The money is on its way to one output.")
        case .waits: error = Say.wait("catch_up")
        case .refused(let why): error = Say.error(why)
        case .unknown: error = L("The wallet did not answer in time, so the result is unknown. Look at the payment's state before trying again.")
        }
        plan = nil
        picked = []
        await read()
        session.refresh()
    }

    private func read() async {
        do {
            coins = try await session.wallet.coins()
            loaded = true
        } catch { self.error = Say.error(error) }
    }

    private func keep(_ coin: Wallet.Coin, _ on: Bool) {
        Task {
            do { try await session.wallet.keep(coin.commit, on) } catch { self.error = Say.error(error) }
            picked.remove(coin.commit)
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
    @State private var own: Wallet.OwnCopy?
    @State private var ownError = ""

    var body: some View {
        Form {
            if let own, own.available { Section(L("By itself")) { byItself(own) } }
            Section(own?.available == true ? L("With a password") : L("Save a copy")) {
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
                Hint(lastCopy)
                HStack {
                    Text(checkPath.isEmpty ? L("No file chosen") : (checkPath as NSString).lastPathComponent).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Button(L("Choose the file")) { Task { if let path = await Platform.chooseFile(ending: "gst") { checkPath = path; found = nil } } }
                }
                if Wallet.opensByWords(checkPath) {
                    Hint(L("This copy was made by the wallet itself. It is opened with the words of this wallet and read; nothing is written."))
                } else {
                    PasswordField(L("File password"), text: $checkPassword)
                }
                ErrorLine(text: checkError)
                if let found { result(found) }
                WorkButton(L("Check"), prominent: false) { await check() }
            }
            BookSections()
        }
        .themedForm()
        .task {
            while !Task.isCancelled, !session.ended {
                if let now = try? await session.wallet.ownCopy() { own = now }
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }

    @ViewBuilder private func byItself(_ copy: Wallet.OwnCopy) -> some View {
        Hint(L("Choose a folder once. The wallet keeps a fresh copy of contacts, messages and history there by itself. Your recovery words open it: no other password is needed."))
        Hint(L("Whoever has both this file and your words reads your messages too. Keep them apart."))
        if !copy.folder.isEmpty {
            Text(copy.at.map { L("Last renewed: {}", Words.date($0, time: true)) } ?? L("The first copy is being made.")).fontWeight(.semibold)
            Text(copy.folder).font(.caption).foregroundStyle(Paint.muted).textSelection(.enabled)
            if let problem = copy.problem { Hint(Say.copyProblem(problem)) }
            if let kept = copy.kept { Hint(L("The folder held a newer copy than this wallet knew of. It is kept there as {}.", kept)) }
        }
        ErrorLine(text: ownError)
        WorkButton(copy.folder.isEmpty ? L("Choose a folder") : L("Choose another folder"), prominent: copy.folder.isEmpty) {
            guard let folder = await Platform.chooseFolder() else { return }
            await keep(in: folder)
        }
        if !copy.folder.isEmpty { WorkButton(L("Stop renewing the copy"), prominent: false) { await keep(in: nil) } }
    }

    private func keep(in folder: String?) async {
        do {
            own = try await session.wallet.keepCopy(in: folder)
            ownError = ""
        } catch {
            switch (error as? HostError)?.name {
            case "transfer_path": ownError = L("This folder does not suit: choose one on this computer, outside the wallet folders.")
            case "words_first": ownError = L("Write down the words first: they open the copy.")
            default: ownError = Say.error(error)
            }
        }
    }

    private var lastCopy: String {
        guard let made = session.copyChecked else { return L("No copy of this wallet has been checked yet.") }
        let day = { (date: Date) in UInt64(max(date.timeIntervalSince1970, 0)) / 86_400 }
        let (today, then) = (day(Date()), day(made))
        let date = Words.date(made, time: false)
        return today > then ? L("Last checked copy: made {}, {} days ago.", date, String(today - then)) : L("Last checked copy: made {}, today.", date)
    }

    @ViewBuilder private func result(_ copy: Wallet.Copy) -> some View {
        switch copy.isOfThisWallet {
        case true?: Text(L("The copy can be read. It is of this wallet."))
        case false?: Text(L("The copy can be read, but it is of another wallet."))
        case nil: Text(L("The copy can be read."))
        }
        Hint(L("Made {}", Words.date(copy.made, time: true)))
        Hint(L("Contacts: {} · messages: {} · payments: {} · groups: {}", String(copy.contacts), String(copy.messages), String(copy.payments), String(copy.groups)))
        if copy.unfinished > 0 { Hint(L("Payments that were not finished then: {}. They are not in the copy: check them with the other side before paying again.", String(copy.unfinished))) }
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
        do {
            let copy = try await session.wallet.verifyCopy(at: checkPath, password: password)
            found = copy
            session.checked(copy: copy)
        } catch { checkError = Say.error(error) }
    }
}

extension Say {
    static func copyProblem(_ code: String) -> String {
        switch code {
        case "copy_folder": return L("The folder cannot be reached now. The copy goes on when it is back, or choose another folder.")
        case "copy_foreign": return L("There is another file in the place of the copy. The wallet does not touch it: choose another folder.")
        case "copy_too_large": return L("The copy would be larger than 64 MiB. It is not renewed.")
        case "copy_write": return L("The copy could not be written. Check the free space in the folder; the wallet tries again by itself.")
        default: return L("The wallet could not prepare the copy. It tries again by itself.")
        }
    }
}
