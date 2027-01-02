//! Requests as they come in, with nothing of them left in the reader.
//!
//! The reader of the standard library keeps its buffer for the life of the
//! process: a password typed once stays there until a longer line comes. This
//! one wipes what was taken from it.
use std::fs::File;
use std::io::{self, BufRead, Read};
use zeroize::{Zeroize, Zeroizing};

const ROOM: usize = 8 * 1024;

/// A reader with a buffer that forgets.
pub struct WipedInput<R> {
    from: R,
    buffer: Zeroizing<Vec<u8>>,
    at: usize,
    end: usize,
}

impl<R: Read> WipedInput<R> {
    /// Read from here. What lies under it should keep no buffer of its own.
    pub fn new(from: R) -> Self {
        WipedInput { from, buffer: Zeroizing::new(vec![0; ROOM]), at: 0, end: 0 }
    }
}

impl WipedInput<File> {
    /// The standard input of this process, past the library's own buffer.
    ///
    /// # Errors
    /// The process has no standard input that can be read.
    pub fn standard() -> io::Result<Self> {
        #[cfg(unix)]
        let file = File::from(std::os::fd::AsFd::as_fd(&io::stdin()).try_clone_to_owned()?);
        #[cfg(windows)]
        let file = File::from(std::os::windows::io::AsHandle::as_handle(&io::stdin()).try_clone_to_owned()?);
        Ok(Self::new(file))
    }
}

impl<R: Read> BufRead for WipedInput<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.at >= self.end {
            (self.at, self.end) = (0, 0);
            self.end = self.from.read(&mut self.buffer)?.min(ROOM);
        }
        Ok(self.buffer.get(self.at..self.end).unwrap_or_default())
    }
    fn consume(&mut self, taken: usize) {
        let to = self.at.saturating_add(taken).min(self.end);
        if let Some(read) = self.buffer.get_mut(self.at..to) {
            read.zeroize();
        }
        self.at = to;
    }
}

impl<R: Read> Read for WipedInput<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let waiting = self.fill_buf()?;
        let taken = waiting.len().min(out.len());
        for (to, from) in out.iter_mut().zip(waiting) {
            *to = *from;
        }
        self.consume(taken);
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_read_is_not_kept() -> io::Result<()> {
        let long = "x".repeat(3 * ROOM);
        let text = format!("first secret\nsecond\n{long}\n");
        let mut input = WipedInput::new(text.as_bytes());
        let mut line = String::new();
        input.read_line(&mut line)?;
        assert_eq!(line, "first secret\n");
        assert!(!input.buffer.windows(6).any(|w| w == b"secret"));
        assert!(input.buffer.windows(6).any(|w| w == b"second"), "what comes next is still there");
        line.clear();
        input.read_line(&mut line)?;
        assert_eq!(line, "second\n");
        line.clear();
        input.read_line(&mut line)?;
        assert_eq!(line.len(), long.len() + 1);
        assert_eq!(input.read_line(&mut line)?, 0);
        assert!(input.buffer.iter().all(|b| *b == 0));
        Ok(())
    }
}
