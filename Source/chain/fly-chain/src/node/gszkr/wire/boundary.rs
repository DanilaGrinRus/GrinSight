//! Optional GSZKR v2 request for right siblings of a pruned PMMR node.
//! The response is correlated to one request, never authenticated here.
//! Its caller must reconstruct both spent parents and both archive roots.
use super::*;
use grin_core::core::hash::Hash;

#[cfg(test)]
mod tests;

pub(super) const BOUNDARY: u8 = 0x62;
const REQUEST_BYTES: u64 = 111;
const REPLY_PREFIX: u64 = 39;
const MAX_REPLY: u64 = 1767;
const MAX_LEAVES: u64 = 1 << 27;

/// Untrusted, position-ordered hints. Counts exclude the ordinary catalog.
#[derive(Debug)]
pub(in crate::node) struct BoundaryReply {
    pub(in crate::node) outputs: Vec<Hash>,
    pub(in crate::node) proofs: Vec<Hash>,
    pub(in crate::node) sent: u64,
    pub(in crate::node) received: u64,
}

fn steps(n: u64, left: u64, end: u64) -> io::Result<u64> {
    if (left, end) == (n, n) {
        return Ok(0);
    }
    let width = end.saturating_sub(left);
    if !(left < n && n < end && end <= MAX_LEAVES)
        || !width.is_power_of_two()
        || !left.is_multiple_of(width)
    {
        return Err(invalid("GSZKR invalid boundary"));
    }
    let mut i = n;
    for depth in 1..=27 {
        let w = 1_u64
            .checked_shl(i.trailing_zeros())
            .ok_or_else(|| invalid("GSZKR step"))?;
        i = i
            .checked_add(w)
            .filter(|v| *v <= end)
            .ok_or_else(|| invalid("GSZKR step"))?;
        if i == end {
            return Ok(depth);
        }
    }
    Err(invalid("GSZKR boundary depth"))
}

struct Shape {
    outputs: u64,
    proofs: u64,
    bytes: u64,
}

impl Shape {
    fn checked([n, lo, so, lp, sp]: [u64; 5]) -> io::Result<Self> {
        let outputs = steps(n, lo, so)?;
        let proofs = steps(n, lp, sp)?;
        let bytes = outputs
            .checked_add(proofs)
            .and_then(|count| count.checked_mul(32))
            .and_then(|payload| payload.checked_add(REPLY_PREFIX))
            .filter(|bytes| *bytes > REPLY_PREFIX && *bytes <= MAX_REPLY)
            .ok_or_else(|| invalid("GSZKR boundary length"))?;
        Ok(Self {
            outputs,
            proofs,
            bytes,
        })
    }

    // The first i and each lowbit step are the same for both trees, so the
    // shorter walk is an exact prefix. There are no remote length fields.
    fn read(&self, stream: &mut impl Read, request: &[u8]) -> io::Result<BoundaryReply> {
        let expected: [u8; 32] = Sha256::digest(request).into();
        if fixed::<32>(stream)? != expected {
            return Err(invalid("GSZKR wrong boundary request"));
        }
        let mut outputs = Vec::new();
        let mut proofs = Vec::new();
        for step in 0..self.outputs.max(self.proofs) {
            if step < self.outputs {
                outputs.push(Hash::from_vec(&fixed::<32>(stream)?));
            }
            if step < self.proofs {
                proofs.push(Hash::from_vec(&fixed::<32>(stream)?));
            }
        }
        Ok(BoundaryReply {
            outputs,
            proofs,
            sent: REQUEST_BYTES,
            received: self.bytes,
        })
    }
}

/// One caller-approved route and endpoint. No v1 fallback, retries or
/// automatic discovery. Unsupported requests may be closed without a reply.
pub(in crate::node) fn fetch_boundary(
    source: &str,
    context: [u8; 32],
    coords: [u64; 5],
    dial: impl FnMut(&str, Duration) -> io::Result<TcpStream>,
    stop: &AtomicBool,
    traffic: &Traffic,
    end: Instant,
) -> io::Result<BoundaryReply> {
    let shape = Shape::checked(coords)?;
    if context == [0; 32] {
        return Err(invalid("GSZKR empty boundary context"));
    }
    let _slot = traffic.acquire_download()?;
    let mut peer = Peer {
        source,
        dial,
        stop,
        traffic,
        end,
    };
    let offer = peer.catalog(Version::V2)?;
    let mut request = Version::V2.header(BOUNDARY);
    request.extend(offer.id);
    request.extend(context);
    for value in coords {
        request.extend(value.to_be_bytes());
    }
    let mut response = peer.exchange(Version::V2, BOUNDARY, &request)?;
    let reply = shape.read(&mut response, &request)?;
    response.eof()?;
    check(stop, end)?;
    Ok(reply)
}
