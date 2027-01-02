import AppKit
import SwiftUI
import UniformTypeIdentifiers

typealias SideBySide = HSplitView

/// What only the system of this device can do: the clipboard, the windows for
/// files, a window closed to recording.
@MainActor
enum Platform {
    private static var copied: Int?

    /// The sign of the program, from its own file. The system's picture of it is
    /// asked from another process, and the first page stood still until the answer.
    static let mark: Image = Bundle.main.url(forResource: "GrinSight", withExtension: "icns")
        .flatMap { NSImage(contentsOf: $0) }.map { Image(nsImage: $0) } ?? Image(systemName: "hexagon")

    /// The bear of the network center.
    static let hood: Image = Bundle.main.url(forResource: "bear-hood", withExtension: "png")
        .flatMap { NSImage(contentsOf: $0) }.map { Image(nsImage: $0) } ?? Image(systemName: "network")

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

    static func chooseFile(ending: String) async -> String? {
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
