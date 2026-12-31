use super::*;
use crate::contact_v2::GlauxData;
use age::x25519;
use bech32::{ToBase32, Variant};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use fly_paycore_bridge::{ContactChannel, PersonRoutes};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const DOMAIN: &[u8] = b"GlauxMail-v1\0";
const DATA: u8 = 1;
const RECEIPT: u8 = 2;
use fly_paycore_mailbox::GLAUX_ENVELOPE_MAGIC as MAGIC;
pub(super) const MAX_BODY: usize = fly_paycore_bridge::MAX_INCOMING_TEXT;
pub(super) const MAX_FRAME: usize = MAX_BODY + 2048;
pub(super) const LIFETIME: u64 = 900;

#[derive(Clone)]
pub(crate) struct GlauxIdentity {
    people: Arc<RwLock<PersonRoutes>>,
    signing: SigningKey,
    decryption: x25519::Identity,
    /// This wallet's own signal key, which no contact may name as its own.
    pub(super) signal: Option<[u8; 32]>,
    pub(super) storage_key: Zeroizing<[u8; 32]>,
    /// How far this device's clock is off: the other side reads the deadlines too.
    clock: Arc<fly_paycore_clock::Correction>,
}

pub(super) struct DerivedKeys {
    pub(super) signing: Zeroizing<[u8; 32]>,
    pub(super) encryption: Zeroizing<[u8; 32]>,
    pub(super) storage: Zeroizing<[u8; 32]>,
}

impl DerivedKeys {
    pub(super) fn derive(root: &[u8; 32]) -> io::Result<Self> {
        let kdf = Hkdf::<Sha256>::new(Some(b"GrinSight GlauxMail v1"), root);
        let expand = |purpose: &[u8]| {
            let mut key = Zeroizing::new([0u8; 32]);
            kdf.expand(purpose, key.as_mut())
                .map_err(|_| io::Error::other("could not derive GlauxMail keys"))?;
            Ok::<_, io::Error>(key)
        };
        Ok(Self {
            signing: expand(b"Ed25519 signing")?,
            encryption: expand(b"age X25519 encryption")?,
            storage: expand(b"local reply integrity")?,
        })
    }
}

impl GlauxIdentity {
    pub(crate) fn from_profile_root(root: &[u8; 32]) -> io::Result<Self> {
        let derivation_failed = || io::Error::other("could not derive GlauxMail keys");
        let keys = DerivedKeys::derive(root)?;
        let signing = SigningKey::from_bytes(&keys.signing);
        let encoded = Zeroizing::new(
            bech32::encode(
                "age-secret-key-",
                keys.encryption.to_base32(),
                Variant::Bech32,
            )
            .map_err(|_| derivation_failed())?,
        );
        let decryption = encoded.parse().map_err(|_| derivation_failed())?;
        Ok(Self {
            people: Arc::default(),
            signing,
            decryption,
            signal: crate::glaux::signal::keys(root).map(|keys| keys.public),
            storage_key: keys.storage,
            clock: Arc::default(),
        })
    }

    /// The chain has confirmed the time.
    pub(crate) fn note_time(&self, confirmed: u64) {
        self.clock.note(confirmed, now(), std::time::Instant::now());
    }

    /// The time deadlines are stamped and checked by.
    pub(crate) fn time(&self) -> u64 {
        self.clock.time(now(), std::time::Instant::now())
    }

    /// The same keys with a list of people of its own.
    pub(crate) fn apart(&self) -> Self {
        Self { people: Arc::default(), ..self.clone() }
    }

    pub(crate) fn public(&self) -> String {
        hex(&self.key())
    }

    pub(crate) fn set_person_routes(&self, routes: &PersonRoutes) {
        if let Ok(mut current) = self.people.write() {
            current.clone_from(routes);
        }
    }

    fn route(&self, key: &[u8; 32]) -> io::Result<Option<ContactChannel>> {
        let routes = self.people.read().map_err(|_| bad())?;
        match routes.get(key) {
            Some(c) if !c.active || !c.glaux => Err(bad()),
            c => Ok(c.cloned()),
        }
    }

    /// False for a contact whose channel is switched off for now.
    pub(crate) fn channel_open(&self, key: &[u8; 32]) -> bool {
        self.route(key).is_ok()
    }

    /// Whether the key is of a person whose card was accepted, not only of an invitation.
    pub(crate) fn is_person(&self, key: &[u8; 32]) -> bool {
        self.route(key).is_ok_and(|route| route.is_some())
    }

    pub(crate) fn accepts_peer(&self, peer: &GlauxPeer) -> bool {
        self.route(&peer.key).is_ok_and(|route| {
            route.is_none_or(|c| {
                !c.i2p_only && Self::matches(&c, &peer.recipient, peer.i2p.as_deref())
            })
        })
    }

