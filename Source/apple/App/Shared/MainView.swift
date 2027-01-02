import GrinSightKit
import SwiftUI

/// The pages of an open wallet.
enum Page: String, CaseIterable, Identifiable {
    case home, payments, people, board, till, payouts, exchange, copies, connection, settings
    var id: Self { self }

    @MainActor var title: String {
        switch self {
        case .home: return L("Home")
        case .payments: return L("All payments")
        case .people: return L("People")
        case .board: return L("Board")
        case .till: return L("Point of sale")
        case .payouts: return L("Miner payouts")
        case .exchange: return L("Exchange")
        case .copies: return L("Copies")
        case .connection: return L("Network center")
        case .settings: return L("Settings")
        }
    }

    var symbol: String {
        switch self {
        case .home: return "house"
        case .payments: return "list.bullet"
        case .people: return "person.2"
        case .board: return "pin"
        case .till: return "cart"
        case .payouts: return "tray.and.arrow.down"
        case .exchange: return "arrow.left.arrow.right"
        case .copies: return "externaldrive"
        case .connection: return "network"
        case .settings: return "gearshape"
        }
    }
}

struct MainView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var switching: Place.Slot?

    var body: some View {
        @Bindable var session = session
        NavigationSplitView {
            List(selection: $session.page) {
                // what is used every day, the market, and what is set once
                ForEach([[Page.home, .payments, .people], [.board, .exchange, .till, .payouts], [.connection, .copies, .settings]], id: \.self) { part in
                    // a line between the parts: a section without a name leaves an arrow that folds nothing
                    if part.first != .home, part.contains(where: { session.pages.contains($0) }) { Divider().padding(.vertical, 4).selectionDisabled() }
                    ForEach(part.filter { session.pages.contains($0) }) { page in
                        Label(page.title, systemImage: page.symbol).font(.body).padding(.vertical, 5)
                            .badge(page == .people ? session.unreadTotal + session.groups.unread : page == .board ? Int(clamping: session.boardUnseen) : 0)
                            .tag(page)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .navigationSplitViewColumnWidth(min: 180, ideal: 210)
            .safeAreaInset(edge: .bottom) { foot }
        } detail: {
            VStack(spacing: 0) {
                // measured at no width a long line is as high as it has words, and pushes the page out of the window
                if !session.note.isEmpty { noteLine.frame(minWidth: 420) }
                NoticeBar().frame(minWidth: 420)
                if session.connection?.isPending == true, session.connection?.asked == false {
                    ConnectionChoice()
                } else {
                    detail
                }
            }
            .background(Backdrop())
            .navigationTitle((session.page ?? .home).title)
            // the ground of the window goes on under its title
            .toolbarBackground(.hidden, for: .windowToolbar)
        }
        .sheet(item: $session.sheet) { SheetView(sheet: $0) }
        .sheet(item: $switching) { SwitchView(slot: $0) }
    }

    @ViewBuilder private var detail: some View {
        switch session.page ?? .home {
        case .home: HomeView()
        case .payments: PaymentsView()
        case .people: PeopleView()
        case .board: BoardView()
        case .till: TillView()
        case .payouts: PayoutsView()
        case .exchange: ExchangeView()
        case .copies: CopiesView()
        case .connection: CenterView()
        case .settings: SettingsView()
        }
    }

    private var foot: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let others = model.others, !others.isEmpty {
                Menu(model.currentTitle) { ForEach(others) { slot in Button(model.title(slot)) { switching = slot } } }.menuButton().accessibilityLabel(L("Wallet"))
            } else { Text(model.currentTitle).font(.callout.bold()).lineLimit(1) }
            if session.network == .test { Text(verbatim: "Testnet").font(.caption).foregroundStyle(Paint.warn) }
            HStack(spacing: 12) {
                Button(L("Lock the wallet")) { Task { await model.lock() } }.lineLimit(1)
                Spacer(minLength: 0)
                Button { session.sheet = .notices } label: {
                    HStack(spacing: 3) {
                        Image(systemName: session.notices.unread > 0 ? "bell.badge" : "bell")
                        if session.notices.unread > 0 { Text(verbatim: String(session.notices.unread)).font(.caption) }
                    }
                }
                .buttonStyle(.borderless).help(L("Notification history"))
                .accessibilityLabel(L("Notification history") + " · " + String(session.notices.unread))
                Button { session.sheet = .help } label: { Image(systemName: "questionmark.circle") }
                    .buttonStyle(.borderless).help(L("Help")).accessibilityLabel(L("Help"))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
    }

    private var noteLine: some View {
        HStack {
            Text(session.note).fixedSize(horizontal: false, vertical: true)
            Spacer()
            Button(L("Close")) { session.note = "" }
        }
        .padding(12)
        .background(Paint.card)
    }
}

/// Another wallet, with its password: the open one is locked first.
private struct SwitchView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let slot: Place.Slot
    @State private var password = ""

    var body: some View {
        Panel(title: model.title(slot)) {
            Hint(L("The open wallet locks first. Then this one opens with its password."))
            PasswordField(L("Password"), text: $password) { open() }
            Button(L("Open")) { open() }.buttonStyle(.main).disabled(password.isEmpty)
        }
    }

    private func open() {
        guard !password.isEmpty else { return }
        let secret = taken($password)
        dismiss()
        Task { await model.switchTo(slot.number, password: secret) }
    }
}

/// Asked once, right after a wallet was made.
private struct WordsQuestionView: View {
    @Environment(Session.self) private var session

    var body: some View {
        Panel(title: L("Do you want to write down the words?")) {
            Text(L("They bring your money back if this device is lost or broken. Until they are written down, the wallet takes no money.")).fixedSize(horizontal: false, vertical: true)
            HStack {
                Button(L("No")) { session.sheet = nil }
                Button(L("Yes")) { session.sheet = .receive }.buttonStyle(.main).keyboardShortcut(.defaultAction)
            }
            .controlSize(.large)
        }
        // closed in any way but "Yes": the password is not kept for later
        .onDisappear { if session.sheet != .receive { session.takeMadeWith()?.wipe() } }
    }
}

/// Nothing is received before the words are written down, whichever way led here.
private struct ReceiveOrWords: View {
    @Environment(Session.self) private var session
    var payer: String?
    var amount = ""

    var body: some View {
        if session.wordsDue { WordsFirstView() } else { ReceiveView(payer: payer, amount: amount) }
    }
}

/// The window over the page, by what it is about.
struct SheetView: View {
    @Environment(Session.self) private var session
    let sheet: Session.Sheet

    var body: some View {
        switch sheet {
        case .send(let start): WithMoney { SendView(start: start) }
        case .money: UnlockMoneyView(closes: true)
        case .receive: ReceiveOrWords()
        case .wordsQuestion: WordsQuestionView()
        case .confirm(let op, let reply): WithMoney { ConfirmView(op: op, reply: reply) }
        case .passOn(let text): PassOnView(text: text)
        case .incoming(let incoming, let approval): WithMoney { IncomingView(incoming: incoming, approval: approval) }
        case .bill(let bill): WithMoney { BillView(bill: bill) }
        case .payment(let id): PaymentView(id: id)
        case .release(let need): ReleaseView(need: need)
        case .read(let text, let why): ReadView(text: text, why: why)
        case .card(let link, let introduction): CardReview(link: link, introduction: introduction)
        case .plainCard(let card): PlainCardView(card: card)
        case .myCard: MyCardView()
        case .meet: MeetView()
        case .doubt(let doubt): DoubtView(asked: doubt)
        case .requests: RequestsView()
        case .people: SavedPeopleView()
        case .groups: GroupsView()
        case .troubles: TroublesView()
        case .peers: PeersView()
        case .mail(let contact): MailView(contact: contact)
        case .mailOffer(let contact, let card): MailOffer(from: contact, invitation: card)
        case .move: MoveView()
        case .otherCoins: if session.wordsDue { WordsFirstView() } else { OtherCoinsView() }
        case .points: PointsView()
        case .notices: NoticesView()
        case .coins: CoinsView()
        case .help: HelpView()
        case .commands: CommandView()
        case .ask(let contact, let amount): WithMoney { ReceiveOrWords(payer: contact, amount: amount) }
        }
    }
}

struct HomeView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    /// What cannot be spent now, opened by a press on the amount.
    @State private var partsOpen = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                UpdateLine()
                if session.connection?.isPending == true || (session.connection?.isDirect == false && session.tor.speaks) { SetupCard() }
                balance
                cells
                finder
                if !session.needsEmpty { waiting }
                TroubleLine()
                PointRows()
                if session.showsFirstSteps { firstSteps }
                latest
            }
            .padding(24)
            .frame(maxWidth: 760, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    /// What a person does most. A new wallet has nothing to send: receiving comes first.
    private var cells: some View {
        let fresh = session.history.payments.isEmpty && session.home.balance?.spendable == "0"
        let send = HiveCell(text: L("Send"), sign: .send, main: !fresh) { session.sheet = .send(Session.SendStart()) }
        let receive = HiveCell(text: L("Receive"), sign: .receive, main: fresh) { session.sheet = .receive }
        return HiveRows {
            if fresh { receive; send } else { send; receive }
            HiveCell(text: L("Paste"), sign: .paste, second: true) { Task { await session.openCopied() } }
        } lower: {
            HiveCell(text: L("Request"), sign: .request) { session.sheet = .ask(nil, "") }
            HiveCell(text: L("People"), sign: .people, second: true, count: session.unreadTotal + session.groups.unread) { session.page = .people }
            HiveCell(text: L("History"), sign: .history) { session.page = .payments }
        }
    }

    private var finder: some View {
        Button { session.sheet = .commands } label: {
            Label(L("Find or do: pay Anna 1.5, Tor, relays, theme…"), systemImage: "magnifyingglass").lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading).padding(10).contentShape(Rectangle())
        }
        .buttonStyle(.plain).foregroundStyle(Paint.muted).carded().frame(maxWidth: 480)
    }

    private struct Step: Identifiable {
        let id: Int
        let label: String
        let button: String
        let done: Bool
        let act: @MainActor () -> Void
    }

    private var steps: [Step] {
        [
            Step(id: 1, label: L("Write down the recovery words"), button: L("Write down"), done: !session.wordsDue) { session.sheet = .receive },
            Step(id: 2, label: L("Create a message key"), button: L("Create"), done: session.npub != nil) { session.setting(.key) },
            Step(id: 3, label: L("Add a contact"), button: L("Add"), done: !session.contacts.isEmpty) { session.show(.people) },
            Step(id: 4, label: L("Receive your first payment"), button: L("Receive"), done: !session.history.payments.isEmpty) { session.sheet = .receive },
        ]
    }

    /// The whole line of a step is pressed; what is done is ticked and stays quiet.
    @ViewBuilder private func line(_ step: Step, next: Bool) -> some View {
        let row = HStack(spacing: 12) {
            HiveStep(number: step.id, done: step.done, next: next)
            Text(step.label).fontWeight(next ? .semibold : .regular).foregroundStyle(step.done ? Paint.muted : Paint.text)
            Spacer()
            if !step.done {
                Text(step.button).font(.callout.weight(.semibold)).foregroundStyle(next ? Paint.accent : Paint.muted)
                Image(systemName: "chevron.right").imageScale(.small).foregroundStyle(next ? Paint.accent : Paint.muted)
            }
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        if step.done { row } else {
            Button(action: step.act) { row }.buttonStyle(.plain).accessibilityLabel(step.button + ": " + step.label)
        }
    }

    private var firstSteps: some View {
        Card {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 12) {
                    Text(L("First steps")).fontWeight(.semibold).accessibilityAddTraits(.isHeader)
                    HStack(spacing: 2) {
                        ForEach(steps) { step in
                            if step.done { HexShape().fill(Paint.ok).frame(width: 12, height: 14) } else { HexShape().stroke(Paint.line).frame(width: 12, height: 14) }
                        }
                    }
                    .accessibilityHidden(true)
                    Spacer()
                    Button(L("Hide")) { session.save("first-steps", "hidden") }.buttonStyle(.borderless)
                }
                let next = steps.first { !$0.done }?.id
                ForEach(steps) { step in line(step, next: step.id == next) }
                // Said once, here: nobody was asked about it when the wallet was made
                if let connection = session.connection, !connection.isPending, !connection.isDirect, !connection.syncOverTor {
                    HStack {
                        Hint(L("Blocks load directly: Grin nodes see your IP."))
                        Spacer()
                        Button(L("Change")) { session.page = .connection }.buttonStyle(.borderless)
                    }
                }
            }
        }
    }


    private func amount(_ money: Home.Balance?) -> some View {
        let covered = model.concealed && money?.visible == true
        // nothing found yet: a zero, with the words below that say the search goes on
        let text = covered ? "••••••" : money?.visible == true ? (money?.spendableText ?? "—") + " GRIN" : money == nil ? "—" : "0.00 GRIN"
        return Text(text)
            .font(.system(size: 40, weight: .bold, design: .rounded))
            .monospacedDigit()
            .accessibilityLabel(covered ? L("Available") + " · " + L("the balance is hidden") : money?.visible == true ? L("Available") + " " + text : money != nil && isLooking ? L("Looking for your GRIN") : L("Balance unavailable"))
    }

    /// The first check is under way: not offline by choice, and the program of the chain is there.
    private var isLooking: Bool {
        session.home.mark != "no_chain" && !(session.connection?.isPending == true && session.connection?.asked == true)
    }

    private var balance: some View {
        VStack(alignment: .leading, spacing: 6) {
            let money = session.home.balance
            HStack(spacing: 12) {
                if let money, money.visible, money.hasParts, !model.concealed {
                    Button { partsOpen.toggle() } label: {
                        HStack(spacing: 8) {
                            amount(money)
                            Image(systemName: partsOpen ? "chevron.up" : "chevron.down").foregroundStyle(Paint.muted)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityHint(L("What cannot be spent now"))
                } else {
                    amount(money)
                }
                Button { model.concealed.toggle() } label: {
                    Label(model.concealed ? L("Show balance") : L("Hide balance"), systemImage: model.concealed ? "eye.slash" : "eye").labelStyle(.iconOnly)
                }
                .help(model.concealed ? L("Show balance") : L("Hide balance"))
            }
            if session.home.foundNothing, let from = session.home.searchedFrom {
                WorkButton(L("No coins since {}. Search from the beginning", from), prominent: false) {
                    do { try await session.wallet.searchOldMoney() } catch { session.note = Say.error(error) }
                    session.refresh()
                }
            }
            if let money, money.visible {
                if !money.current && !session.home.calm, let block = session.home.block {
                    Hint(L("Last recorded at block {}", spaced(block)))
                }
                if !model.concealed, partsOpen {
                    if let reserved = money.reservedText {
                        Line(L("in reserve"), reserved + " GRIN")
                        Hint(L("Held by unfinished payments. If a payment can still be cancelled, cancelling it returns the money."))
                    }
                    if let immature = money.immatureText { Line(L("maturing"), immature + " GRIN") }
                    if let kept = money.keptText { Line(L("not to be spent"), kept + " GRIN") }
                }
            }
            if session.moneyLocked {
                // what the sum is of, and the way out, in one line
                Button { session.sheet = .money } label: {
                    Label(session.moneyWaits ? L("A payment waits · unlock") : L("Locked at {} · unlock", session.moneySince), systemImage: "lock.fill")
                }
                .buttonStyle(.borderless)
            }
            if let money, !money.visible { Hint(isLooking ? L("Looking for your GRIN") : L("Balance unavailable")) }
            HStack(spacing: 8) {
                Image(systemName: session.home.good || session.home.calm ? "checkmark.circle.fill" : "clock")
                    .foregroundStyle(session.home.good || session.home.calm ? Paint.ok : Paint.muted)
                    .accessibilityHidden(true)
                Text(Say.mark(session.home))
                Text(Say.markDetail(session.home)).foregroundStyle(Paint.muted)
            }
            .font(.callout)
            .accessibilityElement(children: .combine)
            if !(session.home.good || session.home.calm), let share = session.home.share {
                ProgressView(value: share).frame(maxWidth: 360)
            }
            HStack(spacing: 16) {
                TorMark()
                // always here: the line of the check has nothing to open once it is done
                Button { session.sheet = .coins } label: {
                    HStack(spacing: 4) { Text(L("My coins")); Image(systemName: "chevron.right").imageScale(.small) }
                }
                .buttonStyle(.borderless)
                .accessibilityLabel(L("My coins"))
            }
        }
    }

    private var waiting: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L("Waiting for you")).font(.title3.bold()).accessibilityAddTraits(.isHeader)
            ForEach(session.approvals) { ApprovalRow(approval: $0) }
            ForEach(session.requests.doubts) { DoubtRow(doubt: $0) }
            ForEach(session.requests.introductions) { IntroductionRow(introduction: $0) }
            if !session.requests.incoming.isEmpty { RequestsRow(count: session.requests.incoming.count) }
            ForEach(session.history.needs) { NeedRow(need: $0) }
        }
    }

    private var latest: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(L("Latest payments")).font(.title3.bold()).accessibilityAddTraits(.isHeader)
                Spacer()
                Button(L("All payments")) { session.page = .payments }
            }
            if session.history.payments.isEmpty {
                Hint(session.historyStale ? L("The payments could not be read. The wallet tries again.") : L("No payments yet"))
            }
            ForEach(session.history.payments.prefix(6)) { PaymentRow(payment: $0) }
        }
    }
}

