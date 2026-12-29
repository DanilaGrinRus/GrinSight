import AppKit
import GrinSightKit
import SwiftUI
import UniformTypeIdentifiers

/// A row of buttons, and the empty place in it that takes what is left. On a
/// phone such a row goes on in the next line.
typealias Row = HStack
typealias Gap = Spacer

/// A list, and beside it what was chosen in it. On a phone the second one
/// comes over the list, which is what `isOpen` is for.
struct ListAndDetail<Side: View, Detail: View>: View {
    @Binding var isOpen: Bool
    @ViewBuilder let list: Side
    @ViewBuilder let detail: Detail

    var body: some View {
        HSplitView {
            list
            detail
        }
    }
}

/// What only the system of this device can do: the clipboard, the windows for
/// files, a window closed to recording.
@MainActor
enum Platform {
    private static var copied: Int?

    /// What is not on every system the window is for.
    static let isPhone = false
    static let hasExchange = true
    static let hasUpdates = true
    /// The ways to Tor this program can go.
    static let ways: [TorWay] = TorWay.allCases
    /// Said where a wallet is made and where a copy is saved.
    static let backupNote: String? = nil
    /// Why no new wallet is made here now.
    static let refusesNewWallet: String? = nil
    /// Said on the first page about this device.
    static let startNote: String? = nil

    /// The folder with the wallet's programs, inside the bundle.
    nonisolated private static var programs: URL {
        let program = Bundle.main.executableURL ?? URL(fileURLWithPath: ProcessInfo.processInfo.arguments.first ?? "/")
        return program.resolvingSymlinksInPath().deletingLastPathComponent().appendingPathComponent("bin", isDirectory: true)
    }

    /// Where the wallets are. Off the window's thread: an old folder can be
    /// moved to its present name here.
    nonisolated static func findPlace(usual: Bool = false) throws -> Place { try Place.open(programs: programs, usual: usual) }

    static func startWallet(_ place: Place, arguments: [String]) throws -> HostProcess { try HostProcess(program: place.host, arguments: arguments) }

    /// Runs what opens a window of its own once the one before it is closed.
    static func afterSheet(_ wasOpen: Bool, _ action: @escaping @MainActor () -> Void) { action() }

    static var version: String {
        let info = Bundle.main.infoDictionary
        return info?["GrinSightRelease"] as? String ?? info?["CFBundleShortVersionString"] as? String ?? "—"
    }

    /// On this computer only, and for five minutes. Secrets never come here.
    static func copy(_ text: String) {
        let board = NSPasteboard.general
        board.prepareForNewContents(with: .currentHostOnly)
        board.setString(text, forType: .string)
        let mine = board.changeCount
        copied = mine
        Task {
            try? await Task.sleep(for: .seconds(300))
            if copied == mine { clearCopied() }
        }
    }

    /// Takes away what this window copied, unless something else is there now.
    static func clearCopied() {
        if let copied, NSPasteboard.general.changeCount == copied { NSPasteboard.general.clearContents() }
        copied = nil
    }

    /// Shows a page in the browser of the system. Only after a press.
    static func open(_ page: URL) { NSWorkspace.shared.open(page) }

