//! Writes `points/main.hints` from the sampled proof of history of mainnet:
//! the last header of each of its 420 answers and the point itself.
//! Run by `Source/tools-release/make-genesis-hints.ps1`.
use fly_chain_headers::{baked_point, checkpoint, hash_bytes, hints, proof, Net};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let destination = std::env::args_os().nth(1).ok_or("give the file to write")?;
    let net = Net::Main;
    net.enter();
    let start = checkpoint::check(baked_point(net).ok_or("no built-in point")?.record, net).map_err(|_| "the built-in point does not pass its check")?;
    let samples = proof::read(proof::baked_history(net).ok_or("built without history-proof")?, net).ok_or("the proof of history cannot be read")?;
    if hash_bytes(&samples.point) != start.hash() || samples.point.height != start.height() {
        return Err("the proof of history is for another point".into());
    }
    let mut pairs = vec![(start.height(), start.hash())];
    for answer in &samples.answers {
        let header = answer.run.last().ok_or("an empty answer")?;
        if header.height > 0 && header.height < start.height() {
            pairs.push((header.height, hash_bytes(header)));
        }
    }
    let raw = hints::write(pairs);
    let count = hints::read(&raw).ok_or("the hints do not read back")?.len();
    std::fs::write(&destination, &raw)?;
    println!("{count} hints, {} bytes", raw.len());
    Ok(())
}
