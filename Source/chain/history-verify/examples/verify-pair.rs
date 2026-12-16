//! Offline consistency check of two native GrinSight Mainnet checkpoints.
//! This program neither updates the wallet nor changes its trust anchors.
#![forbid(unsafe_code)]
use grin_core::{core::hash::Hash, ser::PMMRIndexHashable};
use grin_history_verify::context::{VerifiedPoint, MAX_POINT_BYTES};
use grin_kernel_verify::open_point;
use std::{env, fs, io::Read, path::Path, process::ExitCode};

fn read(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    f.take((max + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err("size limit exceeded".into());
    }
    Ok(bytes)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn verify(hp: &[u8], kp: &[u8]) -> Result<String, String> {
    let headers = VerifiedPoint::open(hp).map_err(|e| format!("M3: {e}"))?;
    let point = open_point(kp).map_err(|e| format!("M5: {e:?}"))?;
    let tip = headers.tip();
    let n = point.kernels.kernels();
    if n == 0 || n > u64::MAX / 2 {
        return Err("invalid kernel count".into());
    }
    let size = 2 * n - u64::from(n.count_ones());
    if size != tip.kernel_mmr_size {
        return Err("different kernel MMR sizes".into());
    }
    if point.kernels.root() != tip.kernel_root.as_bytes() {
        return Err("different kernel roots".into());
    }
    // Independent of the wallet's PMMR builder. Bag the peaks from
    // the right at the end position, as in the Grin kernel PMMR.
    let root = point
        .peaks
        .iter()
        .rev()
        .map(|p| Hash::from_vec(p))
        .reduce(|right, left| (left, right).hash_with_index(size));
    if point.peaks.len() != n.count_ones() as usize || root != Some(tip.kernel_root) {
        return Err("kernel peaks do not reconstruct the header root".into());
    }
    let peaks = point.peaks.len();
    Ok(format!("VALID Grin Mainnet M3 + M5\npeaks_checked={peaks}\nheight={}\nblock_hash={}\nkernels={n}\nkernel_mmr_size={size}\nkernel_root={}\nexcess_sum={}\nheader_image={}\nkernel_image={}",
       tip.height,hex(&headers.endpoint().header_hash()),hex(&point.kernels.root()),hex(&point.kernels.sum()),
       hex(&grin_history_verify::IMAGE_ID),hex(&grin_kernel_verify::JOIN_IMAGE)))
}
fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err("usage: grinsight-verify-m3m5 HEADERS.gsz KERNELS.gskpoint".into());
    }
    let h = read(Path::new(&args[0]), MAX_POINT_BYTES)?;
    let k = read(Path::new(&args[1]), grin_kernel_verify::MAX_POINT_BYTES)?;
    println!("{}", verify(&h, &k)?);
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Rejected: {e}");
            ExitCode::FAILURE
        }
    }
}
