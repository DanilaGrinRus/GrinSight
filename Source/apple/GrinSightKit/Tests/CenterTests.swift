import Foundation
import XCTest
@testable import GrinSightKit

/// What the network center is told. The rules themselves are tested in
/// `ui/rules/src/center.rs` and `core-ffi/src/center.rs`.
final class CenterTests: XCTestCase {
    func testTheOutlineOfTheLand() throws {
        let figures = ChainWatch.Land.figures("M1.5 2l1 -.5l1 .5v2zM10 10l1 1l-2 .5z")
        XCTAssertEqual(figures.map(\.count), [4, 3])
        XCTAssertEqual(figures.first?.last, .init(x: 3.5, y: 4))
        XCTAssertEqual(figures.last?.last, .init(x: 9, y: 11.5))
        let land = try XCTUnwrap(ChainWatch.land)
        XCTAssertGreaterThan(land.figures.count, 500)
        XCTAssertTrue(land.figures.joined().allSatisfy { $0.x >= 0 && $0.x <= land.width && $0.y >= 0 && $0.y <= land.height })
    }

    func testNodesAreAskedForWithoutTheirAddresses() async throws {
        let host = FakeHost { _, _ in
            .result(["tor": false, "rows": [["address": "#1", "height": 9, "delay": 90], ["address": "#2"]],
                     "countries": ["nodes": ["DE": 2], "onion": 1, "local": 0, "unknown": 0, "dated": "2026-12-02"],
                     "watch": ["switches": ["total": 0, "deepest": 0, "since": 5, "last": []], "pace": ["spans": [60, 30], "from": 1, "to": 2, "time": 7, "difficulty": 9]]])
        }
        let watch = try await Wallet(host: await connected(host)).watchChain(language: "de")
        XCTAssertEqual(host.params("paycore.chain.checkpoint_control"), [["request": ["action": "peers", "replace": false, "reveal": false, "min_kib": 32, "max_ms": 350]]])
        XCTAssertEqual(watch.median, 90)
        XCTAssertEqual(watch.heights, [.init(height: 9, nodes: 1)])
        XCTAssertEqual(watch.silent, 1)
        XCTAssertEqual(watch.forks?.total, 0)
        XCTAssertEqual(watch.pace?.spans, [60, 30])
        XCTAssertEqual(watch.places?.rows.first?.name, "Deutschland")
        XCTAssertEqual(watch.places?.onion, 1)
    }

    func testAnUnknownWordIsNothing() {
        XCTAssertEqual(Center.unknown.headline, .unknown)
        XCTAssertEqual(Center(["headline": "later", "tor": "strange", "tone": "trouble"]).tor, .unknown)
        XCTAssertEqual(Center(["lost": [["id": "s:a", "incoming": false]]]).lost, ["s:a"])
    }
}
