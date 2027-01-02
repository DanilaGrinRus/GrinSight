import GrinSightKit
import SwiftUI

/// The money is locked while letters go on (ADR-098). Whatever needs the key
/// shows this in its place, and itself once the password was right.
struct UnlockMoneyView: View {
    @Environment(Session.self) private var session
    /// Opened for its own sake: then it closes when it is done.
    var closes = false
    @State private var password = ""
    @State private var error = ""
    @State private var working = false

    var body: some View {
        Panel(title: L("The money is locked"), short: closes) {
            Text(L("Enter the password to pay or receive. Without use the money locks again in 5 minutes.")).fixedSize(horizontal: false, vertical: true)
            PasswordField(L("Wallet password"), text: $password) { Task { await unlock() } }
            WorkButton(L("Unlock the money")) { await unlock() }.disabled(password.isEmpty || working)
            ErrorLine(text: error)
        }
    }

    private func unlock() async {
        guard !password.isEmpty, !working else { return }
        working = true
        defer { working = false }
        let secret = taken($password)
        error = await session.unlockMoney(password: secret) ?? ""
        if error.isEmpty, closes { session.sheet = nil }
    }
}

/// A window that signs: the password first, if the money is locked.
struct WithMoney<Content: View>: View {
    @Environment(Session.self) private var session
    @ViewBuilder let content: () -> Content

    var body: some View {
        if session.moneyLocked { UnlockMoneyView() } else { content() }
    }
}
