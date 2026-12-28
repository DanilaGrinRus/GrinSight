import GrinSightKit
import SwiftUI

/// The pages of an open wallet on a phone: the four of every day at the
/// bottom, the others one press further.
struct MainView: View {
    @Environment(AppModel.self) private var model
    @Environment(Session.self) private var session
    @State private var switching: Place.Slot?

    private enum Spot: Hashable { case page(Page), more }

    private static let front: [Page] = [.home, .payments, .people, .board]

    /// A page that is not at the bottom lies under "More".
    private var spot: Binding<Spot> {
        Binding(get: {
            guard let page = session.page, Self.front.contains(page) else { return Spot.more }
            return Spot.page(page)
        }, set: { chosen in
            switch chosen {
            case .page(let page): session.page = page
            // a press on "More" while one of its pages is open goes back to the list
            case .more: session.page = nil
            }
        })
    }

    private var path: Binding<[Page]> {
        Binding(get: {
            guard let page = session.page, !Self.front.contains(page) else { return [] }
            return [page]
        }, set: { pages in
            // a stack that is not on the screen changes nothing
            guard spot.wrappedValue == .more else { return }
            session.page = pages.last
        })
    }

    private var rest: [Page] { session.pages.filter { !Self.front.contains($0) } }

    var body: some View {
        @Bindable var session = session
        TabView(selection: spot) {
            ForEach(Self.front) { page in
                NavigationStack { PageView(page: page).navigationBarTitleDisplayMode(.inline).toolbar { tools } }
                    .tabItem { Label(page.title, systemImage: page.symbol) }
                    .badge(count(page))
                    .tag(Spot.page(page))
            }
            NavigationStack(path: path) {
                more
                    .navigationDestination(for: Page.self) { PageView(page: $0).navigationBarTitleDisplayMode(.inline) }
            }
            .tabItem { Label(L("More"), systemImage: "ellipsis") }
            .tag(Spot.more)
        }
        .sheet(item: $session.sheet) { SheetView(sheet: $0) }
        .sheet(item: $switching) { SwitchView(slot: $0) }
    }

    private func count(_ page: Page) -> Int {
        switch page {
        case .people: return session.unreadTotal + session.groups.unread
        case .board: return Int(clamping: session.boardUnseen)
        default: return 0
        }
    }

    @ToolbarContentBuilder private var tools: some ToolbarContent {
        ToolbarItem(placement: .topBarLeading) {
            Button { Task { await model.lock() } } label: { Label(L("Lock the wallet"), systemImage: "lock") }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button { session.sheet = .notices } label: { Label(L("Notification history"), systemImage: session.notices.unread > 0 ? "bell.badge" : "bell") }
                .accessibilityValue(String(session.notices.unread))
        }
    }

    private var more: some View {
        List {
            Section {
                ForEach(rest) { page in NavigationLink(value: page) { Label(page.title, systemImage: page.symbol) } }
            }
            .listRowBackground(Rectangle().fill(Paint.card))
            Section {
                Button { session.sheet = .help } label: { Label(L("Help"), systemImage: "questionmark.circle") }
                if let others = model.others, !others.isEmpty {
                    Menu {
                        ForEach(others) { slot in Button(model.title(slot)) { switching = slot } }
                    } label: { Label(model.currentTitle, systemImage: "wallet.bifold") }
                        .accessibilityLabel(L("Wallet"))
                } else { Label(model.currentTitle, systemImage: "wallet.bifold") }
                Button { Task { await model.lock() } } label: { Label(L("Lock the wallet"), systemImage: "lock") }
            } footer: { if session.network == .test { Text(verbatim: "Testnet").foregroundStyle(Paint.warn) } }
            .listRowBackground(Rectangle().fill(Paint.card))
        }
        .scrollContentBackground(.hidden)
        .background(Backdrop())
        .navigationTitle(L("More"))
        .navigationBarTitleDisplayMode(.inline)
    }
}
