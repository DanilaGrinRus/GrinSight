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


    @ObservationIgnored private var place: Place?
    @ObservationIgnored private var process: HostProcess?
    @ObservationIgnored private var wallet: Wallet?
    @ObservationIgnored private var profile = ""
    @ObservationIgnored private var notes: Task<Void, Never>?
    @ObservationIgnored private var tellsOfNews = false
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

    /// The folder with the wallet's programs, inside the bundle.
    static var programs: URL {
        let program = Bundle.main.executableURL ?? URL(fileURLWithPath: ProcessInfo.processInfo.arguments.first ?? "/")
        return program.resolvingSymlinksInPath().deletingLastPathComponent().appendingPathComponent("bin", isDirectory: true)
    }

    func start() async {
        guard phase == .starting else { return }
        choiceGone = false
        do {
            let programs = Self.programs
            // an old folder can be moved to its present name here: off the window's thread
            let place = try await Task.detached { try Place.open(programs: programs) }.value
            self.place = place
            let saved = (try? place.settings()) ?? [:]
            if let language = saved["lang"].flatMap(Language.init(rawValue:)) { use(language) }
            tint = Tint(saved: saved)
            loginNote = notice(place.notice)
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
            let process = try HostProcess(program: place.host, arguments: launch.arguments)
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
            for await note in client.notes {
                // a locked window has no session: the word of the last one stays
                if let session = self?.session { self?.tellsOfNews = session.systemNotices && !session.muted }
                if self?.tellsOfNews == true { SystemNotices.hear(note) }
                self?.session?.heard(note)
            }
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
        // it was said of the wallet that was to be opened, not of this one
        withoutTor = false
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
            password.wipe()
            _ = try? Place.passwordMark(.clear, profile: profile)
            loginNote = ""
            let session = Session(wallet: wallet, place: place, profile: profile, status: opened, updates: updates, isNew: made.contains(profile))
            // said on the first page, before there was a wallet to ask about it
            session.wantsNoTor = withoutTor
            withoutTor = false
            self.session = session
            phase = .opening
            if await session.open() {
                if self.session === session { phase = .open }
            } else if self.session === session {
                await lock()
                loginError = L("The wallet did not answer. Try again.")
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
    /// `unused`: nobody used the window for so many minutes. The wallet goes
    /// on working behind the page of the password.
    func lock(unused: Int? = nil) async {
        guard session != nil else { return }
        attempt += 1
        isUnlocking = false
        busy = false
        let locksMoney = session?.locksMoney == true
        moneyOwed = false
        close()
        phase = .locked
        guard let wallet else { return }
        busy = true
        do {
            if let unused {
                if try await wallet.lockUnused() {
                    moneyOwed = locksMoney
                    await lockOwedMoney()
                    loginNote = L("The window was not used for {} min and is locked. The wallet goes on working.", String(unused))
                }
            } else {
                try await wallet.lock()
            }
            busy = false
        } catch {
            await run(current)
        }
    }

    /// The window is locked and its money should be, but a payment is under way.
    private(set) var moneyOwed = false

    /// Tried again until it works; the wallet's process takes this call behind
    /// a locked window as well.
    func lockOwedMoney() async {
        guard moneyOwed, let wallet else { return }
        do {
            try await wallet.lockMoney()
            moneyOwed = false
        } catch HostError.refused(name: "refused", _, _) {
            // under way still
        } catch HostError.timeout {
        } catch { moneyOwed = false }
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
        let programs = Self.programs
        guard let place = try place ?? (choiceGone ? Place.open(programs: programs, usual: true) : nil) else { return [] }
        return try await Task.detached { try place.search() }.value
    }

    /// The wallet process ends first: it holds the folder it runs in. Then the
    /// place is found anew, by the choice that was just remembered.
    func take(_ found: Place.Found) async -> String {
        let programs = Self.programs
        guard phase == .locked || choiceGone, !busy, let place = place ?? (try? Place.open(programs: programs, usual: true)) else { return "" }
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

    private func close() {
        session?.end()
        session = nil
        updates.leave()
        Platform.clearCopied()
    }

    /// The owner deleted the open wallet: only the empty place is left.
    func deleted() async {
        close()
        rename(current, "")
        await run(current)
    }

    // ----- a new wallet

    /// The first wallet is to work without Tor: it is not asked how to connect.
    var withoutTor = false

    func startCreate() { if phase == .locked, !hasProfile { loginError = ""; phase = .create } }
    func startRestore() { if phase == .locked, !hasProfile { loginError = ""; phase = .restore } }

    /// The next free place, for one more wallet.
    func addWallet() async {
        guard let free = wallets?.free else { return }
        await choose(free)
    }

    func back() {
        guard !busy else { return }
        phase = .locked
    }

    /// Makes a wallet and opens it. Takes the password over on success.
    func create(password: SecretBytes, network: Network, words: Int, allowShort: Bool) async throws {
        guard phase == .create, let wallet else { throw HostError.gone }
        busy = true
        do { try await wallet.create(password: password, network: network, words: words, allowShort: allowShort) } catch {
            busy = false
            throw error
        }
        busy = false
        hasProfile = true
        made.insert(profile)
        wallets = try? place?.wallets()
        phase = .locked
        // unlocking wipes its own
        let again = password.withBytes { SecretBytes(copying: $0) }
        await unlock(password)
        if phase == .open, let session { session.askAboutWords(password: again) } else { again.wipe() }
    }

    func restore(words: SecretBytes, password: SecretBytes, network: Network, allowShort: Bool, copy: Wallet.TransferFile?) async throws {
        guard phase == .restore, let wallet else { throw HostError.gone }
        busy = true
        defer { busy = false }
        let done = try await wallet.restore(words: words, password: password, network: network, allowShort: allowShort, copy: copy)
        hasProfile = true
        made.insert(profile)
        wallets = try? place?.wallets()
        if copy != nil, let contacts = done["contacts"].uint, let messages = done["messages"].uint, let payments = done["payments"].uint, let groups = done["groups"].uint {
            loginNote = L("Wallet restored. From the copy: contacts {} · messages {} · payments {} · groups {}. Unlock it with the password.",
                          String(contacts), String(messages), String(payments), String(groups))
            if let unsent = done["unsent"].uint, unsent > 0 {
                loginNote += " " + L("Messages that had not been sent: {}. They are kept and will not be sent.", String(unsent))
            }
            if let open = done["unfinished"].uint, open > 0 {
                loginNote += " " + L("Payments that were not finished then: {}. They are not in the copy: check them with the other side before paying again.", String(open))
            }
        } else {
            loginNote = L("Wallet restored. Unlock it with the password — it then finds its money in the chain.")
        }
        phase = .locked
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
            _ = try place.settings(["lang": language.rawValue])
        } catch { loginError = Say.error(error) }
    }
}
