import GrinSightKit
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// A list; what was chosen in it comes over it and goes away with "back".
struct ListAndDetail<Side: View, Detail: View>: View {
    @Binding var isOpen: Bool
    @ViewBuilder let list: Side
    @ViewBuilder let detail: Detail

    var body: some View {
        list.navigationDestination(isPresented: $isOpen) {
            detail.background(Backdrop()).navigationBarTitleDisplayMode(.inline)
        }
    }
}

/// What only the system of this device can do: the clipboard, the windows for
/// files, the words hidden from a recording.
@MainActor
enum Platform {
    private static var copied: Int?

    /// What is not on every system the window is for.
    static let isPhone = true
    /// The exchange is not built into the program for a phone.
    static let hasExchange = false
    /// The App Store brings a new version, not the wallet.
    static let hasUpdates = false
    /// The ways to Tor this program can go: no bridge program is inside it.
    static let ways: [TorWay] = [.tor, .own]

    static var version: String {
        let info = Bundle.main.infoDictionary
        return info?["GrinSightRelease"] as? String ?? info?["CFBundleShortVersionString"] as? String ?? "—"
    }

    // ----- the wallet of this phone (ADR-074)

    /// Said where a wallet is made and where a copy is saved.
    static var backupNote: String? { L("A backup of the iPhone does not keep the wallet. Write down the words and save a copy.") }

    /// Why no new wallet is made here now: the system did not take the mark
    /// that keeps its folder out of backups.
    static var refusesNewWallet: String? {
        if let folder = try? folder(), BackupExclusion.mark(folder) { return nil }
        return L("The iPhone did not agree to leave the wallet's folder out of its backups, so no new wallet is made. Restart the phone and try again.")
    }

    /// Said about a wallet that is here already.
    static var startNote: String? {
        if let folder = try? folder(), BackupExclusion.mark(folder) { return nil }
        return L("The iPhone did not agree to leave the wallet's folder out of its backups: a copy of the wallet can get into them.")
    }

    nonisolated private static func folder() throws -> URL {
        let support = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        let folder = support.appendingPathComponent("GrinSight", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return folder
    }

    /// Where the wallets are. There is one place, and nothing is looked for.
    nonisolated static func findPlace(usual: Bool = false) throws -> Place {
        HostProcess.prepare()
        return try Place.container(folder())
    }

    /// The key of the device goes to the wallet before any question. Without
    /// it no wallet is started, and a refusal never makes a new key.
    static func startWallet(_ place: Place, arguments: [String]) throws -> HostProcess {
        let hasWallets = try !place.wallets().list.isEmpty
        let key = try DeviceKey.load(from: KeychainVault(), hasWallets: hasWallets)
        return try HostProcess(arguments: arguments, key: key)
    }

    // ----- the clipboard

    /// On this phone only, and for five minutes: the system takes it away by
    /// itself, also when the program is closed. Secrets never come here.
    static func copy(_ text: String) {
        let board = UIPasteboard.general
        board.setItems([[UTType.utf8PlainText.identifier: text]], options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(300)])
        copied = board.changeCount
    }

    /// Takes away what this window copied, unless something else is there now.
    static func clearCopied() {
        if let copied, UIPasteboard.general.changeCount == copied { UIPasteboard.general.items = [] }
        copied = nil
    }

    /// The system asks the owner whether the text may be taken.
    static func pasted() -> String? { UIPasteboard.general.string }

    /// Shows a page in the browser of the system. Only after a press.
    static func open(_ page: URL) { UIApplication.shared.open(page) }

    /// The owner looks at the window: nothing has to call for them.
    static var isInFront: Bool { UIApplication.shared.applicationState == .active }

    /// Runs what opens a window of its own once the one before it has gone.
    static func afterSheet(_ wasOpen: Bool, _ action: @escaping @MainActor () -> Void) {
        guard wasOpen else { return action() }
        Task {
            try? await Task.sleep(for: .milliseconds(600))
            action()
        }
    }

    // ----- files

    /// Copies that pass through the program on their way in or out.
    nonisolated private static var passing: URL { FileManager.default.temporaryDirectory.appendingPathComponent("passing", isDirectory: true) }

    /// What an earlier run could not take away.
    static func forgetTemporaryFiles() { try? FileManager.default.removeItem(at: passing) }

