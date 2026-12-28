//! iOS: a helper built into the program is spoken to as its
//! process would be, and ends when the link lets go of it.
use fly_paycore_pipe_link::{embed, embedded, read_frame, read_hello, write_frame, write_ready, Link};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ENDED: AtomicBool = AtomicBool::new(false);

fn echo(args: Vec<String>, mut input: Box<dyn Read + Send>, mut output: Box<dyn Write + Send>) -> u8 {
    let Ok(hello) = read_hello(&mut input, 1024) else { return 1 };
    if write_ready(&mut output, 7, 1024).is_err() { return 1; }
    while let Ok(Some((tag, mut body))) = read_frame(&mut input, 1024) {
        body.extend_from_slice(args.join(",").as_bytes());
        body.extend_from_slice(&hello);
        if write_frame(&mut output, tag, &body, 1024).is_err() { break; }
    }
    ENDED.store(true, Ordering::SeqCst);
    0
}

#[test]
fn an_embedded_helper_answers_and_ends_with_the_link() -> Result<(), String> {
    assert!(embed(vec![("fly-echo", echo)]));
    assert!(embedded(Path::new("/app/lib/libfly_echo.so")).is_some());
    assert!(embedded(Path::new("/app/fly-echo.exe")).is_some());
    assert!(embedded(Path::new("/app/fly-other")).is_none());
    let mut hello = *b"!";
    let mut link = Link::spawn_begin_with_args(Path::new("/app/fly-echo"), &["a", "b"], &mut hello, 7, Duration::from_secs(5), 1024)?.wait()?;
    let answer = link.exchange(3, b"hi ", Duration::from_secs(5));
    assert_eq!(answer, Some((3, b"hi a,b!".to_vec())));
    drop(link);
    let until = Instant::now() + Duration::from_secs(5);
    while !ENDED.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ENDED.load(Ordering::SeqCst), "the helper ends when its input closes");
    Ok(())
}
