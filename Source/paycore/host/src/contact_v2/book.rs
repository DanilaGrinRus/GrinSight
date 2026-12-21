use super::*;
use serde::{Deserialize, Serialize};
use sha2::Digest;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Row {
    pub(super) card: String,
    // Keep the private address when a public card omits it.
    private_address: Option<Key>,
    links: Vec<Key>,
    moves: Vec<String>,
    compared: bool,
    nostr_proven: bool,
    glaux_proven: bool,
    #[serde(default)]
    i2p_enabled: bool,
}

/// Authenticated contact state. The financial ledger and old conversations
/// keep their old keys; link lookups are additive.
#[derive(Clone)]
pub struct Book {
    pub(super) owner: Key,
    pub(super) network: Network,
    pub(super) rows: Vec<Row>,
}

/// Existing contact references obtained from the host, never the incoming card.
#[derive(Debug, Clone, Copy)]
pub struct Legacy {
    /// Historical reference for payment and message lookups.
    pub reference: Key,
    /// Saved Nostr key, if available.
    pub nostr: Option<Key>,
    /// Existing GlauxMail signing and encryption keys, if available.
    pub glaux: Option<(Key, Key)>,
    /// Existing personal destination, if available.
    pub destination: Option<Key>,
}

/// Channel evidence is independent of the six-word identity comparison.
pub enum Evidence<'a> {
    /// Public card only. Grants no automatic access to a channel.
    Public,
    /// Deliberate in-person exchange of both cards.
    MutualQr,
    /// Authenticated sender of a correlated Nostr event.
    Nostr(&'a Introduction),
}

/// Read-only view of a contact. Use the original references for history.
pub struct Person<'a> {
    /// Latest authenticated card.
    pub card: Card,
    /// Active personal destination, possibly retained from an earlier issue.
    pub destination: Option<Key>,
    /// Opaque references into the existing wallet and messenger.
    pub references: &'a [Key],
    /// Whether this identity superseded an earlier one.
    pub moved: bool,
    /// Whether both public identities have been compared by the human.
    pub checked: bool,
    /// Channel-specific eligibility, subject to the other wallet policy gates.
    pub auto_nostr: bool,
    /// Channel-specific eligibility, subject to the other wallet policy gates.
    pub auto_glaux: bool,
}

