import GrinSightKit
import Observation
import SwiftUI

/// The groups of the open wallet. What is sent is always what was on the
/// screen: a group that changed meanwhile is looked at again first.
@MainActor
@Observable
final class GroupBook {
    private(set) var groups: [GroupChat] = []
    private(set) var busy = false
    private(set) var error = ""
    /// Lines that were on the screen since the wallet was opened.
    private var displayed = Set<String>()

    @ObservationIgnored private var talk = GroupTalk()
    @ObservationIgnored private var letter: GroupLetter?
    /// A reading that a later one overtook is dropped.
    @ObservationIgnored private var turn = 0

    var usable: [String] { talk.usable }
    var unread: Int { groups.reduce(0) { $0 + unread($1) } }
    func unread(_ group: GroupChat) -> Int { group.lines.filter { $0.unread && !displayed.contains(group.id + ":" + $0.id) }.count }
    func display(_ line: GroupChat.Line, of group: GroupChat) { if line.unread { displayed.insert(group.id + ":" + line.id) } }
    func calm() { error = "" }

    /// Before a message key there are no groups.
    func read(_ session: Session) async {
        guard !busy else { return }
        await load(session)
    }

    private func load(_ session: Session) async {
        turn += 1
        let mine = turn
        guard let own = session.npub, let next = try? await session.wallet.groups(talk, own: own, contacts: session.contacts),
              let seen = try? next.groups(), mine == turn, !session.ended else { return }
        talk = next
        if seen != groups { groups = seen }
    }

    /// Does one thing for a group and reads the groups again before the next.
    private func act(_ session: Session, _ action: @MainActor (GroupTalk) async throws -> GroupLetter) async -> GroupLetter? {
        guard !busy else { return nil }
        busy = true
        error = ""
        defer { busy = false }
        var sent: GroupLetter?
        do {
            let letter = try await action(talk)
            sent = letter
            if !letter.missing.isEmpty { error = L("Not sent to {} of {} members", String(letter.missing.count), String(letter.count)) }
        } catch { self.error = Say.group(error) }
        await load(session)
        return sent
    }

    /// The new group's number once the wallet has it.
    func create(_ session: Session, name: String, picked: [String], shown: [String], text: String) async -> String? {
        guard let sent = await act(session, { try await session.wallet.createGroup($0, name: name, picked: picked, shown: shown, text: text) }) else { return nil }
        guard groups.contains(where: { $0.id == sent.group }) else { return nil }
        letter = sent.missing.isEmpty ? nil : sent
        return sent.group
    }

    /// `true`: every copy is with the wallet.
    func write(_ session: Session, _ text: String, to group: GroupChat) async -> Bool {
        let again = letter
        guard let sent = await act(session, { try await session.wallet.write(text, to: group, $0, again: again) }) else { return false }
        letter = sent.missing.isEmpty ? nil : sent
        return sent.missing.isEmpty
    }

    func change(_ session: Session, _ group: GroupChat, name: String, picked: [String], shown: [String]) async -> Bool {
        let sent = await act(session) { try await session.wallet.changeGroup(group, $0, name: name, picked: picked, shown: shown) }
        return sent?.missing.isEmpty == true
    }

    func leave(_ session: Session, _ group: GroupChat) async -> Bool {
        let sent = await act(session) { try await session.wallet.leaveGroup(group, $0, now: Date()) }
        return sent?.missing.isEmpty == true
    }
}

extension Say {
    static func group(_ error: any Error) -> String {
        guard let error = error as? RuleError else { return Say.error(error) }
        switch error.code {
        case "changed": return L("The group or your contacts changed. Look at it again.")
        case "few": return L("Pick at least two contacts")
        case "many": return L("A group holds at most {} people", "12")
        case "no_text": return L("Write the first message")
        case "too_long": return L("The message is too long for a group: shorten it")
        case "nobody": return L("No member of the group is your contact")
        case "not_kept": return L("Could not save the exit in this wallet")
        case "no_key": return L("Create a message key first")
        default: return Say.error(error)
        }
    }
}

struct GroupsView: View {
    @Environment(Session.self) private var session
    @Environment(\.dismiss) private var dismiss
    @State private var chosen: String?
    @State private var making = false

    private var book: GroupBook { session.groups }