extension Session {
    var needsEmpty: Bool { approvals.isEmpty && history.needs.isEmpty && requests.introductions.isEmpty && requests.incoming.isEmpty && requests.doubts.isEmpty }
}

/// A payment somebody sent: look, then yes or no.
struct ApprovalRow: View {
    @Environment(Session.self) private var session
    let approval: Approval

    private var who: String {
        if case .tor = approval.way { return L("Over Tor, sender unverified") }
        return session.contact(approval.from)?.name.text ?? L("Not one of your contacts")
    }

    private var what: String {
        if case .tor = approval.way {
            return L("a payment to your address — the sender's wallet waits {} s more: look and accept?", String(approval.left ?? 0))
        }
        return L("sent a payment — look and accept?")
    }

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 4) {
                Text(who).fontWeight(.semibold)
                Hint(what)
            }
            Spacer()
            WorkButton(L("Look")) { await session.open(approval) }
            WorkButton(L("Decline"), prominent: false) { await decline() }
        }
    }

    private func decline() async {
        do {
            try await session.wallet.decline(approval.way)
            session.settled(approval)
        } catch {
            session.note = L("Decline was not confirmed. Check the request and retry.")
        }
    }
}

struct NeedRow: View {
    @Environment(Session.self) private var session
    let need: Need