impl Row {
    fn holds(&self, network: Network, id: Key) -> Result<bool> {
        if Card::parse(&self.card, network)?.id() == id {
            return Ok(true);
        }
        for encoded in &self.moves {
            if self.movement(encoded, network)?.details().0 == id {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn movement(&self, encoded: &str, network: Network) -> Result<Move> {
        Move::decode(
            &URL_SAFE_NO_PAD
                .decode(encoded)
                .map_err(|_| "damaged move encoding")?,
            network,
        )
    }
}

impl Book {
    pub(super) fn summaries(&self, limit: usize) -> Result<Vec<serde_json::Value>> {
        self.rows.iter().take(limit).map(|row|{
            let card=Card::parse(&row.card,self.network)?;
            Ok(serde_json::json!({"id":hex::encode(card.id()),"name":card.channels().name,"serial":card.serial().to_string(),
                "checked":row.compared,"moved":!row.moves.is_empty()}))
        }).collect()
    }
    pub(super) fn routes(&self) -> Result<fly_paycore_bridge::PersonRoutes> {
        use fly_paycore_bridge::{ContactChannel, PersonRoutes};
        let mut routes = PersonRoutes::default();
        for row in &self.rows {
            let card = Card::parse(&row.card, self.network)?;
            let c = card.channels();
            for key in &row.links {
                let glaux = *key == c.signing;
                let active = if glaux {
                    row.glaux_proven || row.i2p_enabled
                } else {
                    *key == c.nostr && row.nostr_proven
                };
                if !routes.bind(
                    *key,
                    ContactChannel {
                        owner: self.owner,
                        network: net(self.network)?,
                        encryption: c.encryption,
                        destination: row.private_address,
                        i2p_only: glaux && row.i2p_enabled,
                        id: card.id(),
                        glaux,
                        active,
                        checked: row.compared,
                        moved: !row.moves.is_empty(),
                    },
                ) {
                    return Err("conflicting channel history");
                }
            }
        }
        Ok(routes)
    }

    pub(super) fn reserve_nostr(&mut self, id: Key, serial: u64) -> Result<Card> {
        let row = self.active(id)?.ok_or("unknown identity")?;
        let card = Card::parse(&row.card, self.network)?;
        if !row.nostr_proven || !row.compared || card.serial() != serial {
            return Err("review and compare this identity first");
        }
        let key = card.channels().nostr;
        if !row.links.contains(&key) {
            if self.rows.iter().any(|r| r.links.contains(&key)) {
                return Err("channel belongs to another history");
            }
            let mut next = row.clone();
            next.links.push(key);
            self.save_row(id, next)?;
        }
        Ok(card)
    }

    pub(super) fn can_enable_glaux(&self, id: Key) -> Result<bool> {
        let row = self.active(id)?.ok_or("unknown identity")?;
        Ok(row.private_address.is_some() && (row.glaux_proven || row.nostr_proven && row.compared))
    }

    pub(super) fn reserve_glaux(&mut self, id: Key, serial: u64) -> Result<Card> {
        let row = self.active(id)?.ok_or("unknown identity")?;
        let card = Card::parse(&row.card, self.network)?;
        if !self.can_enable_glaux(id)? || card.serial() != serial {
            return Err("review private GlauxMail channel first");
        }
        let key = card.channels().signing;
        let mut next = row.clone();
        if !next.links.contains(&key) {
            if self.rows.iter().any(|r| r.links.contains(&key)) {
                return Err("channel belongs to another history");
            }
            next.links.push(key);
        }
        next.i2p_enabled = true;
        self.save_row(id, next)?;
        Ok(card)
    }

    /// Recheck every signed row and chain once at the session boundary.
    pub(super) fn validate(&self) -> Result<()> {
        use std::collections::BTreeSet;
        let mut ids = BTreeSet::from([self.owner]);
        let mut channels = BTreeSet::new();
        let mut references = BTreeSet::new();
        let mut routes = std::collections::BTreeMap::new();
        for row in &self.rows {
            let card = Card::parse(&row.card, self.network)?;
            let c = card.channels();
            for key in row.links.iter().chain([&c.nostr, &c.signing]) {
                if routes
                    .insert(*key, card.id())
                    .is_some_and(|owner| owner != card.id())
                {
                    return Err("ambiguous saved channel");
                }
            }
            if !ids.insert(card.id())
                || row.card != card.link()
                || (row.i2p_enabled
                    && (row.private_address.is_none() || !row.links.contains(&c.signing)))
                || !channels.insert((0, c.nostr))
                || !channels.insert((1, c.signing))
                || !channels.insert((2, c.encryption))
                || c.grin.is_some_and(|k| !channels.insert((3, k)))
                || row
                    .private_address
                    .is_some_and(|k| !channels.insert((4, k)))
                || (c.i2p.is_some() && c.i2p != row.private_address)
                || row.links.iter().any(|key| !references.insert(*key))
            {
                return Err("invalid saved contact");
            }
            let mut expected = card.id();
            for encoded in row.moves.iter().rev() {
                let (source, target, _) = row.movement(encoded, self.network)?.details();
                if target != expected || !ids.insert(source) {
                    return Err("invalid saved move");
                }
                expected = source;
            }
        }
        Ok(())
    }

    /// Initialize in memory. The first accepted card must be durably published under the profile lease.
    pub fn new(owner: &Identity) -> Self {
        Self {
            owner: owner.id(),
            network: owner.network,
            rows: Vec::new(),
        }
    }

    /// Resolve current or former identity to the same person's history.
    /// This is NOT an authorization check for incoming messages.
    pub fn lookup(&self, id: Key) -> Result<Option<Person<'_>>> {
        for row in &self.rows {
            if row.holds(self.network, id)? {
                return Ok(Some(Person {
                    card: Card::parse(&row.card, self.network)?,
                    destination: row.private_address,
                    references: &row.links,
                    moved: !row.moves.is_empty(),
                    checked: row.compared,
                    auto_nostr: row.compared && row.nostr_proven,
                    auto_glaux: row.compared && row.glaux_proven,
                }));
            }
        }
        Ok(None)
    }

    /// Only the current identity with an authenticated channel can send data.
    pub fn incoming(&self, id: Key, channel: Key, glaux: bool) -> Result<Card> {
        let row = self.active(id)?.ok_or("unknown sender")?;
        let card = Card::parse(&row.card, self.network)?;
        let allowed = if glaux {
            row.glaux_proven && channel == card.channels.signing
        } else {
            row.nostr_proven && channel == card.channels.nostr
        };
        if !allowed {
            return Err("unconfirmed channel");
        }
        Ok(card)
    }

    /// Verify GSE inside an already authenticated outer GlauxMail envelope.
    /// Run in the same transaction as inbox admission, before any receipt.
    /// The first valid message may prove an accepted Nostr contact's second
    /// channel. A public listing or a retired identity cannot do this.
    pub fn open_glaux<'a>(
        &mut self,
        owner: &Identity,
        outer_signer: Key,
        raw: &'a [u8],
    ) -> Result<([u8; 16], &'a [u8])> {
        if self.owner != owner.id() || self.network != owner.network {
            return Err("wrong contact book");
        }
        let mut reader = Reader(raw);
        reader.header(b"GSE\x02", self.network)?;
        let source: Key = reader.fixed()?;
        for row in &mut self.rows {
            let card = Card::parse(&row.card, self.network)?;
            if card.id() != source {
                continue;
            }
            if !row.nostr_proven && !row.glaux_proven {
                return Err("unconfirmed contact");
            }
            let message = GlauxData::open(raw, owner, &card, outer_signer)?;
            row.glaux_proven = true;
            return Ok(message);
        }
        Err("unknown contact")
    }

    fn active(&self, id: Key) -> Result<Option<&Row>> {
        for row in &self.rows {
            if Card::parse(&row.card, self.network)?.id() == id {
                return Ok(Some(row));
            }
            if row.holds(self.network, id)? {
                return Err("retired identity");
            }
        }
        Ok(None)
    }

    fn check_collision(&self, card: &Card, except: Key) -> Result<()> {
        let c = &card.channels;
        if card.network != self.network || card.id() == self.owner {
            return Err("invalid contact");
        }
        for row in &self.rows {
            let other = Card::parse(&row.card, self.network)?;
            if other.id() == except {
                continue;
            }
            let o = &other.channels;
            if row.holds(self.network, card.id())?
                || c.nostr == o.nostr
                || c.signing == o.signing
                || c.signing == o.nostr
                || c.nostr == o.signing
                || row.links.contains(&c.signing)
                || row.links.contains(&c.nostr)
                || c.encryption == o.encryption
                || c.i2p.is_some() && c.i2p == row.private_address
                || c.grin.is_some() && c.grin == o.grin
            {
                return Err("contact collision");
            }
        }
        Ok(())
    }

    /// Apply a verified card on a working copy. A matching v1 row needs proof
    /// of its channel, and merging multiple rows additionally needs consent.
    pub fn accept(
        &mut self,
        card: &Card,
        evidence: Evidence<'_>,
        legacy: &[Legacy],
        merge: bool,
    ) -> Result<()> {
        let prior = self.active(card.id())?;
        self.check_collision(card, card.id())?;
        let c = &card.channels;
        let (nostr, glaux) = match evidence {
            Evidence::Public if c.i2p.is_none() => (false, false),
            Evidence::MutualQr => (true, true),
            Evidence::Nostr(event)
                if event.authenticated()
                    && event.sender() == card
                    && event.recipient() == self.owner =>
            {
                (true, false)
            }
            _ => return Err("unproven channel"),
        };
        let mut next = if let Some(row) = prior {
            let old = Card::parse(&row.card, self.network)?;
            if card.serial < old.serial {
                return Err("older card");
            }
            if card.serial == old.serial && card != &old {
                return Err("conflicting card");
            }
            let mut copy = row.clone();
            copy.nostr_proven &= c.nostr == old.channels.nostr;
            if (c.signing, c.encryption) != (old.channels.signing, old.channels.encryption) {
                copy.private_address = None;
                copy.i2p_enabled = false;
                copy.glaux_proven = false;
            }
            if c.i2p.is_some() && c.i2p != copy.private_address {
                copy.i2p_enabled = false;
                copy.glaux_proven = false;
            }
            copy
        } else {
            Row {
                card: card.link(),
                links: vec![],
                moves: vec![],
                private_address: None,
                compared: false,
                nostr_proven: false,
                glaux_proven: false,
                i2p_enabled: false,
            }
        };
        next.nostr_proven |= nostr;
        next.glaux_proven |= glaux;
        next.private_address = c.i2p.or(next.private_address);
        next.card = card.link();
        let previous = next.links.len();
        let known_nostr = legacy.iter().any(|old| old.nostr == Some(c.nostr));
        for old in legacy {
            if old.nostr == Some(c.signing) || old.glaux.is_some_and(|(key, _)| key == c.nostr) {
                return Err("contact transport conflict");
            }
            if next.links.contains(&old.reference) {
                continue;
            }
            let n = old.nostr == Some(c.nostr);
            let g = old.glaux == Some((c.signing, c.encryption));
            if !n && !g {
                if (c.i2p.is_some() && c.i2p == old.destination)
                    || old
                        .glaux
                        .is_some_and(|(a, b)| a == c.signing || b == c.encryption)
                {
                    return Err("legacy channel collision");
                }
                continue;
            }
            // A historical GlauxMail invitation authenticates both of its
            // channel keys. Linking its history after a mutual Nostr exchange
            // requires the owner's explicit choice and never grants GlauxMail
            // auto-receive or activates an address from the old invitation.
            if n && !next.nostr_proven
                || g && !(next.glaux_proven || merge && nostr && known_nostr)
                || self.rows.iter().any(|r| r.links.contains(&old.reference))
            {
                return Err("legacy proof required");
            }
            next.links.push(old.reference);
        }
        if !merge && next.links.len() > previous && (next.links.len() > 1 || prior.is_some()) {
            return Err("merge approval required");
        }
        self.save_row(card.id(), next)
    }

    fn save_row(&mut self, id: Key, row: Row) -> Result<()> {
        for old in &mut self.rows {
            if Card::parse(&old.card, self.network)?.id() == id {
                *old = row;
                return Ok(());
            }
        }
        self.rows.push(row);
        Ok(())
    }

    /// A move is indivisible. Historical references stay attached, the previous
    /// identity is retired and all comparison and channel grants are cleared.
    pub fn relocate(&mut self, movement: &Move, card: &Card, legacy: &[Legacy]) -> Result<()> {
        if !movement.matches(card) || card.network != self.network {
            return Err("move card mismatch");
        }
        let (source, target, _) = movement.details();
        let wire = URL_SAFE_NO_PAD.encode(movement.bytes());
        for row in &self.rows {
            for old in &row.moves {
                if old == &wire {
                    return Ok(());
                }
                if row.movement(old, self.network)?.details().0 == source {
                    return Err("competing move");
                }
            }
        }
        let prior = self.active(source)?.ok_or("missing move predecessor")?;
        if prior.holds(self.network, target)? {
            return Err("move cycle");
        }
        self.check_collision(card, source)?;
        for old in legacy {
            if prior.links.contains(&old.reference) {
                continue;
            }
            let c = &card.channels;
            if old.nostr == Some(c.nostr)
                || old
                    .glaux
                    .is_some_and(|(s, e)| s == c.signing || e == c.encryption)
                || old.destination.is_some() && old.destination == c.i2p
            {
                return Err("occupied legacy destination");
            }
        }
        let mut next = prior.clone();
        next.moves.push(wire);
        next.nostr_proven = false;
        next.glaux_proven = false;
        next.i2p_enabled = false;
        next.compared = false;
        next.private_address = card.channels.i2p;
        next.card = card.link();
        self.save_row(source, next)
    }

    /// Symmetric six-word comparison for THIS person, not for one channel.
    pub fn words(&self, id: Key) -> Result<Vec<String>> {
        self.active(id)?.ok_or("unknown identity")?;
        let mut ids = [id, self.owner];
        ids.sort();
        let mut digest = Sha256::new();
        digest.update(b"GrinSight/contact-check/v2\0");
        digest.update([net(self.network)?]);
        for public in ids {
            digest.update(public);
        }
        let digest = digest.finalize();
        let mut bits = digest
            .iter()
            .flat_map(|byte| (0..8u32).rev().map(move |i| (byte >> i) & 1));
        let mut words = Vec::new();
        for _ in 0..6 {
            let mut index = 0usize;
            for _ in 0..11 {
                index = (index << 1) | usize::from(bits.next().ok_or("check code")?);
            }
            words.push(
                grin_keychain::mnemonic::WORDS
                    .get(index)
                    .ok_or("word list")?
                    .clone(),
            );
        }
        Ok(words)
    }

    /// Explicit human comparison; never inferred from acceptance or a signature.
    pub fn compared(&mut self, id: Key, on: bool) -> Result<()> {
        for row in &mut self.rows {
            if Card::parse(&row.card, self.network)?.id() == id {
                row.compared = on;
                return Ok(());
            }
        }
        Err("unknown identity")
    }
}
