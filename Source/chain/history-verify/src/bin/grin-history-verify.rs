//! `grin-history-verify <file>`: check a receipt container (`GRINGP1`) or a
//! point file (`GRINPT1`, receipt plus context) and print the authenticated
//! endpoint. Exit code 0 only if every check passes.

use std::{env, fs::File, io::Read, process::ExitCode};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [path] = args.as_slice() else {
        eprintln!("usage: grin-history-verify <receipt.gsz | point.gspoint>");
        return ExitCode::from(2);
    };
    let limit = grin_history_verify::MAX_CONTAINER_BYTES as u64 + (1 << 20);
    let mut bytes = Vec::new();
    if let Err(e) = File::open(path).and_then(|f| f.take(limit + 1).read_to_end(&mut bytes)) {
        eprintln!("cannot read {}: {e}", path.to_string_lossy());
        return ExitCode::from(2);
    }

    let (endpoint, kind) = if bytes.starts_with(b"GRINPT1\0") {
        #[cfg(feature = "context")]
        match grin_history_verify::context::VerifiedPoint::open(&bytes) {
            Ok(point) => (point.endpoint().clone(), "point (receipt + context)"),
            Err(e) => {
                eprintln!("REJECTED: {e}");
                return ExitCode::FAILURE;
            }
        }
        #[cfg(not(feature = "context"))]
        {
            eprintln!("point files need the `context` feature");
            return ExitCode::from(2);
        }
    } else {
        match grin_history_verify::verify(&bytes) {
            Ok(endpoint) => (endpoint, "receipt only (context not checked)"),
            Err(e) => {
                eprintln!("REJECTED: {e}");
                return ExitCode::FAILURE;
            }
        }
    };

    println!("VALID {kind}");
    println!("image_id            {}", hex(&grin_history_verify::IMAGE_ID));
    println!("height              {}", endpoint.height());
    println!("header_hash         {}", hex(&endpoint.header_hash()));
    println!("total_work          {}", endpoint.total_work());
    println!("header_mmr_root     {}", hex(&endpoint.header_root()));
    println!("context_commitment  {}", hex(&endpoint.context_commitment()));
    ExitCode::SUCCESS
}
