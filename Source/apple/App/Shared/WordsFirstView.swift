import GrinSightKit
import SwiftUI

/// The recovery words, asked for at the first "Receive". Until they are written
/// down the wallet takes no money and has no address to show. After the third
/// word the same window is "Receive".
struct WordsFirstView: View {
    @Environment(Session.self) private var session
    private enum Step { case password, words, check }
    @State private var step = Step.password
    @State private var typed = ""
    /// Kept from the password to the third word, and wiped with the window.
    @State private var password: SecretBytes?
    @State private var words: [String] = []
    /// The numbers asked for, in the order of the paper.
    @State private var asked: [Int] = []
    @State private var found = 0
    @State private var choice: [String] = []
    @State private var error = ""
    @State private var working = false

    var body: some View {
        Panel(title: step == .check ? L("Check your copy") : L("First write down your words")) {
            switch step {
            case .password: why
            case .words: paper
            case .check: check
            }
            ErrorLine(text: error)
            if working { ProgressView().controlSize(.small) }
        }
        .task { if let made = session.takeMadeWith() { await show(made) } }
        .onDisappear { forget() }
    }

    @ViewBuilder private var why: some View {
        Text(L("The words bring your money back if this device is lost or broken. Nobody else can do that, not even we.")).fixedSize(horizontal: false, vertical: true)
        Hint(L("Take paper and a pen. It is done once, and then you can receive money."))
        PasswordField(L("Wallet password"), text: $typed) { Task { await show() } }
        WorkButton(L("Show the words")) { await show() }.disabled(typed.isEmpty || working)
    }

    @ViewBuilder private var paper: some View {
        Hint(L("Write the words on paper in this order. Whoever knows them controls the money."))
        WordsGrid(words: words)
        Button(L("I wrote them down")) { begin() }.buttonStyle(.main)
    }

    @ViewBuilder private var check: some View {
        HStack(spacing: 6) {
            ForEach(0..<3, id: \.self) { index in
                Capsule().fill(index < found ? Paint.ok : Paint.line).frame(height: 6)
            }
        }
        .accessibilityHidden(true)
        if asked.indices.contains(found) {
            Text(L("Touch word No. {}", String(asked[found]))).font(.title3.bold())
            LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 8) {
                ForEach(choice, id: \.self) { word in
                    Button { Task { await touch(word) } } label: { Text(verbatim: word).frame(maxWidth: .infinity) }
                }
            }
            .controlSize(.large)
            .disabled(working)
            .privateScreen()
        }
        Button(L("Show the words again")) { again() }.disabled(working)
    }

    private func show() async {
        guard !typed.isEmpty, !working else { return }
        await show(taken($typed))
    }

    private func show(_ secret: SecretBytes) async {
        working = true
        error = ""
        defer { working = false }
        do {
            guard let words = try await session.wallet.dueWords(password: secret) else {
                secret.wipe()
                return session.wordsWritten()
            }
            guard !session.ended else { return secret.wipe() }
            password?.wipe()
            password = secret
            self.words = words
            asked = Self.three(of: words.count)
            step = .words
        } catch {
            secret.wipe()
            self.error = Say.error(error)
        }
    }

    private static func three(of count: Int) -> [Int] { Array(Array(1...max(count, 3)).shuffled().prefix(3)).sorted() }

    private func begin() {
        found = 0
        error = ""
        offer()
        step = .check
    }

    private func again() {
        found = 0
        error = ""
        step = .words
    }

    /// The right word and five others of the same phrase. The order of the
    /// alphabet says nothing of which is right.
    private func offer() {
        guard asked.indices.contains(found), words.indices.contains(asked[found] - 1) else { return choice = [] }
        let right = words[asked[found] - 1]
        choice = ([right] + Set(words).subtracting([right]).shuffled().prefix(5)).sorted()
    }

    private func touch(_ word: String) async {
        guard !working, asked.indices.contains(found), words.indices.contains(asked[found] - 1) else { return }
        guard words[asked[found] - 1] == word else {
            error = L("Word No. {} is another one. Look at your copy, or at the words again.", String(asked[found]))
            // trying them one after another leads nowhere: other words are asked for
            asked = Self.three(of: words.count)
            found = 0
            return offer()
        }
        error = ""
        found += 1
        if found < asked.count { return offer() }
        guard let password else { return }
        working = true
        defer { working = false }
        let numbered = SecretBytes(asked.map { "\($0) \(words[$0 - 1])" }.joined(separator: " "))
        defer { numbered.wipe() }
        do {
            try await session.wallet.completeBackup(password: password, numbered: numbered)
            forget()
            session.wordsWritten()
        } catch {
            found = 0
            offer()
            self.error = Say.error(error)
        }
    }

    private func forget() {
        password?.wipe()
        password = nil
        words = []
        choice = []
        typed = ""
    }
}
