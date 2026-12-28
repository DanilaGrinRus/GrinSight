import Foundation
import GrinSightKit
import Observation

/// The state of the window. It holds no password and no words: they pass
/// through a view for one request and are wiped (ADR-073). Everything of an
/// open wallet lives in `Session` and goes with it.
@MainActor
@Observable
final class AppModel {
    enum Phase: Equatable {
        case starting
        /// The wallet process did not start; the reason is said.
        case broken(String)
        case locked
        case create
        case restore
        /// Unlocked, reading the wallet for the first time.
        case opening
        case open
    }

    private(set) var phase = Phase.starting
    private(set) var wallets: Place.Wallets?
    private(set) var current: UInt64 = 1
    /// `false`: there is no wallet in the chosen place yet.
    private(set) var hasProfile = true
    private(set) var session: Session?
    let updates = Updates()
    /// The balance is covered on the main page. Only what is drawn: a payment
    /// is always priced and confirmed with its real sums.
    var concealed = false
    private(set) var busy = false
    private(set) var language = Language.en
    private(set) var tint = Tint.aurora
    /// The rollback guard was refused: the page offers a new one.
    private(set) var guardRefused = false
    /// The folder of wallets chosen earlier is gone or damaged: another one can
    /// be looked for, or the usual one taken.
    private(set) var choiceGone = false
    /// The password was given and the wallet has not answered yet.
    private(set) var isUnlocking = false
    private(set) var openingCancelled = false
    var loginError = ""
    var loginNote = ""

    /// The words to write down, and what they are confirmed with. Kept in
    /// bytes until three words are typed back, then wiped.
    private(set) var backup: Backup?

    @ObservationIgnored private var place: Place?
    @ObservationIgnored private var process: HostProcess?
    @ObservationIgnored private var wallet: Wallet?
    @ObservationIgnored private var profile = ""
    @ObservationIgnored private var notes: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    /// The latest unlocking. One that a lock has overtaken changes nothing more.
    @ObservationIgnored private var attempt = 0
    /// The wallets made since the program started, by their folders.
    @ObservationIgnored private var made = Set<String>()

    init() {
        Words.use(.ofSystem)
        language = Words.language
    }

    // ----- start and end

    func start() async {
        guard phase == .starting else { return }
        choiceGone = false
        do {
            let place = try await Task.detached { try Platform.findPlace() }.value
            self.place = place
            let saved = (try? place.settings()) ?? [:]
            if let language = saved["lang"].flatMap(Language.init(rawValue:)) { use(language) }
            tint = Tint(saved: saved)
            loginNote = Platform.startNote ?? notice(place.notice)
            let list = try place.wallets()
            wallets = list
            await run(list.chosen)
        } catch let error as RuleError where error.code == "profile_choice" {
            choiceGone = true
            phase = .broken(L("The wallet folder chosen earlier is missing or damaged."))
        } catch {
            phase = .broken(Say.error(error))
        }
    }

    private func notice(_ code: String?) -> String {
        switch code {
        case "occupied": return L("The new wallet folder belongs to another installation. Using the previous folder.")
        case "deferred": return L("The wallet folder move is paused. Close other copies and restart GrinSight.")
        case "shared_guards": return L("The wallet keeps its previous folder: other wallet profiles share it. Nothing to do.")
        default: return ""
        }
    }

    /// The choice of another folder is given up; that folder stays as it is.
    func useUsualFolder() async {
        guard choiceGone else { return }
        do { try Place.useUsual() } catch { return phase = .broken(L("Could not open this profile. Search again.")) }
        place = nil
        phase = .starting
        await start()
    }

    /// Starts the wallet process for one wallet, in place of the one before.
    private func run(_ number: UInt64) async {
        guard let place else { return }
        generation += 1
        let turn = generation
        // the words of a wallet that this process was making are not shown on
        dropBackup()
        busy = true
        defer { if turn == generation { busy = false } }
        notes?.cancel()
        wallet = nil
        if let process {
            self.process = nil
            await process.stop()
        }
        guard turn == generation else { return }
        var started: HostProcess?
        do {
            let launch = try place.launch(number)
            let process = try Platform.startWallet(place, arguments: launch.arguments)
            started = process
            await process.client.start()
            let wallet = Wallet(host: process.client)
            let status = try await wallet.status()
            guard turn == generation else { return await process.stop() }
            self.process = process
            self.wallet = wallet
            profile = launch.profile
            current = number
            hasProfile = status.profile != "none"
            wallets = try? place.wallets()
            listen(process.client, turn)
            updates.begin(place, profile: status.connection?.profile ?? 0)
            if (try? Place.passwordMark(.pending, profile: profile)) == true { loginNote = Self.passwordUnsure }
            phase = .locked
        } catch {
            // one that started and did not answer would keep the profile taken
            await started?.stop()
            guard turn == generation else { return }
            phase = .broken(L("The wallet did not start:") + " " + Say.error(error))
        }
    }