    private var what: String {
        switch need.code {
        case "confirm": return L("replied to the payment of {} GRIN — you need to confirm", need.amountText)
        case "reply": return L("{} GRIN waits for the recipient's reply", need.amountText)
        case "contact":
            if need.contested { return L("The coin of the payment of {} GRIN is already spent, possibly by this same payment from another copy of the wallet. Ask the recipient before you pay again.", need.amountText) }
            guard let until = need.until else { return L("has not replied to the payment of {} GRIN yet — the money is reserved", need.amountText) }
            let time = Words.date(until, time: true)
            return need.late
                ? L("has not replied to the payment of {} GRIN — the request expired on {}, the money stays reserved; cancel the payment to free it", need.amountText, time)
                : L("has not replied to the payment of {} GRIN yet — the request waits until {}, the money is reserved", need.amountText, time)
        case "kernel_history": return L("Confirming this payment requires about {} MB of history.", spaced(need.megabytes ?? 0))
        default:
            return need.sessionEnded
                ? L("The exchange for the payment of {} GRIN was cut short. Review the payment before starting a new exchange.", need.amountText)
                : L("of {} GRIN was prepared before the wallet was restored from an older copy — it cannot be confirmed, the money is reserved", need.amountText)
        }
    }

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 4) {
                Text(need.name ?? (need.code == "confirm" ? L("Recipient") : L("Payment"))).fontWeight(.semibold)
                Hint(what)
            }
            Spacer()
            switch need.code {
            case "confirm": Button(L("Review and confirm")) { session.sheet = .confirm(op: need.op, reply: nil) }.buttonStyle(.main)
            case "reply":
                WorkButton(L("Paste the reply")) { await session.passOnAgain(op: need.op) }
                WorkButton(L("Cancel"), prominent: false) { await session.cancel(op: need.op) }
            case "contact": WorkButton(L("Cancel the payment"), prominent: false) { await session.cancel(op: need.op) }
            case "kernel_history": WorkButton(L("Download history")) { await download() }
            default: Button(L("Review payment")) { session.sheet = .release(need) }
            }
        }
    }

    private func download() async {
        do {
            try await session.wallet.downloadKernelHistory(op: need.op, bytes: need.bytes ?? "")
            session.refresh()
        } catch { session.note = Say.error(error) }
    }
}