    pub(crate) fn person_i2p(&self, key: &[u8; 32]) -> Option<GlauxPeer> {
        let route = self.route(key).ok()??;
        if !route.i2p_only {
            return None;
        }
        let label = data_encoding::BASE32_NOPAD
            .encode(&route.destination?)
            .to_ascii_lowercase();
        let peer = GlauxPeer {
            key: *key,
            recipient: bech32::encode("age", route.encryption.to_base32(), Variant::Bech32).ok()?,
            endpoint: None,
            also: Vec::new(),
            signal: None,
            i2p: Some(format!("{label}.b32.i2p")),
        };
        super::checked_contact(self, &peer).ok()?;
        Some(peer)
    }

    fn matches(route: &ContactChannel, recipient: &str, i2p: Option<&str>) -> bool {
        if route.i2p_only && i2p.is_none() {
            return false;
        }
        bech32::encode("age", route.encryption.to_base32(), Variant::Bech32)
            .is_ok_and(|expected| expected == recipient)
            && i2p.is_none_or(|actual| {
                route.destination.is_some_and(|hash| {
                    let label = data_encoding::BASE32_NOPAD
                        .encode(&hash)
                        .to_ascii_lowercase();
                    actual.strip_suffix(".b32.i2p") == Some(label.as_str())
                })
            })
    }

    pub(crate) fn sign_invite(&self, message: &[u8]) -> [u8; 64] {
        self.signing.sign(message).to_bytes()
    }
    pub(crate) fn recipient(&self) -> String {
        self.decryption.to_public().to_string()
    }
    pub(crate) fn key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    fn wrap(&self, peer: &Contact, kind: u8, deadline: u64, body: &[u8]) -> io::Result<Vec<u8>> {
        if body.len() > MAX_BODY {
            return Err(bad());
        }
        let mut plain = Zeroizing::new(Vec::with_capacity(
            body.len().checked_add(160).ok_or_else(bad)?,
        ));
        plain.extend_from_slice(DOMAIN);
        plain.push(kind);
        plain.extend_from_slice(&self.key());
        plain.extend_from_slice(&peer.verify.to_bytes());
        plain.extend_from_slice(&deadline.to_be_bytes());
        plain.extend_from_slice(body);
        let sig = self.signing.sign(&plain);
        plain.extend_from_slice(&sig.to_bytes());
        let writer = age::Encryptor::with_recipients(vec![Box::new(peer.encrypt.clone())])
            .ok_or_else(bad)?;
        let mut ciphertext = Vec::new();
        let mut stream = writer.wrap_output(&mut ciphertext).map_err(|_| bad())?;
        stream.write_all(&plain)?;
        stream.finish()?;
        Ok(ciphertext)
    }

