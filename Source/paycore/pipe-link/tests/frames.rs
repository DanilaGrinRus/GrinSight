//! Frames and the reader of their contents, without any process.
use fly_paycore_pipe_link::{plain_text, read_frame, write_frame, Cut};
use std::io::{self, Cursor};

#[test]
fn handshake_budget_includes_writing_the_configuration() -> Result<(), Box<dyn std::error::Error>> {
    use fly_paycore_pipe_link::{Link, READY};
    use std::io::{self, Write};
    use std::time::{Duration, Instant};
    struct SlowFlush;
    impl Write for SlowFlush {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> { Ok(b.len()) }
        fn flush(&mut self) -> io::Result<()> {
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        }
    }
    let mut reply = Vec::new();
    write_frame(&mut reply, READY, &[1], 16)?;
    let start = Instant::now();
    let opening = Link::connect_begin(Cursor::new(reply), SlowFlush, &mut [7], 1, Duration::from_millis(25), 16)?;
    assert!(opening.wait().is_err());
    assert!(start.elapsed() < Duration::from_millis(350));
    Ok(())
}

#[test]
fn a_link_tells_silence_from_a_closed_end() -> Result<(), Box<dyn std::error::Error>> {
    use fly_paycore_pipe_link::{Link, READY};
    use std::io::Read;
    use std::sync::mpsc;
    use std::time::Duration;
    /// The ready frame, then nothing until the test lets go.
    struct Mute(Cursor<Vec<u8>>, mpsc::Receiver<()>);
    impl Read for Mute {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            match self.0.read(b)? {
                0 => { let _ = self.1.recv(); Ok(0) }
                n => Ok(n),
            }
        }
    }
    let mut ready = Vec::new();
    write_frame(&mut ready, READY, &[1], 16)?;
    let (hold, held) = mpsc::channel();
    let mut link = Link::connect_begin(Mute(Cursor::new(ready.clone()), held), io::sink(), &mut [7], 1, Duration::from_secs(5), 16)?.wait()?;
    assert!(link.alive() && !link.went_silent());
    assert!(link.exchange(0x42, b"?", Duration::from_millis(50)).is_none());
    assert!(!link.alive() && link.went_silent(), "no answer in time is silence");
    drop(hold);

    let mut link = Link::connect_begin(Cursor::new(ready.clone()), io::sink(), &mut [7], 1, Duration::from_secs(5), 16)?.wait()?;
    assert!(link.exchange(0x42, b"?", Duration::from_secs(5)).is_none());
    assert!(!link.alive() && !link.went_silent(), "a closed end is not silence");

    let mut link = Link::connect_begin(Cursor::new(ready), io::sink(), &mut [7], 1, Duration::from_secs(5), 16)?.wait()?;
    link.hang_up();
    assert!(!link.went_silent(), "a link that was let go did not go silent");
    Ok(())
}

#[test]
fn a_frame_crosses_whole_or_not_at_all() -> io::Result<()> {
    let mut wire = Vec::new();
    write_frame(&mut wire, 0x42, b"hello", 64)?;
    write_frame(&mut wire, 0x43, b"", 64)?;
    assert_eq!(wire, [6, 0, 0, 0, 0x42, b'h', b'e', b'l', b'l', b'o', 1, 0, 0, 0, 0x43]);
    let mut r = Cursor::new(wire.clone());
    assert_eq!(read_frame(&mut r, 64)?, Some((0x42, b"hello".to_vec())));
    assert_eq!(read_frame(&mut r, 64)?, Some((0x43, Vec::new())));
    // the other side closed between two frames: an end, not an error
    assert_eq!(read_frame(&mut r, 64)?, None);
    // closed inside a frame: an error, never a shorter frame
    let cut_limit = wire.len().checked_sub(5).ok_or_else(|| io::Error::other("fixture frame length"))?;
    for cut in 1..cut_limit {
        let partial = wire.get(..cut).ok_or_else(|| io::Error::other("fixture cut outside frame"))?;
        assert!(read_frame(&mut Cursor::new(partial), 64).is_err(), "cut at {cut}");
    }

    // nothing larger than agreed is written, and nothing larger is read:
    // the length is refused before anything is allocated for it
    let mut out = Vec::new();
    assert!(write_frame(&mut out, 1, &[0; 64], 64).is_err());
    assert!(out.is_empty());
    write_frame(&mut out, 1, &[0; 63], 64)?;
    assert!(read_frame(&mut Cursor::new(&out), 63).is_err());
    assert!(read_frame(&mut Cursor::new(&out), 64)?.is_some());
    assert!(read_frame(&mut Cursor::new(u32::MAX.to_le_bytes()), 64).is_err());
    // a frame without even a tag
    assert!(read_frame(&mut Cursor::new([0u8; 4]), 64).is_err());
    Ok(())
}

#[test]
fn contents_are_read_exactly() {
    let bytes = [7, 1, 2, 3, 0, 4, 0, 0, 0, 0, 0, 0, 0, 2, 0, b'o', b'k', 3, 0, 0, 0, 9, 9, 9];
    let mut c = Cut(&bytes);
    assert_eq!(c.u8(), Some(7));
    assert_eq!(c.u16(), Some(0x0201));
    assert_eq!(c.array::<2>(), Some([3, 0]));
    assert_eq!(c.u64(), Some(4));
    assert_eq!(c.short_text().as_deref(), Some("ok"));
    assert!(!c.done());
    // a field longer than allowed is not taken, and nothing is consumed past it
    assert_eq!(Cut(&bytes[17..]).bytes(2), None);
    assert_eq!(c.bytes(3), Some(&[9u8, 9, 9][..]));
    assert!(c.done());
    // nothing is ever read past the end
    assert_eq!((c.u8(), c.u16(), c.u32(), c.u64(), c.take(1)), (None, None, None, None, None));
    assert_eq!(Cut(&[1, 2, 3]).u32(), None);
    assert_eq!(Cut(&[5, 0, b'a']).short_text(), None, "a text that promises more than there is");
    assert_eq!(Cut(&[2, 0, 0xff, 0xfe]).short_text(), None, "a text that is not text");
}

#[test]
fn text_from_the_other_side_is_made_plain() {
    assert_eq!(plain_text("no peer answers", 200), "no peer answers");
    assert_eq!(plain_text("a\nb\tc\u{1b}[31m\u{202e}d", 200), "a?b?c?[31m?d");
    assert_eq!(plain_text(&"x".repeat(500), 200).len(), 200);
    assert_eq!(plain_text("привет", 3), "???");
}
