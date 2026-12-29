import GrinSightKit
import SwiftUI

extension Say {
    static func board(_ error: any Error) -> String {
        if case .timeout? = error as? HostError { return L("The wallet did not answer in time. Look at the board before trying again.") }
        if (error as? RuleError)?.code == "deal_terms" { return L("The terms are longer than 500 characters.") }
        if case .refused("invalid_params", _, _)? = error as? HostError { return L("Check the listing title, price and tags.") }
        return Say.error(error)
    }

    static func kind(_ kind: String) -> String {
        switch kind {
        case "sell": return L("Selling")
        case "buy": return L("Buying")
        case "trade": return L("Trading")
        case "services": return L("Services")
        case "jobs": return L("Jobs")
        default: return ""
        }
    }

    static func search(_ search: BoardSearch) -> String { [search.words, kind(search.category), search.place].filter { !$0.isEmpty }.joined(separator: " · ") }
}

private let kinds = ["sell", "buy", "trade", "services", "jobs"]

struct BoardView: View {
    enum Order { case newest, cheapest, dearest }

    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var board: Wallet.Board?
    @State private var shelf = Wallet.Shelf.all
    @State private var others = false
    @State private var rows: [Wallet.Listing] = []
    @State private var chosen: String?
    /// The conversation a deal was opened from, and the listing it belongs to.
    @State private var thread: (listing: String, dialog: String)?
    /// Grows with every deal opened: the same one opened again is shown again.
    @State private var opened = 0
    @State private var search = BoardSearch(words: "", place: "", category: "")
    @State private var order = Order.newest
    @State private var writing: StoredDraft?
    @State private var showsDeals = false
    @State private var showsHidden = false
    @State private var error = ""

    private var shown: [Wallet.Listing] {
        let fitting = rows.filter { search.fits($0) }
        switch order {
        case .newest: return fitting.sorted { $0.created > $1.created }
        // without a price: after all that have one
        case .cheapest: return fitting.sorted { ($0.price ?? .max) < ($1.price ?? .max) }
        case .dearest: return fitting.sorted { ($0.price ?? 0) > ($1.price ?? 0) }
        }
    }

    private var isWriting: Binding<Bool> { Binding(get: { writing != nil }, set: { if !$0 { writing = nil } }) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let board {
                if !board.available {
                    Hint(L("This copy of the program has no board."))
                } else if !board.enabled {
                    off(board)
                } else if board.phase == "consent" {
                    consent
                } else {
                    head(board)
                    if shelf == .all { finding }
                    ListAndDetail(isOpen: Binding(get: { rows.contains { $0.id == chosen } }, set: { if !$0 { chosen = nil } })) {
                        list(board)
                    } detail: {
                        if let listing = rows.first(where: { $0.id == chosen }) {
                            ListingView(listing: listing, board: board, start: thread.flatMap { $0.listing == listing.id ? $0.dialog : nil }, opened: opened, again: { writing = StoredDraft(again: listing) }, reload: { await read(refresh: false) }).id(listing.id)
                        } else {
                            Text(L("Choose a listing")).foregroundStyle(Paint.muted).frame(maxWidth: .infinity, maxHeight: .infinity)
                        }
                    }
                }
            } else if error.isEmpty {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            ErrorLine(text: error)
        }
        .padding(16)
        .task(id: "\(shelf.rawValue)\(others)") { await follow() }
        .task { await session.readDeals() }
        .sheet(isPresented: isWriting) { if let board, let writing { DraftView(board: board, language: model.language.rawValue, stored: writing) } }
        .sheet(isPresented: $showsHidden) { HiddenAuthorsView() }
        .sheet(isPresented: $showsDeals) { AllDealsView(open: open) }
    }

    private func list(_ board: Wallet.Board) -> some View {
        List(shown, selection: $chosen) { row in
            HStack(spacing: 10) {
                ListingIcon(name: row.icon)
                VStack(alignment: .leading, spacing: 2) {
                Text(row.title).lineLimit(1)
                Text([row.priceText.map { $0 + " GRIN" }, Say.kind(row.kind), row.place, session.dealBook?.sold.contains(row.id) == true ? L("Sold") : nil]
                    .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.caption).foregroundStyle(Paint.muted)
                }
            }
            .badge(Int(clamping: row.unseen))
            .choice(row.id, $chosen)
            .pageRow()
        }
        .pageList()
        .overlay { if shown.isEmpty { Text(board.phase == "ready" ? L("No listings to show.") : L("The board is starting…")).foregroundStyle(Paint.muted) } }
        .frame(minWidth: 240)
    }

