// swift-tools-version: 6.2
// The SwiftUI window of GrinSight for macOS (ADR-073). No package is fetched:
// the only thing linked besides the system is the static library of
// `core-ffi`, whose path `build-macos-swiftui.sh` gives to the linker.
import PackageDescription

let package = Package(
    name: "GrinSight",
    platforms: [.macOS(.v26)],
    targets: [
        .systemLibrary(name: "CGrinSight", path: "core-ffi/include"),
        .target(name: "GrinSightKit", dependencies: ["CGrinSight"], path: "GrinSightKit/Sources"),
        .executableTarget(name: "GrinSight", dependencies: ["GrinSightKit"], path: "App", exclude: ["iOS"], sources: ["Shared", "macOS"]),
        .testTarget(name: "GrinSightKitTests", dependencies: ["GrinSightKit"], path: "GrinSightKit/Tests",
                    resources: [.copy("Fixtures")]),
    ],
    swiftLanguageModes: [.v6]
)