    var body: some View {
        NavigationStack {
            Group {
                if making {
                    GroupForm(group: nil) { made in
                        making = false
                        chosen = made
                    }
                } else if let group = book.groups.first(where: { $0.id == chosen }) {
                    GroupChatView(group: group) { chosen = nil }.id(group.id)
                } else { list }
            }
            .navigationTitle(L("Groups"))
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(L("Close")) { dismiss() } }
                if making || chosen != nil {
                    ToolbarItem(placement: .navigation) {
                        Button(L("Groups")) {
                            making = false
                            chosen = nil
                            book.calm()
                        }
                        .disabled(book.busy)
                    }
                }
            }
        }
        .frame(minWidth: 460, minHeight: 520)
        .background(Backdrop())
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 10) {
            Hint(L("Conversations of several of your contacts at once. Only text: no payments in a group."))
            Button(L("New group")) { making = true }.disabled(session.npub == nil)
            if session.npub == nil { NeedsKey() }
            if book.groups.isEmpty { Hint(L("No groups yet")) }
            List(book.groups) { group in
                Button { chosen = group.id } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(session.title(of: group)).lineLimit(1)
                            Text(session.names(group.members)).font(.caption).foregroundStyle(Paint.muted).lineLimit(1)
                        }
                        Spacer()
                        if book.unread(group) > 0 { Text(verbatim: String(book.unread(group))).font(.caption.bold()) }
                        if let last = group.lines.last { Text(Words.date(last.at, time: true)).font(.caption).foregroundStyle(Paint.muted) }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain).listRowBackground(Color.clear)
            }
            .scrollContentBackground(.hidden)
        }
        .padding(16)
    }
}

private struct GroupChatView: View {
    @Environment(Session.self) private var session
    let group: GroupChat
    let left: () -> Void
    @State private var draft = ""
    @State private var editing = false
    @State private var exchanging = false
    @State private var leaving = false

    private var book: GroupBook { session.groups }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if editing {
                GroupForm(group: group) { _ in editing = false }
            } else if exchanging { exchange } else { talk }
        }
        .padding(16)
    }

    @ViewBuilder private var talk: some View {
        HStack {
            VStack(alignment: .leading) {
                Text(session.title(of: group)).font(.title3.bold()).accessibilityAddTraits(.isHeader)
                Text(session.names(group.members)).font(.caption).foregroundStyle(Paint.muted)
            }
            Spacer()
            if !group.leaving {
                Button(L("Members and name")) { editing = true }
                if !group.unknown.isEmpty { Button(L("Exchange contacts") + " · " + String(group.unknown.count)) { exchanging = true } }
                Button(L("Leave the group")) { leaving = true }
            }
        }
        .disabled(book.busy)
        if leaving {
            VStack(alignment: .leading, spacing: 8) {
                Text(L("Leave the group? Only members in your contacts can be notified."))
                HStack {
                    WorkButton(L("Leave")) { await leave() }
                    Button(L("Cancel")) { leaving = false }
                }
            }
            .panelled()
        }
        if let note { Hint(note) }
        ScrollViewReader { reader in
            ScrollView { LazyVStack(alignment: .leading, spacing: 8) { ForEach(group.lines) { row($0).id($0.id) } } }
                .onChange(of: group.lines.last?.id, initial: true) { _, last in if let last { reader.scrollTo(last, anchor: .bottom) } }
        }
        ErrorLine(text: book.error)
        if group.leaving {
            WorkButton(L("Try again")) { await leave() }
        } else if group.canWrite {
            if let retry = group.retry {
                WorkButton(L("Retry missing copies only"), prominent: false) { if await book.write(session, retry, to: group), draft.trimmingCharacters(in: .whitespacesAndNewlines) == retry { draft = "" } }
            }
            HStack(alignment: .bottom) {
                TextField(L("Message"), text: $draft, axis: .vertical).lineLimit(1...5).textFieldStyle(.themed)
                WorkButton(L("Send")) { await send() }.disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || book.busy)
            }
        }
    }

    private var note: String? {
        if let offer = group.offer { return L("Proposed members: {}. Review and save your recipients before writing.", session.names(offer.members)) }
        if group.review { return L("Choose and save the recipients before writing.") }
        if group.leaving { return L("Some members still need the exit notice. Retry to finish leaving.") }
        return group.missing.isEmpty ? nil : L("Not in your contacts, so they do not get your messages: {}", session.names(group.missing))
    }

    @ViewBuilder private func row(_ line: GroupChat.Line) -> some View {
        if line.kind.isEmpty {
            HStack {
                if line.mine { Spacer(minLength: 60) }
                VStack(alignment: .leading, spacing: 4) {
                    if !line.mine { Text(session.name(of: line.from)).font(.caption.bold()) }
                    Text(line.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    Text(Words.date(line.at, time: true) + state(line)).font(.caption2).foregroundStyle(Paint.muted)
                }
                .padding(10)
                .background(line.mine ? Paint.mine : Paint.card, in: RoundedRectangle(cornerRadius: 12))
                if !line.mine { Spacer(minLength: 60) }
            }
            .onAppear { session.groups.display(line, of: group) }
        } else {
            let who = line.mine ? L("You") : session.name(of: line.from)
            Text((line.kind == "left" ? L("{} left the group", who) : L("{} changed the name or the members of the group", who)) + " · " + Words.date(line.at, time: true))
                .font(.caption).italic().foregroundStyle(Paint.muted).frame(maxWidth: .infinity)
                .onAppear { session.groups.display(line, of: group) }
        }
    }

    private func state(_ line: GroupChat.Line) -> String {
        if line.archived { return " · " + L("from the archive") }
        guard line.mine else { return "" }
        var parts: [String] = []
        if line.expired > 0 { parts.append(L("expired: {} of {}", String(line.expired), String(line.copies))) }
        if line.waiting > 0 { parts.append(L("waiting to be delivered: {} of {}", String(line.waiting), String(line.copies))) }
        return " · " + (parts.isEmpty ? L("sent") : parts.joined(separator: " · "))
    }

    private func send() async {
        let text = draft
        if await book.write(session, text, to: group), draft == text { draft = "" }
    }

    private func leave() async {
        if await book.leave(session, group) { left() } else { leaving = false }
    }

    /// Keys a group names are only shown: adding one is the owner's own step.
    private var exchange: some View {
        VStack(alignment: .leading, spacing: 10) {
            Hint(L("For two-way delivery, add each other. Check the public key with the person first. Your card is only shared when you choose to share it."))
            ForEach(group.unknown, id: \.self) { key in
                VStack(alignment: .leading, spacing: 6) {
                    Text(key).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    WorkButton(L("Add a contact"), prominent: false) { await session.open(text: key) }
                }
                .panelled()
            }
            Button(L("Share your contact")) { session.sheet = .meet }
            Button(L("Back")) { exchanging = false }
            Spacer()
        }
    }
}

