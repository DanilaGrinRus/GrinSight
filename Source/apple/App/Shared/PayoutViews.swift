import GrinSightKit
import SwiftUI

/// Payouts of a mining pool. The wallet does not mine: it receives.
struct PayoutsView: View {
    enum Page: CaseIterable, Identifiable {
        case payouts, pools, programs, income
        var id: Self { self }
        @MainActor var title: String {
            switch self {
            case .payouts: return L("Payouts")
            case .pools: return L("Pools")
            case .programs: return L("Programs")
            case .income: return L("Income")
            }
        }
    }

    @Environment(Session.self) private var session
    @State private var page = Page.payouts

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Picker(L("Miner payouts"), selection: $page) { ForEach(Page.allCases) { Text($0.title).tag($0) } }.pickerStyle(.segmented).labelsHidden()
                if page != .payouts && session.network == .test {
                    Hint(L("This is a test network: its coins have no price, and pools pay only on the main network."))
                }
                switch page {
                // no address to give to a pool before the words are written down
                case .payouts where session.wordsDue, .pools where session.wordsDue, .programs where session.wordsDue:
                    Text(L("First write down your words")).font(.headline)
                    Button(L("Write down the words")) { session.sheet = .receive }.buttonStyle(.main)
                case .payouts: ReceivedPayouts()
                case .pools: PoolsPage()
                case .programs: ProgramsPage()
                case .income: IncomePage()
                }
            }
            .frame(maxWidth: 680, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(16)
        }
    }
}

private struct ReceivedPayouts: View {
    @Environment(Session.self) private var session
    @State private var least = ""
    @State private var password = ""
    @State private var error = ""

    private var received: Payouts? { try? session.wallet.payouts(history: session.history, atTip: session.home.good, now: Date()) }

    var body: some View {
        Text(L("GrinSight does not mine. Here it receives what a pool pays you. Mining needs an ASIC or a separate program."))
            .onAppear { if least.isEmpty { least = session.settings["miner-least"] ?? "" } }
            .onDisappear { password = "" }
        Hint(L("A miner inside a wallet would be dangerous: antivirus programs treat miners as malware and could block the wallet together with your money."))
        if let address = session.address { AddressView(address: address) }
        Hint(L("This is your address for the pool. A miner never needs your recovery words or your password."))
        if session.receiving.address != .ready { Hint(L("Your address is not reachable over Tor yet: a payout will not arrive.")) }
        taking.panelled()
        Text(L("Received")).font(.title3.bold())
        if let received, !received.rows.isEmpty { list(received) } else { Hint(L("No payouts yet. A payment you accept yourself is in “All payments”.")) }
        ErrorLine(text: error)
    }

