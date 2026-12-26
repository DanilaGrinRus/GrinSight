#![forbid(unsafe_code)]

use gpu_point::{
    anchor::MAX_BATCH_HEADERS,
    pack,
    resume::{pack_point, VerifiedPoint, MAX_POINT_BYTES},
    store::Store,
};
use std::{
    env,
    error::Error,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "GPU point input is oversized",
        ));
    }
    Ok(bytes)
}

fn report(point: &VerifiedPoint) {
    let tip = point.tip();
    println!(
        "Mainnet verified point {} · verified header tip {} · work {}",
        point.endpoint().height(),
        tip.height,
        tip.total_difficulty().to_num()
    );
}

fn now() -> Result<u64, std::time::SystemTimeError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, journal, receipt, context, out] if command == "pack" => {
            let journal = read(Path::new(journal), 264)?;
            let receipt = read(Path::new(receipt), gpu_point::MAX_CONTAINER_BYTES)?;
            let context = read(Path::new(context), MAX_POINT_BYTES)?;
            let receipt = pack(&journal, &receipt)?;
            let point = pack_point(&receipt, &context)?;
            let mut destination = OpenOptions::new().write(true).create_new(true).open(out)?;
            destination.write_all(&point)?;
            destination.sync_all()?;
        }
        [command, path] if command == "verify" => {
            report(&VerifiedPoint::open(&read(Path::new(path), MAX_POINT_BYTES)?)?);
        }
        [command, directory, path] if command == "install" => {
            let bytes = read(Path::new(path), MAX_POINT_BYTES)?;
            let mut store = Store::open(Path::new(directory))?;
            let timestamp = now()?;
            store.install_at(&bytes, timestamp)?;
            report(store.anchor(timestamp)?.point());
        }
        [command, directory] if command == "status" => {
            let mut store = Store::open(Path::new(directory))?;
            report(store.anchor(now()?)?.point());
        }
        [command, directory, headers @ ..] if command == "advance" && !headers.is_empty() => {
            let mut store = Store::open(Path::new(directory))?;
            let timestamp = now()?;
            let mut anchor = store.anchor(timestamp)?;
            for batch in headers.chunks(MAX_BATCH_HEADERS) {
                let bytes = batch.iter().map(|header| read(Path::new(header), fly_chain_headers::MAX_HEADER_LEN))
                    .collect::<io::Result<Vec<_>>>()?;
                anchor.append_batch(bytes.iter().map(Vec::as_slice), timestamp)?;
            }
            report(anchor.point());
        }
        _ => return Err("Use pack <journal> <receipt> <context> <new file>, verify <point>, install <directory> <point>, status <directory> or advance <directory> <headers...>".into()),
    }
    Ok(())
}
