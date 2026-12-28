//! iOS: a helper built into the program is spoken to as its
//! process would be, and ends when the link lets go of it.
use fly_paycore_pipe_link::{embed, embedded, read_frame, read_hello, write_frame, write_ready, HelperStop, Link};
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

static STOPPED: AtomicBool = AtomicBool::new(false);

/// A start that would take minutes, as the first way into Tor can.
fn slow(_: Vec<String>, _: Box<dyn Read + Send>, _: Box<dyn Write + Send>) -> u8 {
    let until = Instant::now() + Duration::from_secs(60);
    while !HelperStop::stopped() && Instant::now() < until { std::thread::sleep(Duration::from_millis(5)); }
    STOPPED.store(HelperStop::stopped(), Ordering::SeqCst);
    2
}

#[test]
fn an_embedded_helper_answers_and_ends_with_the_link() -> Result<(), String> {
    assert!(embed(vec![("fly-echo", echo), ("fly-slow", slow)]));
    assert!(embedded(Path::new("/app/lib/libfly_echo.so")).is_some());
    assert!(embedded(Path::new("/app/fly-echo.exe")).is_some());
    assert!(embedded(Path::new("/app/fly-other")).is_none());
    let mut hello = *b"!";
    let mut link = Link::spawn_begin_with_args(Path::new("/app/fly-echo"), &["a", "b"], &mut hello, 7, Duration::from_secs(5), 1024)?.wait()?;
    let answer = link.exchange(3, b"hi ", Duration::from_secs(5));
    assert_eq!(answer, Some((3, b"hi a,b!".to_vec())));
    drop(link);
    // the next one of its kind can start: the files of this one are free
    assert!(ENDED.load(Ordering::SeqCst), "the link has waited for the helper");

    // one that never becomes ready is told to stop, as a process is killed
    let mut hello = *b"!";
    let starting = Link::spawn_begin(Path::new("/app/fly-slow"), &mut hello, 7, Duration::from_secs(60), 1024)?;
    let began = Instant::now();
    drop(starting);
    assert!(STOPPED.load(Ordering::SeqCst) && began.elapsed() < Duration::from_secs(4));
    Ok(())
}
