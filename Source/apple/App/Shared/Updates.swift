import GrinSightKit
import Observation
import SwiftUI

/// What is known of newer versions. The program does not install itself: it
/// downloads and checks the package when asked, and the owner installs it.
@MainActor
@Observable
final class Updates {
    private(set) var news = ReleaseNews.none
    private(set) var saved = true
    private(set) var download = Place.Download.idle
    /// The wallet itself works without Tor: GitHub sees the address.
    private(set) var direct = false

    @ObservationIgnored private var place: Place?
    /// The route profile of the wallet decides whether asking is on by itself.
    @ObservationIgnored private var profile: UInt64 = 0
    /// The route the last question went by.
    @ObservationIgnored private var route: [String] = []
    @ObservationIgnored private var connection: Connection?
    @ObservationIgnored private var follow: Task<Void, Never>?

    func begin(_ place: Place, profile: UInt64) {
        leave()
        self.place = place
        self.profile = profile
        read()
    }

    /// The wallet is closed: nothing goes its way any more, a download neither.
    func leave() {
        Place.stopDownload()
        connection = nil
        route = []
        direct = false
    }

    private func read() {
        guard Platform.hasUpdates, let place, let read = try? place.news(current: Platform.version, profile: profile) else { return }
        take(read)
    }

    private func take(_ read: ReleaseNews) {
        // what was downloaded, or is on its way, belongs to the version named
        if read.version != news.version {
            Place.stopDownload()
            follow?.cancel()
            download = .idle
        }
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
        self.connection = connection
        direct = connection.isDirect
        if verified && news.enabled { place.askNews(over: connection) }
        read()
    }

    /// The release has no valid signature: it is not to be installed.
    var forged: Bool {
        if case .failed(let why) = download { return why == "untrusted" || why == "unsigned" }
        return false
    }

    /// Only for an open wallet with a route: a download goes the wallet's own way.
    var canDownload: Bool { Platform.downloads != nil && connection.map { !$0.isPending } == true && !news.version.isEmpty }

    func startDownload() {
        guard let place, let connection, canDownload, let folder = Platform.downloads else { return }
        do { download = try place.download(version: news.version, current: Platform.version, into: folder, over: connection) } catch {
            download = .failed((error as? RuleError)?.code ?? "storage")
            return
        }
        follow?.cancel()
        follow = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(300))
                let now = Place.downloadState()
                self?.download = now
                guard case .running = now else { return }
            }
        }
    }

    func showDownload() {
        Task {
            // the sum of the whole file is read again: not on the main thread
            let file = await Task.detached { Place.downloadedFile() }.value
            if let file { Platform.reveal(file) } else { download = .failed("changed") }
        }
    }

    func enable(_ on: Bool) { change { try $0.enableNews(on, current: Platform.version, profile: profile) } }
    func dismiss() { change { try $0.dismissNews(news.version, current: Platform.version, profile: profile) } }

    private func change(_ action: (Place) throws -> ReleaseNews) {
        guard let place else { return }
        do {
            take(try action(place))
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
            if model.updates.canDownload { download } else if !news.version.isEmpty {
                Hint(L("Download v{} from the release page and install it over this version.", news.version))
            }
            Row {
                // nobody is led to the page of a release that is not to be installed
                if let page = news.page, !model.updates.forged { Button(L("Open release page")) { Platform.open(page) } }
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

    @ViewBuilder private var download: some View {
        let updates = model.updates
        switch updates.download {
        case .idle: offer
        case .running(let share, let done, let total):
            ProgressView(value: share).frame(maxWidth: 360)
            Hint(total > 0 ? L("{} of {} MB", String(done), String(total)) : L("Connecting…"))
            Button(L("Cancel")) { Place.stopDownload() }
        case .ready(let file, let renamed):
            Text(L("Downloaded and checked: the signature of the release fits.")).foregroundStyle(Paint.ok).fixedSize(horizontal: false, vertical: true)
            Text(file).font(.caption).foregroundStyle(Paint.muted).textSelection(.enabled)
            if renamed { Text(L("Another file with the usual name was already in this folder. Open only the file named above.")).foregroundStyle(Paint.warn).fixedSize(horizontal: false, vertical: true) }
            Hint(L("Close GrinSight, open this file and install it over this version. The wallet data stays."))
            Button(L("Show the file")) { updates.showDownload() }.buttonStyle(.main)
        case .failed(let why):
            ErrorLine(text: Say.download(why))
            // a package that is not signed by the key of this program is not offered again
            if !updates.forged { offer }
        }
    }

    @ViewBuilder private var offer: some View {
        Hint(L("The wallet downloads v{} for this system and checks its signature. You install it yourself.", model.updates.news.version)
            + (model.updates.direct ? " " + L("GitHub will see your IP address.") : ""))
        Button(L("Download the update")) { model.updates.startDownload() }.buttonStyle(.main)
    }
}

extension Say {
    static func download(_ code: String) -> String {
        switch code {
        case "unavailable": return L("This release has no package for this system. Open the release page.")
        case "unsigned": return L("This release has no valid signature of the GrinSight authors, or some of its files are missing. Do not install it.")
        case "network": return L("The download broke off. Press again: it goes on from the same place.")
        case "untrusted": return L("The signature or the sum of the package does not fit. The file is deleted. Do not install this release and tell the authors.")
        case "busy": return L("Another GrinSight window is downloading the update.")
        case "changed": return L("The file in Downloads is gone or was changed. Download it again.")
        default: return L("The file could not be saved. Check the free space and the Downloads folder.")
        }
    }
}
