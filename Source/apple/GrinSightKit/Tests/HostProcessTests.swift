#if os(macOS)
import XCTest
@testable import GrinSightKit

/// The real wallet process. `GRINSIGHT_TEST_PROGRAMS` names the folder with
/// the built programs; without it these tests are skipped and say so. The
/// wallet is a Testnet one in a temporary folder. Its route is never chosen, so
/// nothing goes to the network.
final class HostProcessTests: XCTestCase {
    private func programs() throws -> URL {
        guard let path = ProcessInfo.processInfo.environment["GRINSIGHT_TEST_PROGRAMS"] else { throw XCTSkip("no built programs") }
        return URL(fileURLWithPath: path)
    }

    private func start(_ folder: URL) throws -> HostProcess {
        let programs = try self.programs()
        return try HostProcess(program: programs.appendingPathComponent("grinsight-host"), arguments: [
            "--profile", folder.appendingPathComponent("profile").path, "--guard-dir", folder.appendingPathComponent("guard").path,
            "--chain", programs.appendingPathComponent("grinsight-chain").path,
        ])
    }

    private func descriptors() -> Int { (0..<512).filter { fcntl($0, F_GETFD) != -1 }.count }

    func testAWalletIsMadeOpenedAndLockedManyTimes() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("grinsight-test-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let process = try start(folder)
        await process.client.start()
        let wallet = Wallet(host: process.client)
        let before = try await wallet.status()
        XCTAssertEqual(before.profile, "none")
        let password = SecretBytes("a throwaway \"password\"")
        try await wallet.create(password: password, network: .test, words: 12, allowShort: false)

        // it opens at once, and takes nothing until the words are written down
        let fresh = try await wallet.unlock(password: password)
        XCTAssertTrue(fresh.wordsDue)
        let words = try await wallet.dueWords(password: password) ?? []
        XCTAssertEqual(words.count, 12)
        try await wallet.completeBackup(password: password, numbered: SecretBytes("1 \(words[0]) 5 \(words[4]) 12 \(words[11])"))

        let written = try await wallet.status()
        XCTAssertFalse(written.wordsDue)
        let none = try await wallet.dueWords(password: password)
        XCTAssertNil(none)
        try await wallet.lock()

        // the key to the coins is put away while the wallet stays open (ADR-098)
        let free = try await wallet.unlock(password: password)
        XCTAssertFalse(free.moneyLocked)
        try await wallet.lockMoney()
        let shut = try await wallet.status()
        XCTAssertTrue(shut.moneyLocked)
        XCTAssertEqual(shut.profile, "unlocked")
        let stranger = await failure { try await wallet.unlockMoney(password: SecretBytes("another password")) }
        XCTAssertEqual(stranger?.name, "wrong_password")
        // behind a locked window the call is taken as well, and the window's password does not bring the key back
        let behind = try await wallet.lockUnused()
        XCTAssertTrue(behind)
        try await wallet.lockMoney()
        let back = try await wallet.unlock(password: password)
        XCTAssertTrue(back.moneyLocked)
        try await wallet.unlockMoney(password: password)
        let again = try await wallet.status()
        XCTAssertFalse(again.moneyLocked)
        try await wallet.lock()

        // a window nobody used asks for the password again, the wallet stays open behind it (ADR-083)
        _ = try await wallet.unlock(password: password)
        let worksOn = try await wallet.lockUnused()
        XCTAssertTrue(worksOn)
        let hidden = try await wallet.status()
        XCTAssertEqual(hidden.profile, "locked")

        let wrong = await failure { try await wallet.unlock(password: SecretBytes("another password")) }
        XCTAssertEqual(wrong?.name, "wrong_password")
        var opened = 0
        for round in 0..<100 {
            let status = try await wallet.unlock(password: password)
            XCTAssertEqual(status.profile, "unlocked")
            XCTAssertFalse(status.wordsDue, "round \(round)")
            XCTAssertEqual(status.connection?.isPending, true, "nothing is loaded before the owner chose")
            try await wallet.lock()
            if round == 4 { opened = descriptors() }
        }
        XCTAssertLessThanOrEqual(descriptors(), opened, "descriptors are left behind")
        await process.stop()
        let closed = await process.client.isClosed
        XCTAssertTrue(closed)
    }

    func testTheEndOfTheProcessInTheMiddleOfAQuestionIsAnError() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("grinsight-test-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let process = try start(folder)
        await process.client.start()
        let wallet = Wallet(host: process.client)
        _ = try await wallet.status()
        // making a wallet works on the password for a second or more
        async let making = failure { try await wallet.create(password: SecretBytes("a throwaway password"), network: .test, words: 24, allowShort: false) }
        try await Task.sleep(for: .milliseconds(150))
        process.kill()
        let error = await making
        XCTAssertEqual(error, .gone)
        await process.stop()
    }
}
#endif
