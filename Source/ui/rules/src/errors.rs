//! The errors a window showed in this session: one line for each, with how
//! many times it came. The same error again adds to its count and moves its
//! line to the top. Nothing is written to disk, and nothing leaves the window
//! unless the owner copies it.

/// How many distinct errors one session keeps.
pub const LIMIT: usize = 200;
/// The longest text kept for one error, in characters.
pub const LONGEST: usize = 400;

/// One error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Where it was shown.
    pub source: String,
    /// Its words.
    pub text: String,
    /// When it was first seen, in seconds.
    pub first: u64,
    /// When it was last seen, in seconds.
    pub last: u64,
    /// How many times.
    pub count: u32,
}

/// The errors of a session.
#[derive(Clone, Debug, Default)]
pub struct Log {
    /// oldest first
    lines: Vec<Line>,
}

/// One line of words: runs of spaces and line breaks become one space, and
/// a very long text is cut.
pub fn tidy(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= LONGEST { return joined; }
    let mut cut: String = joined.chars().take(LONGEST).collect();
    cut.push('…');
    cut
}

impl Log {
    /// Notes an error. `false`: nothing to note (no words).
    pub fn note(&mut self, now: u64, source: &str, text: &str) -> bool {
        let source = tidy(source);
        let text = tidy(text);
        if text.is_empty() { return false; }
        if let Some(at) = self.lines.iter().position(|line| line.source == source && line.text == text) {
            let mut line = self.lines.remove(at);
            line.count = line.count.saturating_add(1);
            line.last = now.max(line.last);
            self.lines.push(line);
        } else {
            self.lines.push(Line { source, text, first: now, last: now, count: 1 });
            if self.lines.len() > LIMIT { self.lines.remove(0); }
        }
        true
    }

    /// Newest first.
    pub fn newest(&self) -> impl Iterator<Item = &Line> { self.lines.iter().rev() }

    /// How many there are.
    pub fn len(&self) -> usize { self.lines.len() }

    /// No error was shown.
    pub fn is_empty(&self) -> bool { self.lines.is_empty() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_that_comes_again_is_one_line_at_the_top() {
        let mut log = Log::default();
        assert!(log.note(1, "Send", "No  answer\n") && log.note(2, "Send", "Other") && log.note(3, "Send", "No answer") && !log.note(4, "Send", " "));
        assert_eq!(log.newest().map(|line| (line.text.as_str(), line.count, line.first, line.last)).collect::<Vec<_>>(), [("No answer", 2, 1, 3), ("Other", 1, 2, 2)]);
        for n in 0..LIMIT { log.note(5, "Send", &n.to_string()); }
        assert_eq!(log.len(), LIMIT);
    }
}