    private static func newFolder() throws -> URL {
        let folder = passing.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700, .protectionKey: FileProtectionType.complete])
        return folder
    }

    /// The files come as copies of our own: what the owner chose is not
    /// touched. `wholeSet`: all files of a set are chosen at once.
    static func chooseFile(ending: String, wholeSet: Bool = false) async -> String? {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.data], asCopy: true)
        picker.allowsMultipleSelection = wholeSet
        let chosen = await FilePicker().show(picker)
        guard !chosen.isEmpty, let folder = try? newFolder() else { return nil }
        var paths: [String] = []
        for file in chosen {
            let own = folder.appendingPathComponent(file.lastPathComponent)
            guard (try? FileManager.default.moveItem(at: file, to: own)) != nil else { return nil }
            paths.append(own.path)
        }
        return paths.first { ($0 as NSString).pathExtension.lowercased() == ending } ?? paths.first
    }

    /// Files are saved one by one here.
    static func chooseFolder() async -> String? { nil }

    /// A phone does not install a package of its own: nothing is downloaded.
    static let downloads: String? = nil
    static func reveal(_ file: String) {}

    /// The folders of the program are not shown on a phone.
    static func open(folder: String, inside profile: String) -> Bool { false }

    /// Where the wallet writes a new file. `deliver` asks the owner for its place.
    static func chooseDestination(name: String) async -> String? { (try? newFolder())?.appendingPathComponent(name).path }

    enum Delivery { case there(String), handedOver, cancelled }

    /// Hands a file over to the place the owner chooses, and takes our copy away.
    static func deliver(_ path: String) async -> Delivery {
        let file = URL(fileURLWithPath: path)
        defer { try? FileManager.default.removeItem(at: file.deletingLastPathComponent()) }
        let saved = await FilePicker().show(UIDocumentPickerViewController(forExporting: [file], asCopy: true))
        return saved.isEmpty ? .cancelled : .handedOver
    }

    /// Saves public text; gives the words of a failure.
    static func save(_ data: Data, name: String) async -> String? {
        guard let path = await chooseDestination(name: name) else { return L("The file could not be written") }
        do { try data.write(to: URL(fileURLWithPath: path), options: [.atomic, .completeFileProtection]) } catch { return L("The file could not be written") }
        _ = await deliver(path)
        return nil
    }

    /// A text file the owner chose, no longer than any text the wallet reads.
    static func readText() async -> String? {
        if case .text(let text) = await readText(most: 128 * 1024) { return text }
        return nil
    }

    enum FileText { case text(String), cancelled, unreadable }

    /// A longer file is not cut: it is not read.
    static func readText(most: Int) async -> FileText {
        guard let path = await chooseFile(ending: "txt") else { return .cancelled }
        let file = URL(fileURLWithPath: path)
        defer { try? FileManager.default.removeItem(at: file.deletingLastPathComponent()) }
        guard let handle = try? FileHandle(forReadingFrom: file) else { return .unreadable }
        defer { try? handle.close() }
        guard let data = try? handle.read(upToCount: most + 1), data.count <= most, let text = String(data: data, encoding: .utf8) else { return .unreadable }
        return .text(text)
    }

    /// The controller that shows nothing over itself, to present from.
    fileprivate static var top: UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let window = scenes.flatMap(\.windows).first { $0.isKeyWindow }
        var top = window?.rootViewController
        while let next = top?.presentedViewController, !next.isBeingDismissed { top = next }
        return top
    }
}

/// One window of the system for files. Its answer comes once: the chosen
/// files, or none.
@MainActor
private final class FilePicker: NSObject, UIDocumentPickerDelegate {
    private var waiting: CheckedContinuation<[URL], Never>?

    func show(_ picker: UIDocumentPickerViewController) async -> [URL] {
        guard let top = Platform.top else { return [] }
        picker.delegate = self
        // closed by its own buttons only: a swipe would leave no answer
        picker.isModalInPresentation = true
        return await withCheckedContinuation { continuation in
            waiting = continuation
            top.present(picker, animated: true)
        }
    }

    private func finish(_ files: [URL]) {
        waiting?.resume(returning: files)
        waiting = nil
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { finish(urls) }
    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { finish([]) }
}

/// Words and passwords are not drawn while the screen is recorded or shown on
/// another one. A screenshot cannot be kept from the owner of the phone.
private struct HiddenFromRecording: ViewModifier {
    @Environment(\.isSceneCaptured) private var isCaptured

    func body(content: Content) -> some View {
        content
            .opacity(isCaptured ? 0 : 1)
            .accessibilityHidden(isCaptured)
            .overlay {
                if isCaptured { Label(L("Hidden while the screen is recorded or shared."), systemImage: "eye.slash").font(.callout).foregroundStyle(Paint.warn) }
            }
    }
}

extension View {
    func privateScreen() -> some View { modifier(HiddenFromRecording()) }

    /// A field for an address, a link or words of a wallet: nothing corrects
    /// it, and nothing begins it with a capital letter.
    func plainField() -> some View { autocorrectionDisabled().textInputAutocapitalization(.never) }
    func amountField() -> some View { keyboardType(.decimalPad) }

    /// The password of a wallet is not offered to the keeper of passwords: the
    /// kind "one-time code" is the only one the system never asks to save.
    func secretField() -> some View { plainField().textContentType(.oneTimeCode) }

    func panelSize() -> some View { scrollDismissesKeyboard(.interactively).presentationDragIndicator(.visible) }
    func groupSize() -> some View { scrollDismissesKeyboard(.interactively) }
    func contactsSize() -> some View { frame(maxWidth: .infinity) }

    /// A list that is the page itself, and one line of it.
    func pageList() -> some View { listStyle(.plain).scrollContentBackground(.hidden) }
    func pageRow() -> some View { listRowBackground(Color.clear) }

    /// A line of a list that shows what is chosen by a press.
    func choice<Value: Hashable>(_ value: Value, _ chosen: Binding<Value?>) -> some View {
        Button { chosen.wrappedValue = value } label: { frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .tag(value)
    }
}