    /// What the wallet says by itself, and the end of its process.
    private func listen(_ client: HostClient, _ turn: Int) {
        notes = Task { [weak self] in
            for await note in client.notes { self?.session?.heard(note) }
            guard !Task.isCancelled else { return }
            await self?.lost(turn)
        }
    }

    /// The process ended without being asked to. Nothing is repeated: a call
    /// that was under way has ended with "not running", its result unknown.
    private func lost(_ turn: Int) async {
        guard turn == generation, process != nil else { return }
        let wasOpen = session != nil
        close()
        await run(current)
        if wasOpen { loginError = L("The wallet process stopped. Unlock again and check the payments before repeating anything.") }
    }

    /// Before the program ends: the wallet locks its profile and exits.
    func stop() async {
        generation += 1
        close()
        dropBackup()
        notes?.cancel()
        wallet = nil
        if let process {
            self.process = nil
            await process.stop()
        }
    }

    func retry() async {
        phase = .starting
        if place == nil { await start() } else { await run(current) }
    }

    // ----- which wallet

    func choose(_ number: UInt64) async {
        guard phase == .locked, !busy, number != current, let place else { return }
        loginError = ""
        loginNote = ""
        guardRefused = false
        do {
            wallets = try place.choose(number)
            await run(number)
        } catch {
            loginError = L("Could not switch to this wallet.")
        }
    }

    func rename(_ number: UInt64, _ name: String) {
        guard let place else { return }
        do { wallets = try place.name(number, name) } catch { session?.note = L("The name could not be saved.") }
    }

    func title(_ slot: Place.Slot) -> String { slot.name ?? L("Wallet No. {}", String(slot.number)) }

    var currentTitle: String {
        wallets?.list.first(where: { $0.number == current }).map { title($0) } ?? L("Wallet No. {}", String(current))
    }

    // ----- opening and closing

    static var passwordUnsure: String { L("Password change unconfirmed. Try the new password first, then the previous one.") }

    /// Takes the password over and wipes it.
    func unlock(_ password: SecretBytes, newGuard: Bool = false) async {
        guard phase == .locked, !busy, let wallet, let place else { return password.wipe() }
        busy = true
        loginError = ""
        guardRefused = false
        isUnlocking = true
        openingCancelled = false
        attempt += 1
        let mine = attempt
        let turn = generation
        defer {
            if mine == attempt {
                isUnlocking = false
                // a new wallet process that is starting meanwhile clears this itself
                if turn == generation { busy = false }
            }
        }
        do {
            let opened = try await wallet.unlock(password: password, newGuard: newGuard)
            if openingCancelled {
                password.wipe()
                do { try await wallet.lock() } catch { await run(current) }
                return
            }
            isUnlocking = false
            switch opened {
            case .backup(let words):
                backup = Backup(words: words, password: password)
                phase = .create
                return
            case .open(let status):
                password.wipe()
                _ = try? Place.passwordMark(.clear, profile: profile)
                loginNote = ""
                let session = Session(wallet: wallet, place: place, profile: profile, status: status, updates: updates, isNew: made.contains(profile))
                self.session = session
                phase = .opening
                if await session.open() {
                    if self.session === session { phase = .open }
                } else if self.session === session {
                    await lock()
                    loginError = L("The wallet did not answer. Try again.")
                }
            }
        } catch {
            password.wipe()
            let lost = error as? HostError
            // It may be open now in a process this window knows nothing of, and
            // would answer "already open" for ever: a new one asks again.
            if lost == HostError.timeout || lost?.name == "already_unlocked" {
                await run(current)
                if !openingCancelled { loginError = L("The wallet did not answer. Try again.") }
                return
            }
            if openingCancelled { return }
            if case .refused(let name, _, _)? = error as? HostError, name == "guard" { guardRefused = true }
            loginError = Say.error(error)
        }
    }

    /// The owner does not want to wait. An unlocking under way is let finish
    /// and the wallet locked right after it: it is never cut off halfway.
    func cancelOpening() async {
        if phase == .opening { return await lock() }
        if isUnlocking { openingCancelled = true }
    }

