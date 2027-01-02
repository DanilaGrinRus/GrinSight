#if DEBUG
import AppKit
import GrinSightKit
import SwiftUI

/// Walks through the window and takes a picture of every page, for those who
/// work on it without a Mac. It is in no release: only a debug build has it.
@MainActor
final class Shots {
    private let model: AppModel
    private let folder: URL

    static func begin(_ model: AppModel) {
        guard let folder = ProcessInfo.processInfo.environment["GRINSIGHT_SHOTS"] else { return }
        let shots = Shots(model, URL(fileURLWithPath: folder, isDirectory: true))
        Task {
            await shots.walk()
            NSApp.terminate(nil)
        }
    }

    private init(_ model: AppModel, _ folder: URL) {
        self.model = model
        self.folder = folder
    }

    private func pause(_ seconds: Int) async { try? await Task.sleep(for: .seconds(seconds)) }

    private func reached(_ phase: AppModel.Phase, within seconds: Int) async -> Bool {
        for _ in 0..<seconds * 2 {
            if model.phase == phase { return true }
            try? await Task.sleep(for: .milliseconds(500))
        }
        return false
    }

    private func say(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }

    private func shot(_ name: String) async {
        await pause(1)
        guard let main = NSApp.windows.first(where: { $0.isVisible && $0.sheetParent == nil && $0.canBecomeMain }) else { return say("no window for " + name) }
        let window = main.attachedSheet ?? main
        let file = folder.appendingPathComponent(name + ".png")
        let camera = Process()
        camera.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        camera.arguments = ["-x", "-o", "-l" + String(window.windowNumber), file.path]
        say("picture " + name)
        do { try camera.run() } catch { say("no camera: \(error)") }
        // never waited for on the thread that draws: the camera may need an answer from it
        for _ in 0..<50 where camera.isRunning { try? await Task.sleep(for: .milliseconds(200)) }
        if camera.isRunning { camera.terminate() }
        if FileManager.default.fileExists(atPath: file.path) { return }
        // the system lets nobody photograph its screen here: the view draws itself
        guard let view = window.contentView, let picture = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return say("no picture of " + name) }
        view.cacheDisplay(in: view.bounds, to: picture)
        try? picture.representation(using: .png, properties: [:])?.write(to: file)
    }

    private func size(_ width: Int, _ height: Int) async {
        NSApp.windows.first { $0.isVisible && $0.canBecomeMain }?.setContentSize(NSSize(width: width, height: height))
        await pause(1)
    }

    private func walk() async {
        say("walk begins")
        guard await reached(.locked, within: 90) else { return say("the wallet did not start") }
        say("the wallet is there")
        NSRunningApplication.current.activate(options: .activateAllWindows)
        NSApp.windows.first { $0.canBecomeMain }?.makeKeyAndOrderFront(nil)
        await size(1040, 720)
        await shot("01-first")
        model.startRestore()
        await shot("02-restore")
        model.back()
        model.startCreate()
        await shot("03-create")
        do { try await model.create(password: SecretBytes("a long password for pictures"), network: .test, words: 12, allowShort: false) } catch { return say("not made: \(error)") }
        guard await reached(.open, within: 120), let session = model.session else { return say("the wallet did not open") }
        await pause(6)
        await shot("04-words-question")
        session.sheet = nil
        await pause(6)
        for page in session.pages {
            session.page = page
            await pause(1)
            await shot("page-" + page.rawValue)
        }
        session.page = .connection
        for page in CenterPage.allCases {
            session.centerPage = page
            await pause(1)
            await shot("center-" + page.rawValue)
        }
        session.centerPage = .overview
        model.save(tint: .day)
        await shot("center-day")
        model.save(tint: .aurora)
        session.page = .people
        session.chosenContact = session.contacts.first?.key
        await shot("people-talk")
        session.page = .home
        var sheets: [(String, Session.Sheet)] = [
            ("receive", .receive), ("send", .send(Session.SendStart())), ("commands", .commands), ("help", .help), ("read", .read("")), ("my-card", .myCard), ("meet", .meet),
            ("requests", .requests), ("saved-people", .people), ("groups", .groups), ("mail", .mail(nil)), ("troubles", .troubles), ("peers", .peers),
            ("points", .points), ("notices", .notices), ("other-coins", .otherCoins), ("move", .move),
        ]
        for (number, payment) in session.history.payments.prefix(3).enumerated() { sheets.append(("payment-" + String(number), .payment(payment.id))) }
        for (name, sheet) in sheets {
            session.sheet = sheet
            await pause(1)
            await shot("sheet-" + name)
            session.sheet = nil
            await pause(1)
        }
        for (name, window) in [("updates", SettingsView.Window.updates), ("password", .password), ("coins", .coins), ("key", .key), ("delete", .delete)] {
            session.setting(window)
            await pause(1)
            await shot("settings-" + name)
            session.settingsWindow = nil
            await pause(1)
        }
        // with a message key the pages of people have more to show
        try? await session.wallet.createMessageKey()
        session.refresh()
        await pause(8)
        session.page = .people
        await shot("people-key")
        // a new wallet before anything was done in it
        session.sheet = nil
        session.page = .home
        await pause(1)
        await shot("05-first-steps")
        for (name, sheet) in [("requests", Session.Sheet.requests), ("groups", .groups), ("my-card", .myCard)] {
            session.sheet = sheet
            await pause(1)
            await shot("key-" + name)
            session.sheet = nil
            await pause(1)
        }
        session.page = .home
        for tint in Tint.allCases {
            model.save(tint: tint)
            await shot("home-" + tint.rawValue)
        }
        model.save(tint: .aurora)
        model.use(.ru)
        await shot("home-ru")
        // the key to the coins is put away, and sending asks for the password
        await session.lockMoney(byHand: true)
        await pause(5)
        await shot("money-home")
        session.sheet = .send(Session.SendStart())
        await pause(1)
        await shot("money-question")
        // the same window grows into the one that was asked for
        _ = await session.unlockMoney(password: SecretBytes("a long password for pictures"))
        await pause(2)
        await shot("money-unlocked")
        session.sheet = nil
        await pause(1)
        await size(760, 520)
        await shot("home-small")
        session.page = .exchange
        await shot("exchange-small")
        say("done")
    }
}
#endif
