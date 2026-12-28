import GrinSightKit
import Observation
import SwiftUI

/// What is known of newer versions. The program does not update itself: the
/// new one is taken from the release page by hand.
@MainActor
@Observable
final class Updates {
    private(set) var news = ReleaseNews.none
    private(set) var saved = true

    @ObservationIgnored private var place: Place?
    /// The route profile of the wallet decides whether asking is on by itself.
    @ObservationIgnored private var profile: UInt64 = 0
    /// The route the last question went by.
    @ObservationIgnored private var route: [String] = []

    func begin(_ place: Place, profile: UInt64) {
        self.place = place
        self.profile = profile
        read()
    }

    private func read() {
        guard Platform.hasUpdates, let place, let read = try? place.news(current: Platform.version, profile: profile) else { return }
        if read != news { news = read }
    }

    /// Every round of an open wallet: asks when a question is due, and shows
    /// an answer that came.
    func look(connection: Connection?, verified: Bool) {
        guard let connection, let place else { return }
        let now = [String(connection.profile), connection.way, connection.bridges]
        // a question under way must not go on over a route that was left
        if now != route {
            Place.stopNews()
            route = now
            profile = connection.profile
        }
        if verified && news.enabled { place.askNews(over: connection) }
        read()
    }

    func enable(_ on: Bool) { change { try $0.enableNews(on, current: Platform.version, profile: profile) } }
    func dismiss() { change { try $0.dismissNews(news.version, current: Platform.version, profile: profile) } }

    private func change(_ action: (Place) throws -> ReleaseNews) {
        guard let place else { return }
        do {
            news = try action(place)
            saved = true
        } catch { saved = false }
    }
}

/// A line on the main page and on the page of the password.
struct UpdateLine: View {
    @Environment(AppModel.self) private var model
    @State private var open = false

    var body: some View {
        if !model.updates.news.version.isEmpty {
            HStack {
                Text(L("Version {} is out", model.updates.news.version)).fontWeight(.semibold)
                Spacer()
                Button(L("Details")) { open = true }
            }
            .padding(12)
            .background(Paint.soft, in: RoundedRectangle(cornerRadius: 12))
            .sheet(isPresented: $open) { UpdatesView() }
        }
    }
}

struct UpdatesView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let news = model.updates.news
        Panel(title: L("Updates")) {
            Text(news.version.isEmpty ? L("Installed {}", Platform.version) : L("Installed {}, available v{}", Platform.version, news.version))
            if !news.version.isEmpty { Hint(L("Download v{} from the release page and install it over this version.", news.version)) }
            Row {
                if let page = news.page { Button(L("Open release page")) { Platform.open(page) }.buttonStyle(.main) }
                if !news.version.isEmpty {
                    Button(L("Hide until the next version")) {
                        model.updates.dismiss()
                        dismiss()
                    }
                }
            }
            Hint(L("Links open in the system browser and use its network settings."))
            Divider()
            Toggle(L("Check for new versions after sync"), isOn: Binding(get: { news.enabled }, set: { model.updates.enable($0) }))
            Hint(L("Asks GitHub at most once a day, over the connection chosen for the wallet: Tor or direct. Only a notice is shown; nothing is downloaded."))
            if !model.updates.saved { ErrorLine(text: L("This choice could not be saved.")) }
        }
    }
}