    /// Closes the wallet. Everything it showed goes at once; the wallet
    /// process says when it is locked, and one that does not is ended.
    func lock() async {
        guard session != nil else { return }
        attempt += 1
        isUnlocking = false
        busy = false
        close()
        phase = .locked
        guard let wallet else { return }
        busy = true
        do {
            try await wallet.lock()
            busy = false
        } catch {
            await run(current)
        }
    }

    // ----- a phone puts the window away

    /// The wallet did not say that this window is shut out: the next look at
    /// the screen starts it anew.
    @ObservationIgnored private var mustRestart = false
    /// Counts what `leaveScreen` saw: a page empties its fields then.
    private(set) var departures = 0

    /// The window left the screen. What it showed goes at once, and the
    /// password is asked again; the wallet itself keeps what was agreed to
    /// (`host.window.suspend`, as on Android). What was copied stays: it is
    /// copied for another program. Gives the part that waits for the wallet.
    func leaveScreen() -> Task<Void, Never>? {
        departures += 1
        switch phase {
        case .starting, .broken: return nil
        case .create, .restore:
            // words and passwords typed or shown; a wallet already made shows
            // its words again with its password
            dropBackup()
            phase = .locked
            return nil
        case .locked:
            // an unlocking under way is let finish, and locked right after it
            if isUnlocking { openingCancelled = true }
            return nil
        case .opening, .open:
            attempt += 1
            isUnlocking = false
            close(keepingCopied: true)
            phase = .locked
            guard let wallet else { return nil }
            busy = true
            let turn = generation
            return Task {
                do { try await wallet.leaveScreen() } catch { if turn == generation { mustRestart = true } }
                if turn == generation { busy = false }
            }
        }
    }

    func returnToScreen() async {
        guard mustRestart else { return }
        mustRestart = false
        await run(current)
    }

    /// Ends the wallet process and starts it anew; the password is asked again.
    func restart() async {
        close()
        phase = .locked
        await run(current)
    }

    /// The other wallets of this computer that can be opened.
    var others: [Place.Slot]? { wallets?.list.filter { $0.number != current && $0.network != nil } }

    /// Locks this wallet and opens another with its password. When that fails
    /// the page of the other wallet stays, with the reason; this one is locked.
    func switchTo(_ number: UInt64, password: SecretBytes) async {
        await lock()
        guard phase == .locked, !busy else { return password.wipe() }
        await choose(number)
        guard phase == .locked, current == number else { return password.wipe() }
        await unlock(password)
    }

    // ----- wallets that are not in the list yet

    func archived() -> [Place.Archived] { (try? place?.archived()) ?? [] }

    /// What came of it, in words.
    func bringBack(_ wallets: [Place.Archived]) async -> String {
        guard phase == .locked, !busy, let place else { return "" }
        // The process holds the present place, which may be the empty one a
        // wallet comes back to: it ends first and is started on what is there.
        busy = true
        await stop()
        let moved = Result { try place.bringBack(wallets) }
        await run(current)
        do {
            let done = try moved.get()
            return done.failed == 0 ? L("Wallets brought back: {}.", String(done.brought))
                : L("Wallets brought back: {}. Not brought back: {} (no free place, or the folder is in use).", String(done.brought), String(done.failed))
        } catch { return Say.error(error) }
    }

    /// Looking through folders can take a while: off the window's thread.
    func search() async throws -> [Place.Found] {
        // without the folder chosen earlier the search starts from the usual one
        guard let place = try place ?? (choiceGone ? Platform.findPlace(usual: true) : nil) else { return [] }
        return try await Task.detached { try place.search() }.value
    }

    /// The wallet process ends first: it holds the folder it runs in. Then the
    /// place is found anew, by the choice that was just remembered.
    func take(_ found: Place.Found) async -> String {
        guard phase == .locked || choiceGone, !busy, let place = place ?? (try? Platform.findPlace(usual: true)) else { return "" }
        busy = true
        await stop()
        var why = ""
        do { try await Task.detached { try place.take(found) }.value } catch let error as RuleError where error.code == "other_copy" {
            why = L("Close other copies of GrinSight and try again.")
        } catch { why = L("Could not open this profile. Search again.") }
        self.place = nil
        busy = false
        phase = .starting
        await start()
        if !why.isEmpty {
            loginError = why
            if choiceGone { phase = .broken(why) }
        }
        return why
    }

    private func close(keepingCopied: Bool = false) {
        session?.end()
        session = nil
        if !keepingCopied { Platform.clearCopied() }
    }

