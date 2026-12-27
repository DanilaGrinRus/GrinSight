import XCTest
@testable import GrinSightKit

/// The device's key: when it is made, and that a refusal never makes one.
final class DeviceKeyTests: XCTestCase {
    /// A Keychain that answers as it is told.
    private final class Vault: KeyVault, @unchecked Sendable {
        var answers: [KeyAnswer] = []
        var kept: SecretBytes?
        var write: KeyWrite = .added
        var probed: KeyWrite = .added
        var fresh: SecretBytes? = Vault.bytes(7)
        var spoils = false
        private(set) var calls: [String] = []

        static func bytes(_ value: UInt8, _ count: Int = DeviceKey.length) -> SecretBytes {
            [UInt8](repeating: value, count: count).withUnsafeBytes { SecretBytes(copying: $0) }
        }

        func read() -> KeyAnswer {
            calls.append("read")
            if !answers.isEmpty { return answers.removeFirst() }
            return kept.map { .found($0.copy()) } ?? .absent
        }

        func add(_ key: SecretBytes) -> KeyWrite {
            calls.append("add")
            if write == .added { kept = spoils ? Vault.bytes(9) : key.copy() }
            return write
        }

        func probe() -> KeyWrite {
            calls.append("probe")
            return probed
        }

        func random(_ count: Int) -> SecretBytes? { fresh?.copy() }
    }

    private func failure(_ vault: Vault, hasWallets: Bool = true) -> DeviceKeyError? {
        do {
            _ = try DeviceKey.load(from: vault, hasWallets: hasWallets)
            return nil
        } catch {
            return error
        }
    }

    func testTheKeptKeyIsGivenAndNothingIsWritten() throws {
        for hasWallets in [false, true] {
            let vault = Vault()
            vault.kept = Vault.bytes(3)
            XCTAssertTrue(try DeviceKey.load(from: vault, hasWallets: hasWallets).matches(Vault.bytes(3)))
            XCTAssertEqual(vault.calls, ["read"])
        }
    }

    func testTheFirstKeyIsMadeAndReadBack() throws {
        let vault = Vault()
        XCTAssertTrue(try DeviceKey.load(from: vault, hasWallets: false).matches(Vault.bytes(7)))
        XCTAssertEqual(vault.calls, ["read", "add", "read"])
    }

    func testAMissingKeyBesideAWalletIsBelievedOnlyAfterAProbe() throws {
        let vault = Vault()
        XCTAssertTrue(try DeviceKey.load(from: vault, hasWallets: true).matches(Vault.bytes(7)))
        XCTAssertEqual(vault.calls, ["read", "probe", "read", "add", "read"])
        // the key was there after all
        let late = Vault()
        late.kept = Vault.bytes(3)
        late.answers = [.absent]
        XCTAssertTrue(try DeviceKey.load(from: late, hasWallets: true).matches(Vault.bytes(3)))
        XCTAssertEqual(late.calls, ["read", "probe", "read"])
    }

    func testARefusalNeverMakesAKey() {
        for hasWallets in [false, true] {
            for (answer, error) in [(KeyAnswer.locked, DeviceKeyError.locked), (.failed(-34018), .refused(-34018)),
                                    (.found(Vault.bytes(1, 31)), .damaged), (.found(Vault.bytes(1, 0)), .damaged)] {
                let vault = Vault()
                vault.answers = [answer]
                XCTAssertEqual(failure(vault, hasWallets: hasWallets), error)
                XCTAssertEqual(vault.calls, ["read"])
            }
        }
        for (probed, error) in [(KeyWrite.locked, DeviceKeyError.locked), (.failed(-1), .refused(-1)), (.exists, .damaged)] {
            let vault = Vault()
            vault.probed = probed
            XCTAssertEqual(failure(vault), error)
            XCTAssertEqual(vault.calls, ["read", "probe"])
        }
    }

    func testAKeyThatCannotBeKeptIsNotUsed() {
        for (write, error) in [(KeyWrite.locked, DeviceKeyError.locked), (.failed(-2), .refused(-2))] {
            let vault = Vault()
            vault.write = write
            XCTAssertEqual(failure(vault, hasWallets: false), error)
        }
        let spoiled = Vault()
        spoiled.spoils = true
        XCTAssertEqual(failure(spoiled, hasWallets: false), .damaged)
        let dry = Vault()
        dry.fresh = nil
        XCTAssertEqual(failure(dry, hasWallets: false), .noRandomness)
        XCTAssertEqual(dry.calls, ["read"])
    }

    func testAKeyAddedByAnotherStartIsTaken() throws {
        let vault = Vault()
        vault.kept = Vault.bytes(3)
        vault.answers = [.absent]
        vault.write = .exists
        XCTAssertTrue(try DeviceKey.load(from: vault, hasWallets: false).matches(Vault.bytes(3)))
    }

    func testTheLineIsTheOneTheHostTakes() {
        let key = (0..<32).map { UInt8($0 * 8 + 1) }.withUnsafeBytes { SecretBytes(copying: $0) }
        let line = DeviceKey.line(key).withBytes { String(decoding: $0, as: UTF8.self) }
        XCTAssertEqual(line, #"{"jsonrpc":"2.0","method":"host.device_key","params":{"key":""#
            + "0109111921293139414951596169717981899199a1a9b1b9c1c9d1d9e1e9f1f9\"}}\n")
    }

    func testAFolderIsLeftOutOfBackups() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("backup-" + UUID().uuidString, isDirectory: true)
        XCTAssertFalse(BackupExclusion.mark(folder), "a folder that is not there")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        XCTAssertTrue(BackupExclusion.mark(folder))
        XCTAssertTrue(BackupExclusion.mark(folder), "at every start")
    }
}
