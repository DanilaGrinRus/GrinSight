import XCTest
@testable import GrinSightKit

/// The files of the public proofs: whole or not at all, and only the wallet
/// says that a set was taken.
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
            for key in ["file_path", "kernel_path"] {
                if let path = params[key].string { FileManager.default.createFile(atPath: path, contents: Data([1])) }
            }
            return .refusal("checkpoint_export_refused")
        }
        let points = Points(["height": 7, "pair": true])
        XCTAssertEqual(points.all, [.headers, .kernels])
        do {
            _ = try await Wallet(host: await connected(host)).savePoint(points.all, of: points, network: .main, into: folder.path)
            XCTFail("refused")
        } catch { XCTAssertEqual((error as? HostError)?.name, "checkpoint_export_refused") }
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path), [])
    }

    func testASetIsCheckedByTheWallet() async throws {
        let folder = try folder()
        for ending in ["gsz", "gsk51"] { FileManager.default.createFile(atPath: folder.appendingPathComponent("a." + ending).path, contents: Data([1])) }
        let paths = ["gsz", "gsk51"].map { folder.appendingPathComponent("a." + $0).path }
        XCTAssertThrowsError(try Rules.pointFiles([paths[0]], bundle: true)) { XCTAssertEqual($0 as? RuleError, RuleError("incomplete")) }
        let files = try Rules.pointFiles(paths, bundle: false)
        let host = FakeHost { _, _ in .result(["imported": true]) }
        do {
            _ = try await Wallet(host: await connected(host)).bringPoint(files)
            XCTFail("half an answer is not a yes")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("unconfirmed")) }
    }

    func testSharingStaysOffUntilAsked() async throws {
        let host = FakeHost { _, _ in .result(["main": true, "tor": false, "serving": false, "mode": "local", "phase": "idle", "can_lan": true]) }
        let share = try await Wallet(host: await connected(host)).pointShare()
        XCTAssertEqual([share.mode, share.phase], ["local", "idle"])
        XCTAssertEqual(host.params("paycore.chain.checkpoint_control"), [["request": ["action": "gszkr"]]])
        XCTAssertFalse(Rules.isListenAddress("0.0.0.0:30444"))
    }
}