    private func head(_ board: Wallet.Board) -> some View {
        Row {
            Picker(L("Show"), selection: $shelf) {
                Text(L("All")).tag(Wallet.Shelf.all)
                Text(L("Mine")).tag(Wallet.Shelf.mine)
                Text(L("Saved")).tag(Wallet.Shelf.bookmarks)
                Text(L("Replies")).tag(Wallet.Shelf.dialogs)
            }
            .pickerStyle(.segmented).labelsHidden().frame(maxWidth: 360)
            if shelf == .all { Toggle(L("Other programs too"), isOn: $others) }
            Gap()
            if let deals = session.dealBook?.deals, !deals.isEmpty { Button(L("All deals") + " · " + String(deals.count)) { showsDeals = true } }
            Button(L("New listing")) { writing = session.dealBook?.draft ?? StoredDraft() }.disabled(board.phase != "ready" || board.agreement == nil)
            Button(L("Hidden authors")) { showsHidden = true }
            WorkButton(L("Refresh"), prominent: false) { await read(refresh: true) }
        }
    }

    // ----- looking for something

    private var kept: Int? { session.dealBook?.searches.firstIndex { $0.isSame(search) } }

    @ViewBuilder private var finding: some View {
        Row {
            TextField(L("Find"), text: $search.words).textFieldStyle(.roundedBorder)
            TextField(L("Place"), text: $search.place).textFieldStyle(.roundedBorder).frame(maxWidth: 180)
            Picker(L("Category"), selection: $search.category) {
                Text(L("All")).tag("")
                ForEach(kinds, id: \.self) { Text(Say.kind($0)).tag($0) }
            }
            .fixedSize()
            Picker(L("Order of listings"), selection: $order) {
                Text(L("Newest first")).tag(Order.newest)
                Text(L("Lowest price")).tag(Order.cheapest)
                Text(L("Highest price")).tag(Order.dearest)
            }
            .labelsHidden().fixedSize()
        }
        if let book = session.dealBook, !others {
            Row {
                ForEach(book.searches, id: \.self) { one in
                    let fresh = one.fresh(rows)
                    Button(Say.search(one) + (fresh.count > 0 ? " · +" + String(min(fresh.count, 99)) : "")) { use(one, newest: fresh.newest) }.controlSize(.small)
                }
                if let kept {
                    Button(L("Forget this search")) { keep(book.searches.enumerated().filter { $0.offset != kept }.map(\.element)) }.controlSize(.small)
                } else if !Say.search(search).isEmpty && book.searches.count < 20 {
                    Button(L("Remember this search")) { remember(book) }.controlSize(.small)
                }
            }
        }
    }

    private func trimmed(_ text: String) -> String { String(text.trimmingCharacters(in: .whitespacesAndNewlines).prefix(120)) }

    private func remember(_ book: DealBook) {
        var one = BoardSearch(words: trimmed(search.words), place: trimmed(search.place), category: search.category)
        guard !book.searches.contains(where: { $0.isSame(one) }) else { return }
        // what is on the screen now has been seen
        one.seen = one.fresh(rows).newest
        search = one
        keep(book.searches + [one])
    }

    private func use(_ one: BoardSearch, newest: UInt64) {
        search = one
        guard let book = session.dealBook else { return }
        keep(book.searches.map { $0.isSame(one) ? BoardSearch(words: $0.words, place: $0.place, category: $0.category, seen: newest) : $0 })
    }

    private func keep(_ searches: [BoardSearch]) {
        Task {
            do { try await session.wallet.keep(searches: searches) } catch { self.error = Say.board(error) }
            await session.readDeals()
        }
    }

