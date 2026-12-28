import GrinSightKit
import SwiftUI
import UIKit

@main
struct GrinSightApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        WindowGroup {
            RootView().environment(delegate.model)
        }
    }
}

@MainActor
final class AppDelegate: NSObject, UIApplicationDelegate {
    let model = AppModel()
    private let cover = PrivacyCover()
    private var watch = ScreenWatch()
    /// The time the system gives for shutting the window out.
    private var finishing = UIBackgroundTaskIdentifier.invalid

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        HostProcess.prepare()
        Platform.forgetTemporaryFiles()
        // tells the wallet, and only it, that there is a network again
        gs_watch_network()
        let news = NotificationCenter.default
        news.addObserver(self, selector: #selector(sceneWillLeave(_:)), name: UIScene.willDeactivateNotification, object: nil)
        news.addObserver(self, selector: #selector(sceneCameBack(_:)), name: UIScene.didActivateNotification, object: nil)
        news.addObserver(self, selector: #selector(wentToBackground(_:)), name: UIScene.didEnterBackgroundNotification, object: nil)
        news.addObserver(self, selector: #selector(wentToBackground(_:)), name: UIApplication.didEnterBackgroundNotification, object: nil)
        return true
    }

    /// Before the system takes its picture for the list of programs.
    @objc private func sceneWillLeave(_ news: Notification) {
        if let scene = news.object as? UIWindowScene { cover.close(scene) }
    }

    @objc private func sceneCameBack(_ news: Notification) {
        if watch.becameActive() == .returned {
            HostProcess.networkIsBack()
            Task { await model.returnToScreen() }
        }
        // the page under it is already the one of the password
        if let scene = news.object as? UIWindowScene { cover.open(scene) }
    }

    @objc private func wentToBackground(_ news: Notification) {
        guard watch.wentToBackground() == .left, let work = model.leaveScreen() else { return }
        finish()
        finishing = UIApplication.shared.beginBackgroundTask(withName: "org.grinsight.lock") { [weak self] in self?.finish() }
        Task {
            await work.value
            finish()
        }
    }

    private func finish() {
        guard finishing != .invalid else { return }
        UIApplication.shared.endBackgroundTask(finishing)
        finishing = .invalid
    }
}

/// An opaque window over everything of a scene, sheets and pickers too, while
/// it is not in use.
@MainActor
private final class PrivacyCover {
    private var covers: [ObjectIdentifier: UIWindow] = [:]

    func close(_ scene: UIWindowScene) {
        guard covers[ObjectIdentifier(scene)] == nil else { return }
        let window = UIWindow(windowScene: scene)
        window.windowLevel = UIWindow.Level(rawValue: UIWindow.Level.alert.rawValue + 1)
        window.rootViewController = CoverController()
        window.isHidden = false
        window.layoutIfNeeded()
        covers[ObjectIdentifier(scene)] = window
    }

    func open(_ scene: UIWindowScene) {
        guard let window = covers.removeValue(forKey: ObjectIdentifier(scene)) else { return }
        window.isHidden = true
        window.windowScene = nil
    }
}

private final class CoverController: UIViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        let name = UILabel()
        name.text = "GrinSight"
        name.textColor = .white
        name.font = .preferredFont(forTextStyle: .title1)
        name.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(name)
        NSLayoutConstraint.activate([
            name.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            name.centerYAnchor.constraint(equalTo: view.centerYAnchor),
        ])
    }
}
