import Foundation

/// The package of the Mac gives its tests `Bundle.module`; the Xcode project
/// of the iPhone has to name the bundle itself.
extension Bundle {
    static var module: Bundle { Bundle(for: FakeHost.self) }
}