    private func open(_ deal: Deal) {
        thread = (deal.listing, deal.thread)
        opened += 1
        chosen = deal.listing
        guard !rows.contains(where: { $0.id == deal.listing }) else { return }
        // it stands among the own listings or among the conversations
        Task {
            for shelf in [Wallet.Shelf.mine, .dialogs, .bookmarks] {
                if let read = try? await session.wallet.listings(shelf, others: false, refresh: false), read.contains(where: { $0.id == deal.listing }) { return self.shelf = shelf }
            }
            error = L("The listing is no longer on the board.")
        }
    }

    // ----- the board itself

    /// What is said before the board is turned on is what is agreed to.
    private func direct(_ board: Wallet.Board) -> Bool { board.route == "direct" || session.connection?.isDirect == true }

    private func off(_ board: Wallet.Board) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L("the board is off")).font(.title3.bold())
            if direct(board) { Hint(Platform.isPhone ? L("Relays will see the address of this phone.") : L("Relays will see the address of this computer.")) }
            WorkButton(L("Turn on the board")) {
                do {
                    if let now = try await session.wallet.turn(.board, on: true, direct: direct(board), from: session.connection) { session.changed(now) }
                    error = ""
                } catch { self.error = Say.error(error) }
                await read(refresh: true)
            }
        }
    }

    /// It is on and waits for the owner's word to work without Tor.
    private var consent: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(L("Permission needed")).font(.title3.bold())
            Hint(L("The board needs your permission to work without Tor: its relays will see your IP."))
            WorkButton(L("Allow direct classifieds")) {
                do {
                    if let now = try await session.wallet.turn(.board, on: true, direct: true, from: session.connection) { session.changed(now) }
                    error = ""
                } catch { self.error = Say.error(error) }
                await read(refresh: true)
            }
        }
    }

    private func follow() async {
        rows = []
        var refresh = true
        while !Task.isCancelled && !session.ended {
            await read(refresh: refresh)
            refresh = false
            if session.dealBook?.deals.isEmpty == false { await session.readDeals() }
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
        }
    }

    private func read(refresh: Bool) async {
        do {
            let now = try await session.wallet.board()
            board = now
            error = ""
            guard now.enabled else { return }
            let read = try await session.wallet.listings(shelf, others: others, refresh: refresh)
            if !Task.isCancelled, read != rows { rows = read }
        } catch { if board == nil { self.error = Say.error(error) } }
    }
}

private struct HiddenAuthorsView: View {
    @Environment(Session.self) private var session
    @State private var authors: [Wallet.HiddenAuthor]?
    @State private var error = ""

    var body: some View {
        Panel(title: L("Hidden authors")) {
            if authors?.isEmpty == true { Hint(L("No hidden authors")) }
            ForEach(authors ?? []) { author in
                HStack {
                    Text(author.title).lineLimit(1)
                    Spacer()
                    WorkButton(L("Unhide"), prominent: false) { await run { try await session.wallet.unhide(author) } }
                }
            }
            ErrorLine(text: error)
        }
        .task { await run {} }
    }

    private func run(_ action: @MainActor () async throws -> Void) async {
        do {
            try await action()
            authors = try await session.wallet.hiddenAuthors()
            error = ""
        } catch { self.error = Say.board(error) }
    }
}

struct ListingView: View {
    @Environment(Session.self) private var session
    let listing: Wallet.Listing
    let board: Wallet.Board
    /// The conversation to show first.
    let start: String?
    let opened: Int
    let again: () -> Void
    let reload: @MainActor () async -> Void
    @State private var dialogs = Wallet.Dialogs.none
    @State private var older: [Wallet.Dialog.Line] = []
    @State private var olderBefore: UInt64?
    @State private var dialog: String?
    @State private var draft = ""
    @State private var error = ""
    @State private var note = ""
    @State private var agreed = false
    @State private var sharing = false
    @State private var cardName = ""
    /// The conversation the owner was asked about.
    @State private var removing: String?
    /// The request the owner was asked about.
    @State private var declining: String?
    @State private var mail: Mail?

