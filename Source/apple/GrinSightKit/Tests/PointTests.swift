import XCTest
@testable import GrinSightKit

/// The file of the point: whole or not at all, and only the wallet says that
/// one was taken.
final class PointTests: XCTestCase {
    private func folder() throws -> URL {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: folder) }
        return folder
    }

    func testALostAnswerLeavesNoFiles() async throws {
        let folder = try folder()
        let host = FakeHost { _, params in
            if let path = params["file_path"].string { FileManager.default.createFile(atPath: path, contents: Data([1])) }
            return .refusal("checkpoint_export_refused")
        }
        do {
            _ = try await Wallet(host: await connected(host)).savePoint(7, into: folder.path)
            XCTFail("refused")
        } catch { XCTAssertEqual((error as? HostError)?.name, "checkpoint_export_refused") }
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path), [])
    }

    func testAPointIsCheckedByTheWallet() async throws {
        let folder = try folder()
        let file = folder.appendingPathComponent("base.gszkr").path
        FileManager.default.createFile(atPath: file, contents: Data([1]))
        let half = FakeHost { _, _ in .result(["imported": true]) }
        do {
            _ = try await Wallet(host: await connected(half)).bringPoint(file)
            XCTFail("half an answer is not a yes")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("unconfirmed")) }
        let whole = FakeHost { _, _ in .result(["imported": true, "state": "waiting_headers", "height": 7]) }
        let wallet = Wallet(host: await connected(whole))
        let taken = try await wallet.bringPoint(file)
        XCTAssertEqual(taken, TakenPoint(state: "waiting_headers", height: 7))
        do {
            _ = try await wallet.bringPoint(folder.appendingPathComponent("old.gsz").path)
            XCTFail("another kind of file")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("file")) }
    }

    func testSharingStaysOffUntilAsked() async throws {
        let host = FakeHost { _, _ in .result(["main": true, "tor": false, "serving": false, "mode": "local", "phase": "idle", "can_lan": true]) }
        let share = try await Wallet(host: await connected(host)).pointShare()
        XCTAssertEqual([share.mode, share.phase], ["local", "idle"])
        XCTAssertEqual(host.params("paycore.chain.checkpoint_control"), [["request": ["action": "gszkr"]]])
        XCTAssertFalse(Rules.isListenAddress("0.0.0.0:30444"))
    }
}