    private var taking: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let now = session.taking, now.payouts {
                Text(L("Payouts are accepted by themselves")).font(.headline)
                Text(L("From {} GRIN. Smaller payments wait for you.", now.leastText))
                if !now.ready { Hint(L("The chain is not checked yet. Until then every payment waits for you.")) }
                WorkButton(L("Turn off"), prominent: false) { await turn { try await session.wallet.endPayoutsByThemselves() } }
            } else {
                Text(L("Accept payouts by themselves")).font(.headline)
                Text(L("A pool pays at any hour and waits less than a minute. When this is on, you do not have to press Accept."))
                if session.taking?.till == true { Hint(L("Only one can be on, miner payouts or the point of sale. Turning this on turns the other one off.")) }
                TextField(L("Smallest payout, GRIN"), text: $least).textFieldStyle(.roundedBorder).frame(maxWidth: 260)
                PasswordField(L("Wallet password"), text: $password)
                WorkButton(L("Turn on")) { await turnOn() }.disabled(least.isEmpty || password.isEmpty || session.taking == nil)
            }
            Hint(L("A payment is accepted from anyone who knows your address, not only from the pool. Nobody can take coins from you this way."))
            Hint(L("Keep the wallet open. After it is locked, turn this on again."))
            Hint(L("Only GrinSight is sure to find such payouts from the recovery words, until you spend them or move them to standard keys."))
        }
    }

    @ViewBuilder private func list(_ received: Payouts) -> some View {
        Text(L("In a day: {} GRIN · in 30 days: {} GRIN", received.dayText ?? "…", received.monthText ?? "…"))
        ForEach(Array(received.rows.prefix(100).enumerated()), id: \.offset) { _, row in
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(row.amountText + " GRIN").monospacedDigit()
                    Text(state(row)).font(.caption).foregroundStyle(Paint.muted)
                }
                Spacer()
                if let around = row.around { Text(verbatim: "≈ " + Words.date(around, time: false)).font(.caption).foregroundStyle(Paint.muted) }
            }
            .accessibilityElement(children: .combine)
        }
        if received.rows.count > 100 { Hint(L("Earlier payouts: {}. They are in the file.", String(received.rows.count - 100))) }
        WorkButton(L("Save the payouts to a file"), prominent: false) { await save(received) }
    }

    private func state(_ row: Payouts.Row) -> String {
        let count = row.count.map(spaced) ?? "—"
        switch row.state {
        case "found_by": return L("found by the search for old money · in the chain by block {}", count)
        case "settled": return L("Received · block {}", count)
        case "gaining": return L("In a block · confirmations: {} of {}", count, row.of.map(spaced) ?? "—")
        case "catching_up": return L("the chain is still being checked")
        default: return L("In a block, being checked")
        }
    }

    private func save(_ received: Payouts) async {
        let head = [L("Sum, GRIN"), L("About when (UTC)"), L("Block"), L("Found by the search"), L("State"), L("Output")]
        let rows = received.rows.map { row in
            [row.amountText, row.around.map { Words.utc($0) } ?? "", row.block.map { String($0) } ?? "", row.block == nil ? L("yes") : "", state(row), row.output]
        }
        await saveTable([head] + rows, sums: [0], name: "grinsight-payouts.csv", error: $error)
    }

    private func turnOn() async {
        let sum: Rules.Amount
        do { sum = try Rules.least(typed: least) } catch let failure as RuleError where failure.code == "least" {
            return error = L("The smallest payout is 1 GRIN.")
        } catch { return self.error = Say.error(error) }
        session.save("miner-least", sum.text)
        let secret = taken($password)
        defer { secret.wipe() }
        await turn { try await session.wallet.payoutsByThemselves(least: sum, password: secret) }
    }

    private func turn(_ action: @MainActor () async throws -> Void) async {
        error = ""
        do { try await action() } catch { self.error = Say.taking(error) }
        session.refresh()
    }
}

/// A value to type into a device or a program, with a button that copies it.
private struct CopyRow: View {
    let name: String
    let value: String

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.caption).foregroundStyle(Paint.muted)
                Text(value).font(.system(.callout, design: .monospaced)).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            CopyButton(text: value)
        }
    }
}

private struct PoolsPage: View {
    @Environment(Session.self) private var session

