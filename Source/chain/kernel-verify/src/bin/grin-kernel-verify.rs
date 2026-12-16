//! grin-kernel-verify <kernel point file or receipt container>
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
    time::Instant,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn main() -> ExitCode {
    let Some(path) = env::args().nth(1) else {
        eprintln!("usage: grin-kernel-verify <kernel point file or receipt container>");
        return ExitCode::from(2);
    };
    let bytes = match fs::File::open(&path).and_then(|file| {
        let mut bytes = Vec::new();
        let max = grin_kernel_verify::MAX_POINT_BYTES;
        if !file.metadata()?.is_file() || file.metadata()?.len() > max as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid kernel file",
            ));
        }
        file.take(max as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "kernel file too large",
            ));
        }
        Ok(bytes)
    }) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("{path}: {error}");
            return ExitCode::from(2);
        }
    };
    let start = Instant::now();
    let (kind, result) = if bytes.starts_with(b"GRINKPT1") {
        (
            "point (receipt + peaks)",
            grin_kernel_verify::open_point(&bytes).map(|point| point.kernels),
        )
    } else {
        ("receipt", grin_kernel_verify::verify(&bytes))
    };
    match result {
        Ok(kernels) => {
            println!("VALID kernel {kind}");
            println!("image_id   {}", hex(&grin_kernel_verify::JOIN_IMAGE));
            println!("kernels    {}", kernels.kernels());
            println!("mmr_root   {}", hex(&kernels.root()));
            println!("excess_sum {}", hex(&kernels.sum()));
            println!("verify_ms  {:.1}", start.elapsed().as_secs_f64() * 1000.0);
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("INVALID: {error}");
            ExitCode::FAILURE
        }
    }
}
