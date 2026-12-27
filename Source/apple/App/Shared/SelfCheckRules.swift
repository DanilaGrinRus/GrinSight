import GrinSightKit

/// One question to the shared rules, for the self-check of a package.
enum SelfCheckRules {
    static func answer() -> Bool { (try? Rules.amount(typed: "1,5"))?.nano == "1500000000" }
}
