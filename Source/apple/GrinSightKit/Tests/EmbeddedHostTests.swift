#if os(iOS)
import Darwin
import XCTest
@testable import GrinSightKit

/// The real wallet inside the program, as the iPhone has it. The wallet is a
/// Testnet one in a temporary folder. Its route is never chosen, so nothing
/// goes to the network.
final class EmbeddedHostTests: XCTestCase {
    private var folder = URL(fileURLWithPath: "/")

    override func setUpWithError() throws {
        HostProcess.prepare()
        folder = FileManager.default.temporaryDirectory.appendingPathComponent("grinsight-test-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    /// A helper of the wallet can still be letting go of its files.
    override func tearDownWithError() throws { try? FileManager.default.removeItem(at: folder) }

    private static func key(_ value: UInt8, _ count: Int = DeviceKey.length) -> SecretBytes {
        [UInt8](repeating: value, count: count).withUnsafeBytes { SecretBytes(copying: $0) }
    }

    private func descriptors() -> Int { (0..<512).filter { fcntl($0, F_GETFD) != -1 }.count }

    private func start(_ key: SecretBytes) async throws -> HostProcess {
        let process = try HostProcess(arguments: try Place.container(folder).launch(1).arguments, key: key)
        await process.client.start()
        return process
    }

    func testTheWalletStartsAnswersAndEndsManyTimes() async throws {
        var opened = 0
        for round in 0..<30 {
            let key = Self.key(7)
            let process = try await start(key)
            XCTAssertTrue(key.isEmpty, "the key is wiped")
            let status = try await Wallet(host: process.client).status()
            XCTAssertEqual(status.profile, "none")
            XCTAssertEqual(status.raw["guard_binding"].string, "device", "the key came before the first question")
            XCTAssertThrowsError(try HostProcess(arguments: [], key: Self.key(7))) { XCTAssertEqual($0 as? HostStartError, .stillEnding) }
            await process.stop()
            let closed = await process.client.isClosed
            XCTAssertTrue(closed)
            if round == 4 { opened = descriptors() }
        }
        XCTAssertLessThanOrEqual(descriptors(), opened, "descriptors are left behind")
    }

    func testAWalletIsMadeAndTheWindowIsShutOutWhenItLeavesTheScreen() async throws {
        let password = SecretBytes("a throwaway \"password\"")
        var process = try await start(Self.key(7))
        var wallet = Wallet(host: process.client)
        try await wallet.create(password: password, network: .test, words: 12, allowShort: false)
        // it opens at once, and takes nothing until the words are written down
        let status = try await wallet.unlock(password: password)
        XCTAssertEqual(status.profile, "unlocked")
        XCTAssertTrue(status.wordsDue)
        let words = try await wallet.dueWords(password: password) ?? []
        guard words.count == 12 else { return XCTFail("no words") }
        try await wallet.completeBackup(password: password, numbered: SecretBytes("1 \(words[0]) 5 \(words[4]) 12 \(words[11])"))
        let written = try await wallet.status()
        XCTAssertFalse(written.wordsDue)
        XCTAssertEqual(status.connection?.isPending, true, "nothing is loaded before the owner chose")

        try await wallet.leaveScreen()
        let shut = await failure { try await wallet.words(password: password) }
        XCTAssertEqual(shut?.name, "locked")
        let again = try await wallet.unlock(password: password)
        XCTAssertEqual(again.profile, "unlocked")
        try await wallet.lock()
        await process.stop()

        // the key of another phone: the guard is foreign, and the owner is asked
        process = try await start(Self.key(9))
        wallet = Wallet(host: process.client)
        let foreign = await failure { try await wallet.unlock(password: password) }
        XCTAssertEqual(foreign?.name, "guard")
        await process.stop()
    }

    func testWithoutAKeyNoWalletOpens() async throws {
        // an empty key says that the device has none
        let process = try await start(Self.key(0, 0))
        let wallet = Wallet(host: process.client)
        let status = try await wallet.status()
        XCTAssertEqual(status.raw["guard_binding"].string, "unavailable")
        let password = SecretBytes("a throwaway password")
        try? await wallet.create(password: password, network: .test, words: 12, allowShort: false)
        let error = await failure { try await wallet.unlock(password: password) }
        XCTAssertNotNil(error, "it opened without the key of the device")
        await process.stop()
    }
}
#endif