    pub(super) fn data(&self, peer: &Contact, text: &str) -> io::Result<Envelope> {
        if text.is_empty() {
            return Err(bad());
        }
        let expires_at = self.time().saturating_add(LIFETIME);
        let cipher = if let Some(route) = self.route(&peer.verify.to_bytes())? {
            if !Self::matches(&route, &peer.encrypt.to_string(), peer.i2p.as_deref()) {
                return Err(bad());
            }
            let mut id = [0; 16];
            getrandom::getrandom(&mut id).map_err(|_| bad())?;
            let body = Zeroizing::new(
                GlauxData::seal(
                    self,
                    route.network,
                    route.owner,
                    route.id,
                    id,
                    text.as_bytes(),
                )
                .map_err(|_| bad())?,
            );
            self.wrap(peer, DATA, expires_at, &body)?
        } else {
            self.wrap(peer, DATA, expires_at, text.as_bytes())?
        };
        let event_id = hash(&cipher);
        let capacity = cipher
            .len()
            .checked_add(MAGIC.len())
            .and_then(|n| n.checked_add(32))
            .ok_or_else(bad)?;
        let mut bytes = Vec::with_capacity(capacity);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&peer.verify.to_bytes());
        bytes.extend_from_slice(&cipher);
        Ok(Envelope {
            bytes,
            event_id,
            expires_at,
        })
    }

    pub(super) fn ack(&self, peer: &Contact, id: &[u8; 32], deadline: u64) -> io::Result<Vec<u8>> {
        self.wrap(peer, RECEIPT, deadline, id)
    }

    pub(super) fn open(
        &self,
        peers: &Contacts,
        ciphertext: &[u8],
        receipt: bool,
    ) -> io::Result<Opened> {
        self.open_at(peers, ciphertext, receipt, self.time())
    }
    pub(super) fn open_at(
        &self,
        peers: &Contacts,
        ciphertext: &[u8],
        receipt: bool,
        time: u64,
    ) -> io::Result<Opened> {
        let mail = self.authenticate_inner(ciphertext, receipt, Some(peers))?;
        if mail.deadline <= time || mail.deadline > time.saturating_add(LIFETIME + 120) {
            return Err(bad());
        }
        Ok(mail)
    }
    #[cfg(test)]
    pub(super) fn data_at(
        &self,
        peer: &Contact,
        deadline: u64,
        bytes: &[u8],
    ) -> io::Result<Vec<u8>> {
        self.wrap(peer, DATA, deadline, bytes)
    }

    // An already admitted record still has to authenticate completely, but the
    // expiry on the wire is an admission deadline, not an inbox retention period.
    pub(super) fn authenticate(&self, ciphertext: &[u8], receipt: bool) -> io::Result<Opened> {
        self.authenticate_inner(ciphertext, receipt, None)
    }
    fn authenticate_inner(
        &self,
        ciphertext: &[u8],
        receipt: bool,
        allowed: Option<&Contacts>,
    ) -> io::Result<Opened> {
        // age 0.8 appends an inert grease stanza after the real X25519 entry.
        // Bound its header before decryption and perform at most one key trial.
        const START: &[u8] = b"age-encryption.org/v1\n-> X25519 ";
        let header = ciphertext.get(..1024).unwrap_or(ciphertext);
        let mac = header
            .windows(5)
            .position(|window| window == b"\n--- ")
            .ok_or_else(bad)?;
        let stanza_lines = header
            .get(..mac)
            .ok_or_else(bad)?
            .split(|c| *c == b'\n')
            .filter(|line| line.starts_with(b"-> "))
            .collect::<Vec<_>>();
        if !header.starts_with(START)
            || stanza_lines.len() > 2
            || stanza_lines
                .get(1)
                .is_some_and(|s| s.starts_with(b"-> X25519 ") || s.starts_with(b"-> scrypt "))
        {
            return Err(bad());
        }
        let age::Decryptor::Recipients(d) = age::Decryptor::new(ciphertext).map_err(|_| bad())?
        else {
            return Err(bad());
        };
        let reader = d
            .decrypt(std::iter::once(&self.decryption as &dyn age::Identity))
            .map_err(|_| bad())?;
        let mut plain = Zeroizing::new(Vec::new());
        reader
            .take((MAX_FRAME + 1) as u64)
            .read_to_end(&mut plain)?;
        if plain.len() > MAX_FRAME {
            return Err(bad());
        }
        let (signed, sig) = plain
            .split_at_checked(plain.len().checked_sub(64).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        let rest = signed.strip_prefix(DOMAIN).ok_or_else(bad)?;
        let (kind, bytes) = rest.split_first().ok_or_else(bad)?;
        if *kind != if receipt { RECEIPT } else { DATA } {
            return Err(bad());
        }
        let (sender, bytes) = bytes.split_first_chunk::<32>().ok_or_else(bad)?;
        let (to, bytes) = bytes.split_first_chunk::<32>().ok_or_else(bad)?;
        let (expires, body) = bytes.split_first_chunk::<8>().ok_or_else(bad)?;

        let deadline = u64::from_be_bytes(*expires);
        if to != &self.key()
            || body.is_empty()
            || body.len() > MAX_BODY
            || (receipt && body.len() != 32)
        {
            return Err(bad());
        }
        if allowed.is_some_and(|peers| !peers.contains_key(sender)) {
            return Err(bad());
        }
        let signer = VerifyingKey::from_bytes(sender).map_err(|_| bad())?;
        if signer.is_weak() {
            return Err(bad());
        }
        signer
            .verify_strict(signed, &Signature::from_slice(sig).map_err(|_| bad())?)
            .map_err(|_| bad())?;
        // A receipt is bound to the hash of the encrypted envelope. Retain
        // previously admitted v1 inbox entries; enforce v2 on every new frame.
        // A stored v2 entry was bound to its contact on admission. The channel
        // can be switched off or moved later, which does not damage the entry.
        let body = if receipt || (allowed.is_none() && !body.starts_with(b"GSE\x02")) {
            body
        } else if allowed.is_none() {
            GlauxData::admitted(body, *sender).map_err(|_| bad())?
        } else if let Some(route) = self.route(sender)? {
            GlauxData::authenticate(body, route.network, route.id, route.owner, *sender)
                .map_err(|_| bad())?
                .1
        } else if body.starts_with(b"GSE\x02") {
            return Err(bad());
        } else {
            body
        };
        Ok(Opened {
            from: *sender,
            deadline,
            body: Zeroizing::new(body.to_vec()),
        })
    }
}

pub(super) struct Contact {
    pub revoked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub signal: Option<[u8; 32]>,
    pub verify: VerifyingKey,
    pub encrypt: x25519::Recipient,
    pub endpoint: Option<SocketAddr>,
    pub i2p: Option<String>,
    /// More signed addresses of the same contact, tried after the first.
    pub also: Vec<SocketAddr>,
}
pub(super) type Contacts = BTreeMap<[u8; 32], Contact>;
pub(super) struct Opened {
    pub from: [u8; 32],
    pub deadline: u64,
    pub body: Zeroizing<Vec<u8>>,
}
pub(super) fn hash(cipher: &[u8]) -> [u8; 32] {
    Sha256::digest(cipher).into()
}
pub(super) fn destination(e: &Envelope) -> io::Result<(&[u8; 32], &[u8])> {
    let (to, cipher) = e
        .bytes
        .strip_prefix(MAGIC)
        .and_then(|b| b.split_first_chunk::<32>())
        .ok_or_else(bad)?;
    if cipher.len() > MAX_FRAME || hash(cipher) != e.event_id {
        return Err(bad());
    }
    Ok((to, cipher))
}
