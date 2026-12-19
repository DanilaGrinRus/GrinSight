use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Permit {
    pub epoch: String,
    pub handle: String,
    pub code: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cards {
    personal: Option<Record>,
    public: Option<Record>,
    pub(super) invitation: Option<Permit>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    signed: String,
    personal: bool,
    i2p: bool,
    grin: bool,
}

impl Cards {
    pub(super) fn empty(&self) -> bool {
        self.personal.is_none() && self.public.is_none()
    }
    pub(super) fn put(&mut self, card: &Card, audience: Audience) {
        let record = Record {
            signed: card.link(),
            personal: audience == Audience::Personal,
            i2p: card.channels().i2p.is_some(),
            grin: card.channels().grin.is_some(),
        };
        if record.personal {
            self.personal = Some(record);
            self.invitation = None;
        } else {
            self.public = Some(record);
        }
    }
    pub(super) fn get(
        &self,
        personal: bool,
        network: Network,
        owner: Key,
        last: u64,
    ) -> Result<Option<Card>> {
        let entry = if personal {
            &self.personal
        } else {
            &self.public
        };
        let Some(entry) = entry else { return Ok(None) };
        let card = Card::parse(&entry.signed, network)?;
        let c = card.channels();
        if entry.personal != personal
            || card.id() != owner
            || card.serial() > last
            || entry.i2p != c.i2p.is_some()
            || entry.grin != c.grin.is_some()
            || (!personal && entry.i2p)
            || card.link() != entry.signed
        {
            return Err("invalid saved presentation");
        }
        Ok(Some(card))
    }
    pub(super) fn validate(&self, network: Network, owner: Key, last: u64) -> Result<()> {
        let personal = self.get(true, network, owner, last)?;
        let public = self.get(false, network, owner, last)?;
        if let Some(pair) = &self.invitation {
            if personal.is_none()
                || [&pair.epoch, &pair.handle, &pair.code].iter().any(|s| {
                    s.len() != 32
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
            {
                return Err("invalid saved invitation");
            }
        }
        if matches!((&personal,&public), (Some(a),Some(b)) if a.serial()==b.serial()) {
            return Err("duplicate presentation serial");
        }
        Ok(())
    }
}