struct Card<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        HStack(alignment: .center, spacing: 12) { content }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .carded(radius: 12)
    }
}

struct PaymentRow: View {
    @Environment(Session.self) private var session
    let payment: Payment

    private var color: Paint {
        switch payment.tone {
        case .plain: return .muted
        case .good: return .ok
        case .open: return .warn
        }
    }

    var body: some View {
        Button { session.sheet = .payment(payment.id) } label: {
            HStack(spacing: 12) {
                Image(systemName: payment.incoming ? "arrow.down.left" : "arrow.up.right").foregroundStyle(Paint.muted).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(Say.who(payment)).lineLimit(1)
                    Text(Say.state(payment)).font(.callout).foregroundStyle(color).lineLimit(2)
                }
                Spacer()
                VStack(alignment: .trailing, spacing: 2) {
                    Text(payment.sumText + " GRIN").monospacedDigit().strikethrough(payment.cancelled)
                    if let around = payment.around { Text(Words.date(around, time: false)).font(.caption).foregroundStyle(Paint.muted) }
                }
            }
            .contentShape(Rectangle())
            .padding(.vertical, 4)
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
    }
}

struct PaymentsView: View {
    @Environment(Session.self) private var session
    @State private var filter = Filter.all
    @State private var search = ""
    @State private var error = ""