    /// The owner deleted the open wallet: only the empty place is left.
    func deleted() async {
        close()
        rename(current, "")
        await run(current)
    }

    // ----- a new wallet

    func startCreate() { begin(.create) }
    func startRestore() { begin(.restore) }

    private func begin(_ next: Phase) {
        guard phase == .locked, !hasProfile else { return }
        loginError = Platform.refusesNewWallet ?? ""
        if loginError.isEmpty { phase = next }
    }

    /// The next free place, for one more wallet.
    func addWallet() async {
        guard let free = wallets?.free else { return }
        await choose(free)
    }

    func back() {
        guard !busy else { return }
        dropBackup()
        phase = .locked
    }

    func create(password: SecretBytes, network: Network, words: Int, allowShort: Bool) async throws {
        guard phase == .create, let wallet else { throw HostError.gone }
        busy = true
        defer { busy = false }
        let list = try await wallet.create(password: password, network: network, words: words, allowShort: allowShort)
        hasProfile = true
        made.insert(profile)
        // the window left the screen meanwhile: the password shows the words again
        guard phase == .create else { return password.wipe() }
        backup = Backup(words: list, password: password)
    }

    /// Three words typed back. The wallet itself holds them against its own.
    func confirmBackup(_ typed: [String]) async throws {
        guard let backup, let wallet else { throw HostError.gone }
        if let wrong = backup.firstWrong(typed) { throw BackupError.word(wrong) }
        busy = true
        defer { busy = false }
        let numbered = backup.numbered(typed)
        defer { numbered.wipe() }
        try await wallet.completeBackup(password: backup.password, numbered: numbered)
        dropBackup()
        wallets = try? place?.wallets()
        loginNote = L("Wallet created. Unlock it with the password.")
        phase = .locked
    }

    func restore(words: SecretBytes, password: SecretBytes, network: Network, allowShort: Bool, copy: Wallet.TransferFile?) async throws {
        guard phase == .restore, let wallet else { throw HostError.gone }
        busy = true
        defer { busy = false }
        let done = try await wallet.restore(words: words, password: password, network: network, allowShort: allowShort, copy: copy)
        hasProfile = true
        wallets = try? place?.wallets()
        if copy != nil, let contacts = done["contacts"].uint, let messages = done["messages"].uint, let payments = done["payments"].uint, let groups = done["groups"].uint {
            loginNote = L("Wallet restored. From the copy: contacts {} · messages {} · payments {} · groups {}. Unlock it with the password.",
                          String(contacts), String(messages), String(payments), String(groups))
        } else {
            loginNote = L("Wallet restored. Unlock it with the password — it then finds its money in the chain.")
        }
        phase = .locked
    }

    private func dropBackup() {
        backup?.password.wipe()
        backup = nil
    }

    // ----- settings shared with the other window

    func use(_ language: Language) {
        Words.use(language)
        self.language = language
    }

    func save(tint: Tint) {
        self.tint = tint
        do {
            guard let place else { return }
            let saved = try place.settings(["tint": tint.rawValue])
            session?.took(settings: saved)
        } catch { session?.note = Say.error(error) }
    }

    func save(language: Language) {
        use(language)
        do {
            guard let place else { return }
            var changes: [String: String?] = ["lang": language.rawValue]
            // a new wallet starts with the present window: nothing changed for its owner
            if !hasProfile, try place.settings()["view"] == nil { changes["view"] = "simple" }
            _ = try place.settings(changes)
        } catch { loginError = Say.error(error) }
    }
}

enum BackupError: Error, Equatable {
    /// This word, by its number on the paper, does not match.
    case word(Int)
}

/// The words of a wallet just made, until three of them are typed back.
struct Backup {
    let words: [String]
    let password: SecretBytes
    /// The numbers asked for, from one, in order.
    let asked: [Int]

    init(words: [String], password: SecretBytes) {
        self.words = words
        self.password = password
        asked = Array(Array(1...max(words.count, 3)).shuffled().prefix(3)).sorted()
    }

    private static func plain(_ word: String) -> String { word.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() }

    func firstWrong(_ typed: [String]) -> Int? {
        for (index, number) in asked.enumerated() {
            guard typed.indices.contains(index), words.indices.contains(number - 1), Self.plain(typed[index]) == words[number - 1] else { return number }
        }
        return nil
    }

    func numbered(_ typed: [String]) -> SecretBytes {
        SecretBytes(zip(asked, typed).map { "\($0) \(Self.plain($1))" }.joined(separator: " "))
    }
}
