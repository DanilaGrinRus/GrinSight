import GrinSightKit
import SwiftUI

extension Say {
    /// How far the wallet itself knows a person. It never calls its own proof a
    /// comparison: that word belongs to two people who read the words aloud.
    static func trust(_ level: UInt64) -> String {
        switch level {
        case 4: return L("Six words match")
        case 3: return L("Verified in person")
        case 2: return L("Verified by link")
        case 1: return L("Details match")
        default: return L("Not verified")
        }
    }

    static func trust(_ level: UInt64, of name: String) -> String {
        switch level {
        case 4: return L("You and {} compared the six words. The key and the address are theirs.", name)
        case 3: return L("{} scanned the code from your screen. The key and the address are theirs.", name)
        case 2: return L("You met {} by a link for one person. The key and the address belong to one owner.", name)
        case 1: return L("The key and the address belong to one owner. The wallet does not know who it is.")
        default: return L("The wallet has not confirmed yet who has this key.")
        }
    }

    static func noLink(_ state: String) -> String {
        switch state {
        case "off": return L("You have turned off requests, so nobody can answer a link.")
        case "time": return L("The wallet is still checking the time on the Grin network. Try again in a minute.")
        case "full": return L("There are too many open links. Wait for one to be used.")
        default: return L("Could not make a link. Check Nostr in the connection settings.")
        }
    }
}

struct TrustMark: View {
    let level: UInt64
    private var sure: Bool { level >= 2 }

    var body: some View {
        HStack(spacing: 5) {
            if sure { Image(systemName: "checkmark.shield").accessibilityHidden(true) }
            Text(Say.trust(level))
        }
        .font(.callout)
        .foregroundStyle(sure ? Paint.ok : Paint.muted)
        .accessibilityElement(children: .combine)
    }
}

/// How the owner is called on the card. Asked once in the life of a wallet.
struct NameQuestion: View {
    @Binding var name: String
    static func fits(_ name: String) -> Bool {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return !name.isEmpty && name.utf8.count <= 64
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(L("How should people see you?")).font(.headline)
            Hint(L("The people you share your contact with will see this name."))
            TextField(L("Name"), text: $name).textFieldStyle(.roundedBorder)
            Hint(L("You can change it at any time."))
        }
    }
}

/// Giving oneself to a person: a link for one, a code on the screen, or a card
/// for everyone. The link is not kept once the window closes.
struct MeetView: View {
    @Environment(Session.self) private var session
    private enum Step { case choice, name, link, screen }
    @State private var step = Step.choice
    @State private var inPerson = false
    @State private var name = ""
    @State private var link = ""
    @State private var ends = Date.distantPast
    @State private var closed = false
    @State private var copied = false
    @State private var working = false
    @State private var error = ""

    private var title: String {
        switch step {
        case .choice, .name: return L("Share your contact")
        case .link: return L("A link for one person")
        case .screen: return L("Show your screen")
        }
    }

    var body: some View {
        Panel(title: title) {
            ErrorLine(text: error)
            if closed { Button(L("Change setting")) { session.sheet = .requests } }
            switch step {
            case .choice: choice
            case .name:
                NameQuestion(name: $name)
                WorkButton(L("Done")) { await give(inPerson, name: name) }.disabled(!NameQuestion.fits(name))
            case .link: ready
            case .screen: screen
            }
            if working { ProgressView() }
        }
        .onAppear { name = session.cardName }
        .onDisappear { link = "" }
    }

    @ViewBuilder private var choice: some View {
        way("paperplane", L("A link for one person"), L("Send it in any messenger. It works for 7 days.")) { Task { await give(false, name: nil) } }
        way("qrcode", L("Show a QR code in person"), L("It works for 10 minutes.")) { Task { await give(true, name: nil) } }
        way("megaphone", L("A card for everyone"), L("For a website or the board. You let in each person yourself.")) { session.sheet = .myCard }
        Hint(L("Each person needs a link of their own."))
    }

