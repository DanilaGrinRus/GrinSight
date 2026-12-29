//! `verify-point FILE` checks a `base.gszkr` as the wallet does, without a
//! wallet and without a network. Exit code 0 only if every check passes.
use base_point::{BasePoint, IMAGE, MAX_FILE};
use std::{env, fs::File, io::Read, process::ExitCode, time::SystemTime};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn main() -> ExitCode {
    // RISC Zero refuses to check anything while this is set. Its receipts of
    // the development mode are never taken here, set or not.
    env::remove_var("RISC0_DEV_MODE");
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [path] = args.as_slice() else {
        eprintln!("usage: verify-point FILE.gszkr");
        return ExitCode::from(2);
    };
    let mut bytes = Vec::new();
    let read = File::open(path).and_then(|file| file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes));
    if let Err(error) = read {
        eprintln!("cannot read {}: {error}", path.to_string_lossy());
        return ExitCode::from(2);
    }
    let point = match BasePoint::open(&bytes) {
        Ok(point) => point,
        Err(why) => {
            eprintln!("REJECTED: {why}");
            return ExitCode::FAILURE;
        }
    };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |time| time.as_secs());
    if point.is_ahead(now) {
        eprintln!("REJECTED: the block is dated {}, later than the clock of this computer allows", point.header().timestamp);
        return ExitCode::FAILURE;
    }
    println!("VALID point");
    println!("program          {}", hex(&IMAGE));
    println!("file_sha256      {}", hex(&point.digest()));
    println!("height           {}", point.height());
    println!("header_hash      {}", hex(&point.hash()));
    println!("total_work       {}", point.work());
    println!("block_time       {}", point.header().timestamp);
    println!("kernels          {}", point.kernels().count());
    println!("unspent_outputs  {}", point.outputs().outputs().unspent());
    println!();
    println!("The program accepted a history up to this block, and its coins balance.");
    println!("Not proved, and checked by the wallet itself: that the block is on the best chain,");
    println!("old spends, and the maturity of rewards. Compare the hash with a node you trust.");
    ExitCode::SUCCESS
}