    private var isSold: Bool { session.dealBook?.sold.contains(listing.id) == true }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text(listing.title).font(.title2.bold()).accessibilityAddTraits(.isHeader)
                if let price = listing.priceText { Text(price + " GRIN").font(.title3) }
                Hint([Say.kind(listing.kind), listing.place, listing.tags].filter { !$0.isEmpty }.joined(separator: " · "))
                Text(listing.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                if listing.pending { Hint(L("The publication is under way.")) }
                if board.route == "direct" { Toggle(Platform.isPhone ? L("Send directly: relays see the address of this phone") : L("Send directly: relays see the address of this computer"), isOn: $agreed) }
                if listing.own { ownActions } else { othersActions }
                Hint(L("We don't check listings or people.") + " " + L("The board holds no money and takes no part in the deal."))
                Divider()
                conversation
                if !note.isEmpty { Hint(note) }
                ErrorLine(text: error)
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minWidth: 320)
        .onAppear { if dialog == nil { dialog = start } }
        // another deal of the listing that is open already
        .onChange(of: opened) { if let start, start != dialog { choose(start) } }
        .task(id: dialog) { await follow() }
    }

    private var othersActions: some View {
        Row {
            WorkButton(listing.bookmarked ? L("Remove from saved") : L("Save"), prominent: false) { await act { try await session.wallet.bookmark(listing, !listing.bookmarked) } }
            WorkButton(L("Hide this author"), prominent: false) { await act { try await session.wallet.hide(listing) } }
        }
    }

    @ViewBuilder private var ownActions: some View {
        if listing.archived {
            Hint(isSold ? L("Sold. The listing is no longer on the board.") : L("The listing is no longer on the board."))
            Button(L("Publish again"), action: again).disabled(board.phase != "ready")
        } else {
            Row {
                WorkButton(listing.retryable ? L("Send again") : L("Extend for 30 days"), prominent: false) { await act { try await session.wallet.renew(listing, agreed: agreement) } }
                WorkButton(L("Withdraw"), prominent: false) { await act { try await session.wallet.withdraw(listing, agreed: agreement) } }
                if ["sell", "buy", "trade"].contains(listing.kind) {
                    WorkButton(listing.kind == "buy" ? L("Bought: take it off the board") : L("Sold: take it off the board"), prominent: false) {
                        await act {
                            try await session.wallet.withdraw(listing, agreed: agreement)
                            // the mark follows a withdrawal the wallet took
                            try await session.wallet.mark(listing, sold: true)
                        }
                        await session.readDeals()
                    }
                }
            }
            .disabled(!mayPublish)
            Toggle(L("Reply notifications"), isOn: Binding(get: { listing.notifies }, set: { on in Task { await act { try await session.wallet.notify(listing, on) } } }))
            Hint(L("Turning notifications off keeps replies in this listing’s conversation."))
        }
    }

    // ----- the conversation

    @ViewBuilder private var conversation: some View {
        if dialogs.waiting > 0 { Hint(L("Messages waiting for a new conversation — {}", String(dialogs.waiting))) }
        if dialogs.overflow { Hint(L("The queue filled up. Some replies may not have been saved.")) }
        if let next = dialogs.next {
            WorkButton(L("Open next conversation"), prominent: false) {
                await act { if let admitted = try await session.wallet.admit(next, to: listing) { choose(admitted) } }
            }
        }
        if let waiter = dialogs.waiter {
            if waiter.kind == "contact_card" { Hint(L("Contact card")) }
            if waiter.kind == "glaux_offer" { Hint(L("Contact offers GlauxMail")) }
            if !waiter.text.isEmpty {
                Text(waiter.text).lineLimit(4).padding(8).background(Paint.card, in: RoundedRectangle(cornerRadius: 10))
            }
            if declining == waiter.id {
                Hint(L("Decline this request? The person is not told."))
                if waiter.count > 1 { Hint(L("Messages from this person that will be removed — {}.", String(waiter.count))) }
                Hint(L("“Block sender” also turns away what this person writes here later. With a new key they can start again."))
                HStack {
                    WorkButton(L("Decline"), prominent: false) {
                        await act { try await session.wallet.turnAway(waiter.id, from: listing) }
                        declining = nil
                    }
                    WorkButton(L("Block sender"), prominent: false) {
                        await act { try await session.wallet.turnAway(waiter.id, from: listing, block: true) }
                        declining = nil
                    }
                    Button(L("Cancel")) { declining = nil }
                }
            } else {
                Button(L("Decline")) { declining = waiter.id }
            }
        }
        if dialogs.waiting > 0, dialogs.excess > 0 { Hint(L("Too many conversations are open. To let the next person in, remove: {}.", String(dialogs.excess))) }
        if dialogs.blocked > 0 {
            HStack {
                Hint(L("Blocked here — {}.", String(dialogs.blocked)))
                WorkButton(L("Unblock all"), prominent: false) { await act { try await session.wallet.unblockSenders(of: listing) } }
            }
        }
        // after a removal nobody is chosen: also the only one left is named here
        if dialogs.list.count > 1 || (current == nil && !dialogs.list.isEmpty) {
            Picker(L("Conversation"), selection: Binding(get: { current?.id }, set: { if let id = $0 { choose(id) } })) {
                if current == nil { Text(L("Conversation")).tag(String?.none) }
                ForEach(Array(dialogs.list.enumerated()), id: \.element.id) { index, one in
                    Text(one.name.isEmpty ? L("Conversation") + " " + String(index + 1) : one.name).tag(Optional(one.id))
                }
            }
        }
        // a deal outlives the conversation: it is linked and closed here
        if current == nil, let dialog, session.dealBook?.deals.contains(where: { $0.listing == listing.id && $0.thread == dialog }) == true {
            DealPanel(listing: listing, dialog: .removed(dialog)) { _ in }.id(dialog)
        }
        if let current {
            DealPanel(listing: listing, dialog: current) { line in draft = draft.isEmpty ? line : draft + " " + line }.id(current.id)
            if olderBefore != nil || (older.isEmpty && current.older != nil) {
                WorkButton(L("Load older replies"), prominent: false) { await loadOlder(current) }
            }
            ForEach(older) { bubble($0, current) }
            ForEach(current.lines) { bubble($0, current) }
            if !listing.external { reply(current) }
            if dialogs.own {
                if removing == current.id {
                    Hint(L("Remove this conversation from this device? The person is not told."))
                    if session.dealBook?.deals.contains(where: { $0.listing == listing.id && $0.thread == current.id }) == true {
                        Hint(L("The deal with this person stays in “All deals”."))
                    }
                    Hint(L("“Block sender” also turns away what this person writes here later. With a new key they can start again."))
                    HStack {
                        WorkButton(L("Delete"), prominent: false) {
                            await act { try await session.wallet.removeDialog(current.id, of: listing) }
                            removing = nil
                        }
                        WorkButton(L("Block sender"), prominent: false) {
                            await act { try await session.wallet.removeDialog(current.id, of: listing, block: true) }
                            removing = nil
                        }
                        Button(L("Cancel")) { removing = nil }
                    }
                } else {
                    Button(L("Remove the conversation")) { removing = current.id }
                }
            }
        }
    }

    private func bubble(_ line: Wallet.Dialog.Line, _ dialog: Wallet.Dialog) -> some View {
        HStack {
            if line.mine { Spacer(minLength: 40) }
            VStack(alignment: .leading, spacing: 4) {
                if line.kind == "contact_card" { Text(L("Contact card")).font(.callout.bold()) }
                if line.kind == "glaux_offer" { Text(line.mine ? L("You offered GlauxMail") : L("Contact offers GlauxMail")).font(.callout.bold()) }
                if let destinations = line.destinations { Text(destinations).font(.system(.caption, design: .monospaced)).textSelection(.enabled).fixedSize(horizontal: false, vertical: true) }
                if !line.text.isEmpty { Text(line.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true) }
                if line.mine, line.accepted != true { Text(line.accepted == false ? L("Relay refused the reply") : L("Relay acknowledgement is missing")).font(.caption2).foregroundStyle(Paint.muted) }
                // an invitation is taken only when it says where it leads
                if !line.mine && !line.reviewed && (line.kind == "contact_card" || line.destinations != nil) {
                    Row {
                        WorkButton(L("Accept")) { await accept(line, dialog) }
                        WorkButton(L("Decline"), prominent: false) { await act { try await session.wallet.declineCard(line, listing: listing, dialog: dialog) } }
                    }
                }
            }
            .padding(8)
            .background(line.mine ? Paint.mine : Paint.card, in: RoundedRectangle(cornerRadius: 10))
            if !line.mine { Spacer(minLength: 40) }
        }
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder private func reply(_ dialog: Wallet.Dialog) -> some View {
        TextField(L("Reply"), text: $draft, axis: .vertical).lineLimit(1...5).textFieldStyle(.roundedBorder)
        Row {
            WorkButton(L("Send")) { await send(dialog) }.disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !mayPublish)
            Button(L("Share my contact")) {
                sharing.toggle()
                Task {
                    guard cardName.isEmpty else { return }
                    let name = session.cardName
                    let own = try? await session.wallet.myCard(publicly: false)
                    cardName = name.isEmpty ? own?.name ?? "" : name
                }
            }
            .disabled(dialog.lines.isEmpty)
            Button(L("Offer GlauxMail")) { Task { await offer() } }.disabled(dialog.lines.isEmpty || !mayPublish)
        }
        if let mail { invitation(mail, dialog).panelled() }
        if sharing {
            HStack {
                TextField(L("Name on the card"), text: $cardName).textFieldStyle(.roundedBorder).frame(maxWidth: 240)
                WorkButton(L("Send my card"), prominent: false) {
                    await act {
                        try await session.wallet.sendCard(name: cardName.trimmingCharacters(in: .whitespaces), listing: listing, dialog: dialog, agreed: agreement)
                        sharing = false
                    }
                }
                .disabled(cardName.trimmingCharacters(in: .whitespaces).isEmpty || !mayPublish)
            }
        }
    }

    /// An invitation is of one route and one day; what the other side learns of
    /// this computer is said before it is sent.
    private func invitation(_ mail: Mail, _ dialog: Wallet.Dialog) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("Offer GlauxMail")).font(.headline)
            switch mail.route {
            case .i2p: Hint(["I2P", L("1 day")].joined(separator: " · "))
            case .auto: Hint(L("Direct fallback can reveal your IP. Invitations can include your IP even when I2P is ready.") + " · " + L("1 day"))
            case .direct: Hint(Platform.isPhone ? L("The other person will see your phone's IP address and port. Valid for 1 day.") : L("The other person will see your computer's IP address and port. Valid for 1 day."))
            }
            Row {
                WorkButton(L("Send invitation")) {
                    await act { try await session.wallet.offerMail(mail.route, listing: listing, dialog: dialog, agreed: agreement) }
                    self.mail = nil
                }
                Button(L("Cancel")) { self.mail = nil }
            }
        }
    }

    private func offer() async {
        let window = session.sheet?.id
        do {
            let read = try await session.wallet.mail()
            if read.canInvite { mail = read } else { session.turn(from: window, to: .mail(nil)) }
        } catch { self.error = Say.board(error) }
    }

    /// One that is gone is not replaced by another person under the owner's hands.
    private var current: Wallet.Dialog? { dialog == nil ? dialogs.list.first : dialogs.list.first { $0.id == dialog } }

    /// A direct publication needs the owner's word; over Tor none is given.
    private var mayPublish: Bool { board.phase == "ready" && (board.route == "tor" || (board.agreement == true && agreed)) }
    private var agreement: Bool { board.agreement == true && agreed }

    private func choose(_ id: String?) {
        dialog = id
        older = []
        olderBefore = nil
        draft = ""
        note = ""
        mail = nil
    }

    private func follow() async {
        while !Task.isCancelled && !session.ended {
            await read()
            // everything read here is on the screen: the owner has seen it
            if let current, current.lines.contains(where: \.unseen) { try? await session.wallet.seen(current, of: listing) }
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
        }
    }

    private func read() async {
        guard let read = try? await session.wallet.dialogs(listing, selected: dialog, network: session.network), read != dialogs else { return }
        dialogs = read
        // The one on the screen stays there when somebody else writes, and when
        // it is gone nobody takes its place until the owner chooses.
        if dialog == nil {
            dialog = read.list.first?.id
        } else if !read.list.contains(where: { $0.id == dialog }) {
            // should the person write again, nothing old is shown beside it
            older = []
            olderBefore = nil
            draft = ""
            mail = nil
        }
    }

    private func loadOlder(_ current: Wallet.Dialog) async {
        guard let before = olderBefore ?? current.older else { return }
        do {
            let page = try await session.wallet.dialogs(listing, selected: current.id, before: before, network: session.network).list.first { $0.id == current.id }
            let known = Set((older + current.lines).map(\.id))
            older = (page?.lines ?? []).filter { !known.contains($0.id) } + older
            olderBefore = page?.older
        } catch { self.error = Say.board(error) }
    }

    private func accept(_ line: Wallet.Dialog.Line, _ dialog: Wallet.Dialog) async {
        await act {
            let saved: String?
            if line.kind == "contact_card" {
                saved = try await session.wallet.acceptCard(line, listing: listing, dialog: dialog)
            } else {
                saved = try await session.wallet.acceptMail(line, listing: listing, dialog: dialog)
            }
            if let name = saved {
                note = L("You already have a contact with a name that looks the same. This one is saved as “{}”. Check the name before you pay.", Rules.clean(name, as: .name).text)
            } else { note = L("Saved. Compare the six check words with this person before you pay.") }
        }
        session.refresh()
    }

    private func send(_ dialog: Wallet.Dialog) async {
        let typed = draft
        await act {
            try await session.wallet.reply(typed.trimmingCharacters(in: .whitespacesAndNewlines), listing: listing, dialog: dialog, agreed: agreement)
            // what was typed meanwhile, or for another person, stays
            if draft == typed { draft = "" }
        }
    }

    private func act(_ action: @MainActor () async throws -> Void) async {
        error = ""
        note = ""
        do { try await action() } catch { self.error = Say.board(error) }
        await reload()
        await read()
    }
}

