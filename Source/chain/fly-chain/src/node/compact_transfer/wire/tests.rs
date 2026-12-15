use super::*;

fn listener() -> io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", 0))
}

fn accept(listener: &TcpListener) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let start = Instant::now();
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false)?;
                return Ok(socket);
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock && start.elapsed() < WAIT => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(err) => return Err(err),
        }
    }
}

#[test]
fn resume_after_bad_part_reject_another_bundle_and_preserve_verified_prefix() -> io::Result<()> {
    let a = listener()?;
    let b = listener()?;
    let c = listener()?;
    let sources = [a.local_addr()?, b.local_addr()?, c.local_addr()?];
    let context = [3; 38];
    let bytes = vec![11; PART * 2 + 61];
    let mut damaged = Bundle::new(&context, bytes.clone())?;
    *damaged.payload.get_mut(PART).ok_or_else(invalid)? ^= 1;
    let other = Bundle::new(&context, vec![1; PART * 2 + 61])?;
    let exact = Bundle::new(&context, bytes.clone())?;
    let stop = AtomicBool::new(false);
    thread::scope(|scope| -> io::Result<()> {
        let handle = scope.spawn(|| -> io::Result<()> {
            let mut budget = MAX_UPLOAD;
            let _ = damaged.respond(accept(&a)?, &stop, &mut budget);
            assert!(other.respond(accept(&b)?, &stop, &mut budget).is_err());
            let socket = accept(&c)?;
            let previous = budget;
            exact.respond(socket, &stop, &mut budget)?;
            assert_eq!(
                previous.saturating_sub(budget),
                exact.manifest.len().saturating_add(PART).saturating_add(61)
            );
            Ok(())
        });
        let out = fetch(&Route::Native, &sources, &context, &stop)?;
        assert_eq!(out, bytes);
        handle.join().map_err(|_| invalid())?
    })
}

#[test]
fn cancellation_eof_overflow_and_disappearance_leave_no_accepted_bytes() -> io::Result<()> {
    let context = [9; 38];
    let stop = AtomicBool::new(true);
    assert!(fetch(&Route::Native, &[], &context, &stop).is_err());
    let address = listener()?.local_addr()?;
    assert!(fetch(&Route::Native, &[address], &context, &stop).is_err());
    stop.store(false, Ordering::Release);
    assert!(fetch(&Route::Native, &[address], &context, &stop).is_err());
    for case in 0..5 {
        let endpoint = listener()?;
        let addr = endpoint.local_addr()?;
        thread::scope(|scope| -> io::Result<()> {
            let task = scope.spawn(|| -> io::Result<()> {
                let mut socket = accept(&endpoint)?;
                configure(&socket)?;
                let mut request = [0; 74];
                socket.read_exact(&mut request)?;
                let value = Bundle::new(&context, vec![7; 8])?;
                let mut body = value.manifest;
                body.extend_from_slice(&value.payload);
                match case {
                    0 => body.push(0),
                    1 => body.truncate(40),
                    2 => body.get_mut(38..42).ok_or_else(invalid)?.fill(255),
                    3 => *body.get_mut(5).ok_or_else(invalid)? ^= 1,
                    _ => *body.last_mut().ok_or_else(invalid)? ^= 1,
                }
                socket.write_all(&body)
            });
            assert!(fetch(&Route::Native, &[addr], &context, &stop).is_err());
            task.join().map_err(|_| invalid())?
        })?;
    }
    Ok(())
}