    /// Selects a file in the Finder. It is not opened.
    static func reveal(_ file: String) { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: file)]) }

    static var downloads: String? { FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first?.path }

    /// The owner looks at the window: nothing has to call for them.
    static var isInFront: Bool { NSApplication.shared.isActive }

    static func pasted() -> String? { NSPasteboard.general.string(forType: .string) }

    private static func kind(_ ending: String) -> UTType { UTType(filenameExtension: ending) ?? .data }

    /// `wholeSet`: the files of one set lie together, and one of them is enough.
    static func chooseFile(ending: String, wholeSet: Bool = false) async -> String? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [kind(ending)]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        return await panel.begin() == .OK ? panel.url?.path : nil
    }

    static func chooseFolder() async -> String? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        return await panel.begin() == .OK ? panel.url?.path : nil
    }

    /// Shows a folder of the wallet in the Finder; nothing outside its profile.
    static func open(folder: String, inside profile: String) -> Bool {
        let folder = URL(fileURLWithPath: folder).resolvingSymlinksInPath()
        let profile = URL(fileURLWithPath: profile).resolvingSymlinksInPath()
        guard folder.path.hasPrefix(profile.path + "/"), folder.pathComponents.contains("retired-points-v1") else { return false }
        return NSWorkspace.shared.open(folder)
    }

    /// Where a new file goes. The wallet writes it itself and never over
    /// another file: one that is there is refused by it.
    static func chooseDestination(name: String) async -> String? {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = name
        panel.allowedContentTypes = [kind((name as NSString).pathExtension)]
        panel.canCreateDirectories = true
        return await panel.begin() == .OK ? panel.url?.path : nil
    }

    enum Delivery { case there(String), handedOver, cancelled }

    /// The wallet wrote its file where the owner said: nothing is left to do.
    static func deliver(_ path: String) async -> Delivery { .there(path) }

    /// Saves public text; gives the words of a failure.
    static func save(_ data: Data, name: String) async -> String? {
        guard let path = await chooseDestination(name: name) else { return nil }
        do {
            try data.write(to: URL(fileURLWithPath: path), options: .atomic)
            return nil
        } catch { return L("The file could not be written") }
    }

    /// A text file the owner chose, no longer than any text the wallet reads.
    static func readText() async -> String? {
        if case .text(let text) = await readText(most: 128 * 1024) { return text }
        return nil
    }

    enum FileText { case text(String), cancelled, unreadable }

    /// A longer file is not cut: it is not read.
    static func readText(most: Int) async -> FileText {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        guard await panel.begin() == .OK, let url = panel.url else { return .cancelled }
        guard let handle = try? FileHandle(forReadingFrom: url) else { return .unreadable }
        defer { try? handle.close() }
        guard let data = try? handle.read(upToCount: most + 1), data.count <= most, let text = String(data: data, encoding: .utf8) else { return .unreadable }
        return .text(text)
    }
}

extension View {
    /// Closes the window to screenshots and screen recording while this is on
    /// it: the words of a wallet and the places where they are typed.
    func privateScreen() -> some View { background(PrivateWindow().accessibilityHidden(true)) }

    /// A field for an address, a link or words of a wallet: nothing corrects it.
    func plainField() -> some View { autocorrectionDisabled() }
    func amountField() -> some View { self }
    func secretField() -> some View { autocorrectionDisabled() }

    func panelSize() -> some View { frame(minWidth: 440, idealWidth: 520, minHeight: 360, idealHeight: 560) }
    func groupSize() -> some View { frame(minWidth: 460, minHeight: 520) }
    func contactsSize() -> some View { frame(minWidth: 220, idealWidth: 260, maxWidth: 340) }

    /// A list that is the page itself, and one line of it.
    func pageList() -> some View { self }
    func pageRow() -> some View { self }
    /// A line of a list that shows what is chosen by a press.
    func choice<Value: Hashable>(_ value: Value, _ chosen: Binding<Value?>) -> some View { tag(value) }
}

private struct PrivateWindow: NSViewRepresentable {
    final class Marker: NSView {
        private weak var closed: NSWindow?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if window !== closed {
                Marker.letGo(closed)
                closed = window
                Marker.hold(window)
            }
        }

        // several of these can stand in one window
        private static var holds: [ObjectIdentifier: Int] = [:]

        private static func hold(_ window: NSWindow?) {
            guard let window else { return }
            holds[ObjectIdentifier(window), default: 0] += 1
            window.sharingType = .none
        }

        private static func letGo(_ window: NSWindow?) {
            guard let window else { return }
            let left = (holds[ObjectIdentifier(window)] ?? 1) - 1
            holds[ObjectIdentifier(window)] = left > 0 ? left : nil
            if left <= 0 { window.sharingType = .readOnly }
        }
    }

    func makeNSView(context: Context) -> Marker { Marker() }
    func updateNSView(_ view: Marker, context: Context) {}
}