    enum Filter: String, CaseIterable, Identifiable {
        case all, incoming, outgoing
        var id: String { rawValue }
        @MainActor var title: String {
            switch self {
            case .all: return L("All")
            case .incoming: return L("Incoming")
            case .outgoing: return L("Outgoing")
            }
        }
    }

    private var shown: [Payment] {
        session.history.payments.filter { payment in
            (filter == .all || (filter == .incoming) == payment.incoming)
                && (search.isEmpty || [Say.who(payment), Say.state(payment), payment.sumText].contains { $0.localizedCaseInsensitiveContains(search) })
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Picker(L("Show"), selection: $filter) { ForEach(Filter.allCases) { Text($0.title).tag($0) } }
                    .pickerStyle(.segmented).labelsHidden().frame(maxWidth: 320)
                Spacer()
                Text(L("30 days: +{} · −{} GRIN", session.history.cameText, session.history.wentText)).font(.callout).foregroundStyle(Paint.muted)
            }
            if session.historyStale { Hint(L("The payments could not be read. The wallet tries again.")) }
            if session.history.hidden > 0 {
                HStack {
                    Hint(L("Hidden payments: {}", String(session.history.hidden)))
                    Button(L("Show them again")) { session.hideHistory(through: nil) }
                }
            }
            HStack {
                WorkButton(L("Save the payments to a file"), prominent: false) { await save() }.disabled(shown.isEmpty || session.historyStale)
                ErrorLine(text: error)
            }
            List(shown) { PaymentRow(payment: $0).listRowBackground(Color.clear) }
                .scrollContentBackground(.hidden).carded()
                .overlay { if shown.isEmpty { Text(L("No payments yet")).foregroundStyle(Paint.muted) } }
        }
        .padding(16)
        .searchable(text: $search, prompt: Text(L("Find")))
    }

    /// What is on the screen, as a file for a table program. The time is about
    /// right only: the chain tells the block, one a minute.
    private func save() async {
        let head = [L("Block"), L("About when (UTC)"), L("Direction"), L("With whom"), L("Sum, GRIN"), L("Fee, GRIN"), L("State"), L("Payment ID")]
        let rows = shown.map { payment in
            [(payment.block ?? payment.byBlock).map { String($0) } ?? "", payment.around.map { Words.utc($0) } ?? "", payment.incoming ? L("Incoming") : L("Outgoing"),
             Say.who(payment), payment.amountText, payment.feeText ?? "", Say.state(payment), payment.op ?? payment.slate]
        }
        await saveTable([head] + rows, sums: [4, 5], name: "grinsight-payments.csv", error: $error)
    }
}
