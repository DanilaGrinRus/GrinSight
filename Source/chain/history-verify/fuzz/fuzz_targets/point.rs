#![no_main]
//! Any input either fails cleanly or yields the endpoint of the real point.
//! Run: cargo +nightly fuzz run point -- -max_len=262144
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = grin_history_verify::verify(data);
    let _ = grin_history_verify::context::VerifiedPoint::open(data);
});
