use super::*;
const FROM: &[u8] = b"GrinSight/move/from/v1";
const TO: &[u8] = b"GrinSight/move/to/v1";

/// Old identity's authenticated proposal, not yet usable for changing a contact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveOffer {
    network: Network,
    from: Key,
    to: Key,
    time: u64,
    raw: Vec<u8>,
}

/// A countersigned, directed change of identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    offer: MoveOffer,
    raw: Vec<u8>,
}

impl Identity {
    /// Authorize only the target shown by the host after password confirmation.
    pub fn propose(&self, to: Key, time: u64) -> Result<MoveOffer> {
        key(&to)?;
        if to == self.id() || time == 0 {
            return Err("invalid move");
        }
        let mut raw = b"GSM\x01".to_vec();
        raw.push(net(self.network)?);
        raw.extend_from_slice(&self.id());
        raw.extend_from_slice(&to);
        raw.extend_from_slice(&time.to_be_bytes());
        let sig = self.sign(FROM, &raw);
        raw.extend_from_slice(&sig);
        MoveOffer::decode(&raw, self.network)
    }
    /// Accept an authenticated offer addressed to this identity only.
    pub fn countersign(&self, offer: &MoveOffer) -> Result<Move> {
        if offer.network != self.network || self.id() != offer.to {
            return Err("not the move recipient");
        }
        let mut raw = offer.raw.clone();
        let (_, body) = raw.split_last_chunk::<64>().ok_or("short offer")?;
        let sig = self.sign(TO, body);
        raw.extend_from_slice(&sig);
        Move::decode(&raw, self.network)
    }
}

impl MoveOffer {
    /// Verify before displaying the old and new IDs for approval.
    pub fn decode(raw: &[u8], network: Network) -> Result<Self> {
        let (signature, body) = raw.split_last_chunk::<64>().ok_or("short offer")?;
        let mut r = Reader(body);
        r.header(b"GSM\x01", network)?;
        let from = r.fixed()?;
        let to = r.fixed()?;
        let time = u64::from_be_bytes(r.fixed()?);
        r.finish()?;
        key(&to)?;
        if from == to || time == 0 {
            return Err("invalid move");
        }
        verify(&from, FROM, body, signature)?;
        Ok(Self {
            network,
            from,
            to,
            time,
            raw: raw.to_vec(),
        })
    }
    /// Both identities and the proposed Unix time in seconds.
    pub fn details(&self) -> (Key, Key, u64) {
        (self.from, self.to, self.time)
    }
    /// Signed proposal for the new wallet.
    pub fn bytes(&self) -> &[u8] {
        &self.raw
    }
}

impl Move {
    /// Verify both signatures on the same original body, in their distinct domains.
    pub fn decode(raw: &[u8], network: Network) -> Result<Self> {
        let (signature, first) = raw.split_last_chunk::<64>().ok_or("short move")?;
        let offer = MoveOffer::decode(first, network)?;
        let (_, body) = first.split_last_chunk::<64>().ok_or("short offer")?;
        verify(&offer.to, TO, body, signature)?;
        Ok(Self {
            offer,
            raw: raw.to_vec(),
        })
    }
    /// Verify that the accompanying new card is the exact target.
    pub fn matches(&self, card: &Card) -> bool {
        self.offer.network == card.network && self.offer.to == card.id()
    }
    /// Old and new IDs followed by issue time in seconds.
    pub fn details(&self) -> (Key, Key, u64) {
        self.offer.details()
    }
    /// Complete move record to store with the new card.
    pub fn bytes(&self) -> &[u8] {
        &self.raw
    }
}