    private var user: String { (session.address?.full ?? "") + ".rig1" }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(L("Where to start")).font(.headline)
            Text(verbatim: "1. " + L("Choose a pool below."))
            Text(verbatim: "2. " + L("Copy its server and your user name into the ASIC, or into the program on another computer."))
            Text(verbatim: "3. " + L("Check on the pool's website that it sees your device. This usually takes a few minutes."))
            Text(verbatim: "4. " + L("The first payout comes after a day at the earliest: new coins mature for 1,440 blocks."))
            Hint(L("On an ordinary graphics card mining Grin usually costs more than it brings. Work out your electricity cost first."))
        }
        .panelled()
        if session.network == .main {
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "2Miners").font(.headline)
                Text(L("The largest pool. Suits you if the wallet is always open."))
                Hint(L("Payout from {} GRIN · fee {}", "50", "1%"))
                CopyRow(name: L("Server") + " · " + L("Europe"), value: "grin.2miners.com:3030")
                CopyRow(name: L("Server") + " · " + L("USA"), value: "us-grin.2miners.com:3030")
                CopyRow(name: L("Server") + " · " + L("Asia"), value: "asia-grin.2miners.com:3030")
                CopyRow(name: L("User"), value: user)
                CopyRow(name: L("Password"), value: "x")
                Text(L("The pool pays by itself, every 2 hours. Keep the wallet open and automatic acceptance on."))
                PageButton(title: L("Open the pool's page"), page: "https://grin.2miners.com/help")
            }
            .panelled()
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "Grinium").font(.headline)
                Text(L("Suits you if you collect payouts yourself."))
                Hint(L("Payout from {} GRIN · fee {}", "25", "0%") + " · " + L("withdrawal {} GRIN", "0.04"))
                CopyRow(name: L("User"), value: user)
                Hint(L("Copy the server from the pool's website. The password is a PIN of 8 or more digits that you make up; simple ones are refused. It proves that the account is yours: write it down."))
                Text(L("Open the wallet, ask for the payout on the website and press Accept here. If it does not come over Tor, take it there as a Slatepack text."))
                PageButton(title: L("Open the pool's page"), page: "https://grinium.com/")
            }
            .panelled()
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "lepool").font(.headline)
                Text(L("The lowest threshold. Suits you if the wallet is not always open. The pool is small and finds blocks less often."))
                Hint(L("Payout from {} GRIN · fee {}", "10", "0.5%"))
                CopyRow(name: L("Server"), value: "stratum+tcp://grin.lepool.lol:3416")
                CopyRow(name: L("User"), value: user)
                CopyRow(name: L("Password"), value: "slatepack")
                Hint(L("With this password a payout waits for 30 days. With the password x it comes over Tor."))
                Text(L("Take the text of the payout on the website, paste it into Receive, and give the reply back on the pool's page."))
                PageButton(title: L("Open the pool's page"), page: "https://grin.lepool.lol/payouts.html")
            }
            .panelled()
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "G2Pool").font(.headline)
                Text(L("For experienced users: a pool without a central server. You build and run it yourself, and it keeps its own Grin node. The project is young."))
                PageButton(title: L("Open the project's page"), page: "https://github.com/aeeravsar/G2Pool")
            }
            .panelled()
        }
        Hint(L("Settings checked on {} on the pools' own pages. They change: compare them with the page before you start.", "24.12.2026"))
    }
}

private struct ProgramsPage: View {
    @Environment(Session.self) private var session

    private var address: String { session.address?.full ?? "" }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Not on the computer with your wallet")).font(.headline)
            Text(L("Most miners are closed programs made by strangers. Run them on a separate machine and download them only from the author's page."))
            Text(L("Antivirus programs often flag miners, even honest ones, because intruders install the same software. Do not switch the protection off on the computer with your wallet."))
        }
        .panelled()
        if session.network == .main {
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "iPollo G1, G1 Mini").font(.headline)
                Text(L("An ASIC is a separate device: no third-party program on your computer."))
                Text(verbatim: "1. " + L("Find the address of the device in your network and open it in a browser."))
                Text(verbatim: "2. " + L("Open Miners → Pool Configuration and choose Coin: GRIN."))
                Text(verbatim: "3. " + L("Pool 1 is the server of the pool, Pool1 worker is your user name, Pool1 password is the password for the pool."))
                CopyRow(name: "Pool1 worker", value: address + ".g1")
                Hint(L("If the server is not accepted, put stratum+tcp:// in front of it. Other firmware may name the fields differently."))
            }
            .panelled()
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "lolMiner").font(.headline)
                Text(L("For a graphics card, Windows and Linux. The author's fee is 2%. Take version 1.98a or newer: Grin did not work in 1.98. RTX 5000 cards are not promised to work."))
                CopyRow(name: L("Command"), value: "lolMiner.exe --coin GRIN-C32 --pool grin.2miners.com:3030 --user " + address + ".rig1")
                Hint(L("Other pools also need their password: see lolMiner.exe --help."))
                PageButton(title: L("Open the author's page"), page: "https://github.com/Lolliedieb/lolMiner-releases/releases")
            }
            .panelled()
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: "GMiner").font(.headline)
                Text(L("For a graphics card, Windows and Linux. The command is from the 2Miners pool; the program's own list no longer names the Grin algorithm. Try lolMiner first."))
                CopyRow(name: L("Command"), value: "miner.exe --algo cuckatoo32 --server grin.2miners.com:3030 --user " + address + ".rig1")
                PageButton(title: L("Open the author's page"), page: "https://github.com/develsoftware/GMinerRelease/releases")
            }
            .panelled()
        }
        Hint(L("Grin needs the Cuckatoo32 algorithm (C32). NBMiner, T-Rex and grin-miner will not do: they do not support Grin or have not been updated for years."))
        Hint(L("Commands checked on {} on the authors' pages. GrinSight did not run them.", "24.12.2026"))
    }
}

