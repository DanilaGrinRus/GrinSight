/// The public list the recovery words come from. A word is looked up here, in
/// the window: what is typed is given to nobody.
public enum WordList {
    static let all: [String] = (try? Rules.call("words.list"))?.array.compactMap(\.string) ?? []

    /// The unfinished word at the end; empty after a space.
    private static func last(_ typed: String) -> String {
        guard let end = typed.last, !end.isWhitespace else { return "" }
        return typed.split(whereSeparator: \.isWhitespace).last.map { $0.lowercased() } ?? ""
    }

    /// At most four words that begin as the last one does.
    public static func complete(_ typed: String) -> [String] {
        let start = last(typed)
        return start.isEmpty ? [] : Array(all.lazy.filter { $0.hasPrefix(start) }.prefix(4))
    }

    /// The text with `word` in place of the unfinished one.
    public static func take(_ word: String, into typed: String) -> String {
        String(typed.dropLast(last(typed).count)) + word + " "
    }
}
