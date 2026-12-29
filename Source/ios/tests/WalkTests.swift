import XCTest

/// Makes a Testnet wallet in the simulator, which opens by itself, looks at
/// every page and writes the words down at the first "Receive". Pictures of the
/// pages are kept.
/// The wallet is thrown away with the simulator: it never has a coin.
@MainActor
final class WalkTests: XCTestCase {
    private let password = "a throwaway password"

    override func setUp() async throws { continueAfterFailure = false }

    private func keep(_ name: String) {
        let picture = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }

    private func expect(_ element: XCUIElement, _ wait: TimeInterval, _ words: String = "not on the screen") {
        let said = element.description
        let isThere = element.waitForExistence(timeout: wait)
        XCTAssertTrue(isThere, words + ": " + said)
    }

    private func press(_ element: XCUIElement, _ app: XCUIApplication, wait: TimeInterval = 20) {
        expect(element, wait)
        for _ in 0..<6 where !element.isHittable { app.swipeUp() }
        element.tap()
    }

    private func spoken(_ app: XCUIApplication) -> [String] {
        var said: [String] = []
        for query in [app.staticTexts, app.otherElements] {
            for element in query.allElementsBoundByIndex { said.append(element.label) }
        }
        return said
    }

    private func type(_ text: String, into element: XCUIElement, _ app: XCUIApplication) {
        press(element, app)
        element.typeText(text)
    }

    func testAWalletIsMadeOpenedAndLookedThrough() {
        let app = XCUIApplication()
        app.launchArguments = ["-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launch()
        expect(app.buttons["Create a wallet"], 90, "the wallet inside the program did not start")
        keep("01-start")

        press(app.buttons["Create a wallet"], app)
        expect(app.secureTextFields["New password"], 20)
        keep("02-create")
        type(password, into: app.secureTextFields["New password"], app)
        type(password + "\n", into: app.secureTextFields["The password again"], app)
        press(app.buttons["More"].firstMatch, app)
        press(app.buttons["Testnet"], app)
        press(app.buttons["Done"].firstMatch, app)

        // nothing more is asked: the wallet is open and looks for Tor by itself
        expect(app.buttons["Receive"], 120)
        keep("03-home")

        for page in ["All payments", "People", "Board", "More"] {
            press(app.tabBars.buttons[page], app)
            keep("07-" + page)
            let hasExchange = app.staticTexts["Exchange"].exists || app.buttons["Exchange"].exists
            XCTAssertFalse(hasExchange, "no exchange on a phone")
        }
        for page in ["Copies", "Connection", "Settings"] {
            press(app.buttons[page], app)
            keep("08-" + page)
            press(app.navigationBars.buttons.element(boundBy: 0), app)
        }

        // out of the screen and back: the password is asked again
        press(app.tabBars.buttons["Home"], app)
        XCUIDevice.shared.press(.home)
        app.activate()
        expect(app.secureTextFields["Password"], 30, "the wallet is open after it left the screen")
        keep("09-back")
        type(password + "\n", into: app.secureTextFields["Password"], app)
        expect(app.buttons["Receive"], 90)
        // one stands among the first steps, one under the balance: both open the same page
        press(app.buttons["Receive"].firstMatch, app)
        writeTheWordsDown(app)
        expect(app.buttons["Ask for GRIN"], 90, "the wallet does not receive after the words")
        keep("13-receive")
    }

    /// No address before the words: password, paper, three words touched.
    private func writeTheWordsDown(_ app: XCUIApplication) {
        expect(app.staticTexts["First write down your words"], 20)
        XCTAssertFalse(app.buttons["Ask for GRIN"].exists, "an address before the words are written down")
        keep("10-words-first")
        type(password + "\n", into: app.secureTextFields["Wallet password"], app)

        // the words stand as "1., word" for VoiceOver
        let written = app.buttons["I wrote them down"]
        expect(written, 90)
        keep("11-words")
        var words: [Int: String] = [:]
        for line in spoken(app) {
            let parts = line.components(separatedBy: CharacterSet(charactersIn: ".,: ")).filter { !$0.isEmpty }
            if parts.count == 2, let number = Int(parts[0]) { words[number] = parts[1] }
        }
        XCTAssertGreaterThanOrEqual(words.count, 24, "the words are not read by VoiceOver")
        press(written, app)
        for _ in 0..<3 {
            let asked = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Touch word No. '")).firstMatch
            expect(asked, 20)
            keep("12-touch")
            let number = Int(asked.label.filter(\.isNumber)) ?? 0
            press(app.buttons[words[number] ?? "no such word"].firstMatch, app)
        }
    }
}