/// A fixed public page, opened in the browser by a press.
struct PageButton: View {
    let title: String
    let page: String

    var body: some View {
        Button(title) { if let page = URL(string: page) { Platform.open(page) } }.help(page)
    }
}

private struct IncomePage: View {
    @Environment(Session.self) private var session
    @State private var speed = ""
    @State private var watts = ""
    @State private var kwh = ""
    @State private var price = ""
    @State private var rates = TillRate()

    var body: some View {
        Text(L("What would mining bring? Take the speed and the power from the description of the device."))
        VStack(alignment: .leading, spacing: 10) {
            TextField(L("Speed, graphs per second"), text: $speed)
            TextField(L("Power, watts"), text: $watts)
            TextField(L("Electricity price per kWh"), text: $kwh).amountField()
            TextField(L("Price of 1 GRIN in the same money"), text: $price).amountField()
        }
        .textFieldStyle(.roundedBorder)
        .frame(maxWidth: 320)
        .onAppear { fill() }
        .onDisappear { keep() }
        .task(id: rates.market?.name) { await rates.follow(session) }
        .onChange(of: rates.markets) { if rates.market == nil { rates.market = rates.markets.first { $0.asset == "USDT" } } }
        if let rate = rates.rate { Button(L("Take the exchange rate: {} USDT", rate.rate)) { price = rate.rate } }
        if let difficulty = session.difficulty, difficulty > 0 {
            if session.network == .main { estimate(Rules.income(speed: speed, watts: watts, kwh: kwh, price: price, difficulty: difficulty)).panelled() }
        } else {
            Hint(L("The chain is not checked yet, so the difficulty of the network is not known."))
        }
        Hint(L("The fee of the pool and the price of the device are not counted. The difficulty and the price of GRIN change, and payouts come unevenly."))
    }

    private func estimate(_ told: MiningIncome) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Estimate")).font(.headline)
            if told.wrong { Text(L("Enter numbers, for example 36 or 0.1.")).foregroundStyle(Paint.failure) } else if told.day.isEmpty { Hint(L("Enter the speed to see the result.")) }
            if !told.day.isEmpty { Text(L("In a day: {} GRIN · in 30 days: {} GRIN", told.day, told.month)).fontWeight(.semibold) }
            if !told.power.isEmpty { Text(L("Electricity in a day: {}", told.power)) }
            if !told.breakEven.isEmpty { Text(L("Mining pays off while 1 GRIN costs more than {}.", told.breakEven)) }
            if !told.result.isEmpty {
                Text(told.isLoss ? L("Loss in a day: {}", told.result) : L("Left in a day after electricity: {}", told.result))
                    .fontWeight(.semibold).foregroundStyle(told.isLoss ? Paint.failure : Paint.ok)
            }
            if let network = told.network { Hint(L("The whole network: about {} graphs per second, by the chain this wallet has checked.", spaced(network))) }
        }
    }

    private func fill() {
        let kept = (session.settings["miner-rig"] ?? "").split(separator: ";", omittingEmptySubsequences: false).map(String.init)
        guard kept.count == 3 else { return }
        speed = kept[0]
        watts = kept[1]
        kwh = kept[2]
    }

    /// A field that cannot be read loses only itself.
    private func keep() {
        let fields = [speed, watts, kwh].enumerated().map { index, text -> String in
            var one = ["", "", ""]
            one[index] = text
            return Rules.rig(one.joined(separator: ";")) == nil ? "" : text.trimmingCharacters(in: .whitespaces)
        }
        let rig = Rules.rig(fields.joined(separator: ";"))
        if rig != session.settings["miner-rig"] { session.save("miner-rig", rig) }
    }
}