/// The members and the name: of a new group, or of one that is there.
private struct GroupForm: View {
    @Environment(Session.self) private var session
    let group: GroupChat?
    let done: (String?) -> Void
    @State private var name = ""
    @State private var text = ""
    @State private var picked = Set<String>()
    /// The list the ticks belong to: another list of contacts needs new ticks.
    @State private var shown: [String] = []

    private var book: GroupBook { session.groups }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                Hint(group == nil ? L("Tick the contacts of the group: at least two.") : L("Tick your recipients. Each contact decides separately who receives their messages."))
                ForEach(shown, id: \.self) { key in
                    Toggle(session.name(of: key), isOn: Binding(get: { picked.contains(key) }, set: { on in if on { picked.insert(key) } else { picked.remove(key) } }))
                }
                if shown.isEmpty { Hint(L("No contacts yet.")) }
                TextField(L("Name of the group (optional)"), text: $name).textFieldStyle(.themed)
                if group == nil { TextField(L("First message"), text: $text, axis: .vertical).lineLimit(1...5).textFieldStyle(.themed) }
                ErrorLine(text: book.error)
                HStack {
                    if let group {
                        WorkButton(L("Save and tell the members")) { if await book.change(session, group, name: name, picked: ordered, shown: shown) { done(nil) } else { list() } }
                            .disabled(picked.isEmpty)
                    } else {
                        WorkButton(L("Create and send")) { if let made = await book.create(session, name: name, picked: ordered, shown: shown, text: text) { done(made) } else { list() } }
                            .disabled(picked.count < 2 || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    Button(L("Cancel")) {
                        book.calm()
                        done(nil)
                    }
                    .disabled(book.busy)
                }
            }
            .disabled(book.busy)
        }
        .onAppear(perform: begin)
    }

    private var ordered: [String] { shown.filter { picked.contains($0) } }

    private func begin() {
        book.calm()
        shown = book.usable
        guard let group else { return }
        name = group.offer?.name ?? group.name.text
        // somebody an offer adds stays without a tick until the owner puts it
        guard group.chosen else { return }
        picked = Set(shown.filter { key in group.members.contains(key) && (group.offer.map { $0.members.contains(key) } ?? true) })
    }

    /// After a refusal the ticks are for the contacts there are now.
    private func list() {
        guard shown != book.usable else { return }
        shown = book.usable
        picked = picked.intersection(shown)
    }
}

extension Session {
    func name(of key: String) -> String { contact(key)?.name.text ?? String(key.prefix(10)) + "…" }
    func names(_ keys: [String]) -> String { keys.map { name(of: $0) }.joined(separator: ", ") }
    func title(of group: GroupChat) -> String { group.name.text.trimmingCharacters(in: .whitespaces).isEmpty ? names(group.members) : group.name.text }
}