    private func way(_ sign: String, _ label: String, _ note: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: sign).frame(width: 28).foregroundStyle(Paint.ok).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(label).fontWeight(.semibold)
                    Hint(note)
                }
                Spacer(minLength: 0)
            }
            .padding(12)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .panelled()
        .disabled(working)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private var ready: some View {
        Text(L("Send this link to one person. They press “Add”, and you both can write and pay each other.")).fixedSize(horizontal: false, vertical: true)
        Hint(L("It works for 7 days and for the first person who presses “Add”."))
        HStack {
            ShareLink(item: link) { Text(L("Share")) }.buttonStyle(.borderedProminent)
            Button(copied ? L("Copied") : L("Copy the link")) {
                Platform.copy(link)
                copied = true
            }
        }
        WorkButton(L("A link for another person"), prominent: false) { await give(false, name: nil) }
    }

    private static func clock(_ seconds: Int) -> String {
        let rest = seconds % 60
        return "\(seconds / 60):" + (rest < 10 ? "0\(rest)" : "\(rest)")
    }

    @ViewBuilder private var screen: some View {
        TimelineView(.periodic(from: .now, by: 1)) { moment in
            let left = max(0, Int(ends.timeIntervalSince(moment.date)))
            if left > 0 {
                VStack(spacing: 12) {
                    QRCode(text: link).frame(width: 280, height: 280)
                    Text(L("The other person scans the code and presses “Add”. You have nothing to do.")).multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true)
                    Hint(L("{} left", Self.clock(left)))
                }
                .frame(maxWidth: .infinity)
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    Hint(L("The code has expired."))
                    WorkButton(L("Show a new code")) { await give(true, name: nil) }
                }
            }
        }
    }

    private func give(_ inPerson: Bool, name: String?) async {
        guard !working else { return }
        self.inPerson = inPerson
        working = true
        error = ""
        closed = false
        defer { working = false }
        do {
            let given = try await session.wallet.give(inPerson: inPerson, name: name?.trimmingCharacters(in: .whitespacesAndNewlines))
            if given.state == "ready", let made = given.link {
                link = made
                copied = false
                ends = Date().addingTimeInterval(TimeInterval(given.lasts))
                step = inPerson ? .screen : .link
            } else if given.state == "name" {
                step = .name
            } else {
                closed = given.state == "off"
                error = Say.noLink(given.state)
            }
        } catch { self.error = Say.error(error) }
        session.refresh()
    }
}

/// Several people came by a link made for one: one question, and until it is
/// answered nothing of the first is accepted by itself.
struct DoubtView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    /// As it was when the window opened. One more may come meanwhile.
    let asked: Requests.Doubt
    @State private var error = ""

    private var current: Requests.Doubt? { session.requests.doubts.first { $0.id == asked.id } }
    private var doubt: Requests.Doubt { current ?? asked }
    private var held: String? {
        doubt.people.firstIndex { $0.held }.map { doubt.names[$0] }
    }
    private var warning: String {
        if doubt.many { return L("Many people came by this link: it was published. Make a new link for your person.") }
        guard let held else { return L("The link was for one person, but others came too.") }
        return L("The link was for one person, but others came too. Until you answer, payments from {} are not accepted by themselves.", held)
    }

    var body: some View {
        Panel(title: L("Which of them is your person?")) {
            Text(warning)
                .foregroundStyle(Paint.warn).fixedSize(horizontal: false, vertical: true)
            if !doubt.many {
                ForEach(Array(zip(doubt.people.indices, doubt.people)), id: \.1.id) { index, one in
                    let name = doubt.names[index]
                    WorkButton(index == 0 ? L("{}, came first", name) : index == 1 ? L("{}, came second", name) : name, prominent: false) { await settle(one) }
                }
            }
            WorkButton(L("None of them"), prominent: false) { await settle(nil) }
            if !doubt.many { Hint(L("Ask your person which name they opened the link with.")) }
            ErrorLine(text: error)
        }
        // answered elsewhere, or the link was revoked
        .onChange(of: current == nil) { _, gone in if gone { dismiss() } }
    }

    private func settle(_ whose: Requests.Doubt.Claimant?) async {
        do {
            session.took(try await session.wallet.settle(doubt, whose))
            dismiss()
        } catch { self.error = L("The answer was not saved. Try again.") }
        session.refresh()
    }
}

extension Requests.Doubt {
    @MainActor var names: [String] { people.map { $0.name ?? L("Someone") } }
}

struct DoubtRow: View {
    @Environment(Session.self) private var session
    let doubt: Requests.Doubt

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 4) {
                Text(doubt.names.prefix(3).joined(separator: " · ")).fontWeight(.semibold)
                Hint(L("came by one link — which of them is your person?"))
            }
            Spacer()
            Button(L("Look")) { session.sheet = .doubt(doubt) }
        }
    }
}

/// Who came by the owner's link and is a contact already.
struct NewcomerRow: View {
    @Environment(Session.self) private var session
    let newcomer: Requests.Newcomer
    @State private var error = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(L("{} was added by your link", newcomer.name)).fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                Button { Task { await seen() } } label: { Image(systemName: "xmark") }.buttonStyle(.plain).accessibilityLabel(L("Close"))
            }
            HStack {
                Button(L("Write")) {
                    session.chosenContact = newcomer.key
                    Task { await seen() }
                }
                WorkButton(L("Delete"), prominent: false) { await remove() }
            }
            ErrorLine(text: error)
        }
        .padding(10)
        .panelled()
    }

    private func seen() async {
        if let requests = try? await session.wallet.saw(newcomer) { session.took(requests) }
    }

    private func remove() async {
        guard let contact = session.contact(newcomer.key) else { return await seen() }
        do {
            try await session.wallet.removeContact(contact)
            await seen()
        } catch { self.error = Say.error(error) }
        session.refresh()
    }
}