/// Addresses for TRON and Solana from the same recovery words. The keys are
/// shown for one minute, by the password.
struct OtherCoinsView: View {
    @Environment(Session.self) private var session
    @State private var addresses: Wallet.OtherAddresses?
    @State private var error = ""
    @State private var loading = true
    @State private var network: String?
    @State private var password = ""
    @State private var key = ""

    var body: some View {
        Panel(title: L("Receive other coins")) {
            if let network { export(network) } else { list }
            ErrorLine(text: error)
        }
        .privateScreen()
        .task { await load() }
        .task(id: key) {
            guard !key.isEmpty else { return }
            do { try await Task.sleep(for: .seconds(60)) } catch { return }
            key = ""
        }
        .onDisappear {
            key = ""
            password = ""
        }
    }

    @ViewBuilder private var list: some View {
        Hint(L("Use only the matching network. Send TRX or USDT (TRC-20) to TRON, and SOL or USDC (SPL) to Solana."))
        Hint(L("To spend these coins, use TronLink for TRON or Phantom for Solana. Fees require some TRX or SOL on that address. The issuer can freeze USDT and USDC."))
        if loading { Hint(L("Loading addresses…")) }
        if let addresses {
            address("TRON", addresses.tron, L("Key for TronLink")) { network = "tron" }
            address("Solana", addresses.solana, L("Key for Phantom")) { network = "solana" }
        } else if !loading {
            WorkButton(L("Try again"), prominent: false) { await load() }
        }
    }

    private func address(_ name: String, _ text: String, _ key: String, _ export: @escaping () -> Void) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(name).font(.headline)
            HStack(alignment: .top) {
                QRCode(text: text).frame(width: 140, height: 140)
                VStack(alignment: .leading, spacing: 8) {
                    Text(text).font(.system(.callout, design: .monospaced)).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    CopyButton(text: text)
                    Button(key, action: export)
                }
            }
        }
        .panelled()
    }

    @ViewBuilder private func export(_ network: String) -> some View {
        Text(network == "tron" ? L("Key for TronLink") : L("Key for Phantom")).font(.headline)
        Hint(L("Import the key for this address in the other wallet. Restoring with the same 24 words shares your Grin wallet's words with another app."))
        Hint(L("Anyone who knows this key can spend coins at this address. It does not unlock your Grin keys."))
        if key.isEmpty {
            PasswordField(L("Password"), text: $password)
            Row {
                WorkButton(L("Show private key")) { await show(network) }.disabled(password.isEmpty)
                Button(L("Cancel")) { leave() }
            }
        } else {
            Text(key).font(.system(.title3, design: .monospaced)).fixedSize(horizontal: false, vertical: true)
            Hint(L("The key will be hidden in one minute."))
            Button(L("Hide key")) { leave() }
        }
    }

    private func leave() {
        network = nil
        password = ""
        key = ""
        error = ""
    }

    private func load() async {
        loading = true
        error = ""
        do { addresses = try await session.wallet.otherAddresses() } catch let failure as HostError where failure.name == "other_coins_unavailable" {
            error = L("Addresses for other networks require a Grin wallet with 24 words.")
        } catch { self.error = L("The wallet could not load addresses.") }
        loading = false
    }

    private func show(_ network: String) async {
        let secret = taken($password)
        defer { secret.wipe() }
        do {
            let read = try await session.wallet.otherKey(network, password: secret)
            guard !session.ended, self.network == network else { return }
            key = read
            error = ""
        } catch let failure as HostError where failure.name == "wrong_password" { error = L("Wrong password") } catch { self.error = L("The wallet could not show this key.") }
    }
}