struct DraftView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    let board: Wallet.Board
    let language: String
    @State private var draft: StoredDraft
    @State private var published = false
    @State private var agreed = false
    @State private var error = ""

    init(board: Wallet.Board, language: String, stored: StoredDraft) {
        self.board = board
        self.language = language
        _draft = State(initialValue: stored)
    }

    var body: some View {
        Panel(title: L("New listing")) {
            Picker(L("Category"), selection: $draft.category) { ForEach(kinds, id: \.self) { Text(Say.kind($0)).tag($0) } }
            TextField(L("Listing title"), text: $draft.title).textFieldStyle(.roundedBorder)
            TextField(L("Description"), text: $draft.text, axis: .vertical).lineLimit(3...8).textFieldStyle(.roundedBorder)
            TextField(L("Price, GRIN (optional)"), text: $draft.price).amountField().textFieldStyle(.roundedBorder)
            TextField(L("Place (optional)"), text: $draft.place).textFieldStyle(.roundedBorder)
            Picker(L("Listing icon"), selection: $draft.icon) {
                Text(L("Other")).tag("")
                ForEach(Rules.listingIcons().filter { $0 != "other" }, id: \.self) { Text(Say.icon($0)).tag($0) }
            }
            if !draft.icon.isEmpty { ListingIcon(name: draft.icon) }
            TextField(L("Your own hashtags"), text: $draft.tags).textFieldStyle(.roundedBorder)
            Hint(L("Everyone can read a listing. Do not write your words, passwords or your home address in it."))
            Hint(Platform.isPhone ? L("What you have typed is kept on this phone until you publish it.") : L("What you have typed is kept on this computer until you publish it."))
            if board.route == "direct" { Toggle(Platform.isPhone ? L("Send directly: relays see the address of this phone") : L("Send directly: relays see the address of this computer"), isOn: $agreed) }
            ErrorLine(text: error)
            WorkButton(L("Publish")) { await publish() }.disabled(draft.isEmpty || draft.title.isEmpty || draft.text.isEmpty || (board.route == "direct" && !agreed))
        }
        .onDisappear { keep() }
    }

    /// An empty form erases what was kept; a published one too.
    private func keep() {
        let kept = published ? nil : draft
        guard kept != session.dealBook?.draft else { return }
        Task {
            try? await session.wallet.keep(draft: kept)
            await session.readDeals()
        }
    }

    private func publish() async {
        error = ""
        do {
            try await session.wallet.publish(draft.listing(), language: language, agreed: board.agreement == true && agreed)
            // the wallet has the listing now and can send it again itself
            published = true
            dismiss()
        } catch { self.error = Say.board(error) }
    }
}
