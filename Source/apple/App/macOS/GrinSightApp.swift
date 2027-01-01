import AppKit
import SwiftUI

@main
struct GrinSightApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    init() {
        // the self-check of a package: the window's library and words load,
        // no profile is read and nothing is started
        if ProcessInfo.processInfo.arguments.dropFirst().elementsEqual(["--check-install"]) { exit(SelfCheck.run()) }
    }

    var body: some Scene {
        Window("GrinSight", id: "main") {
            RootView()
                .environment(delegate.model)
                .frame(minWidth: 760, minHeight: 520)
        }
        .defaultSize(width: 1040, height: 720)
        .commands { WalletCommands(model: delegate.model) }
    }
}

struct WalletCommands: Commands {
    let model: AppModel

    /// One window over the page at a time: what is typed in it is not taken
    /// away by a shortcut.
    private var isBusy: Bool { model.phase != .open || model.session?.sheet != nil }

    var body: some Commands {
        CommandGroup(replacing: .help) {
            Button(L("Help")) { model.session?.sheet = .help }.disabled(isBusy)
        }
        CommandGroup(replacing: .newItem) {
            Button(L("Send")) { model.session?.sheet = .send(Session.SendStart()) }
                .keyboardShortcut("n")
                .disabled(isBusy)
            Button(L("Receive")) { model.session?.sheet = .receive }
                .keyboardShortcut("r")
                .disabled(isBusy)
            Button(L("Paste a text")) { Task { await model.session?.openCopied() } }
                .keyboardShortcut("v", modifiers: [.command, .shift])
                .disabled(isBusy)
            Button(L("Find or do")) { model.session?.sheet = .commands }
                .keyboardShortcut("f")
                .disabled(isBusy)
            Divider()
            Button(model.concealed ? L("Show balance") : L("Hide balance")) { model.concealed.toggle() }
                .keyboardShortcut("b", modifiers: [.command, .shift])
                .disabled(model.phase != .open)
            Button(L("Lock the wallet")) { Task { await model.lock() } }
                .keyboardShortcut("l")
                .disabled(model.phase != .open)
        }
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    let model = AppModel()
    private var stopping = false
    private lazy var idleLock = IdleLock(model: model)

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSWindow.allowsAutomaticWindowTabbing = false
        idleLock.start()
        #if DEBUG
        Shots.begin(model)
        #endif
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    /// The wallet locks its profile before the window's process ends; a wallet
    /// that does not end in time is ended (`HostProcess.stop`).
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if stopping { return .terminateLater }
        stopping = true
        Task {
            await model.stop()
            sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}

@MainActor
enum SelfCheck {
    /// 0 when the rules answer and the words of every language are there.
    static func run() -> Int32 {
        guard SelfCheckRules.answer() else {
            FileHandle.standardError.write(Data("GrinSight: the rules do not answer\n".utf8))
            return 1
        }
        for language in Language.allCases where language != .en {
            Words.use(language)
            if Words.say("Send") == "Send" {
                FileHandle.standardError.write(Data("GrinSight: no words for \(language.rawValue)\n".utf8))
                return 1
            }
        }
        return 0
    }
}
