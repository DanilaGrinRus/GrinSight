//! Address-authenticated requests use ordinary Grin S1/S2/S3 for the payment.
use super::*;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

pub const REQUEST_PREFIX: &str = "GRINSIGHT-REQUEST-1:";
pub const ANSWER_PREFIX: &str = "GRINSIGHT-REQUEST-S1-1:";
const REQUEST_BYTES: usize = 1 + 32 + 16 + 8 + 32 + 32 + 64;
const INVALID: CoreError = CoreError::BadSlate("invalid payment request");
const WRONG_PARTY: CoreError = CoreError::Refused("payment request names another wallet");

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub id: [u8; 32],
    pub text: String,
    signature: String,
}

struct Request {
    id: [u8; 32],
    amount: u64,
    issuer: [u8; 32],
    payer: [u8; 32],
}

pub struct Review {
    pub id: [u8; 32],
    pub address: String,
    pub amount: u64,
    pub fee: u64,
    pub paid_op: Option<OpId>,
}

fn unpack(text: &str, limit: usize) -> Result<Vec<u8>, CoreError> {
    if text.len() > limit.saturating_mul(2) || text.len() % 2 != 0 {
        return Err(INVALID);
    }
    fn digit(b: u8) -> Result<u8, CoreError> {
        match b {
            b'0'..=b'9' => Ok(b.saturating_sub(b'0')),
            b'a'..=b'f' => Ok(b.saturating_sub(b'a').saturating_add(10)),
            _ => Err(INVALID),
        }
    }
    text.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let [hi, lo] = pair else { return Err(INVALID) };
            Ok((digit(*hi)? << 4) | digit(*lo)?)
        })
        .collect()
}

fn take<const N: usize>(cursor: &mut &[u8]) -> Result<[u8; N], CoreError> {
    let (data, rest) = cursor.split_first_chunk::<N>().ok_or(INVALID)?;
    *cursor = rest;
    Ok(*data)
}

fn public(bytes: &[u8; 32]) -> Result<VerifyingKey, CoreError> {
    let key = VerifyingKey::from_bytes(bytes).map_err(|_| INVALID)?;
    if key.is_weak() {
        return Err(INVALID);
    }
    Ok(key)
}

fn signed(domain: &str, bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(bytes);
    hasher.finalize().into()
}

fn response_digest(id: &[u8; 32], s1: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(ANSWER_PREFIX.as_bytes());
    hasher.update(id);
    hasher.update(s1);
    hasher.finalize().into()
}

fn terms(amount: u64) -> SendTerms {
    SendTerms {
        entered: amount,
        pricing: SendPricing::default(),
        chosen: None,
    }
}

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    fn hrp(&self) -> &'static str {
        if self.network == 1 {
            "grin"
        } else {
            "tgrin"
        }
    }

    /// The address to give away.
    pub fn receive_addresses(&self) -> Result<([u8; 32], String), CoreError> {
        self.may_receive()?;
        let key = self.receive_address()?;
        Ok((key, bech32_encode(self.hrp(), &key)?))
    }

    fn read_request(&self, text: &str) -> Result<Request, CoreError> {
        let data = unpack(
            text.strip_prefix(REQUEST_PREFIX).ok_or(INVALID)?,
            REQUEST_BYTES,
        )?;
        let (body, sig) = data.split_last_chunk::<64>().ok_or(INVALID)?;
        let mut raw = body;
        let [network] = take(&mut raw)?;
        let genesis = take::<32>(&mut raw)?;
        let _salt = take::<16>(&mut raw)?;
        let amount = u64::from_be_bytes(take(&mut raw)?);
        let issuer = take(&mut raw)?;
        let payer = take(&mut raw)?;
        if !raw.is_empty() || amount == 0 || issuer == payer {
            return Err(INVALID);
        }
        if network != self.network || genesis != self.genesis {
            return Err(CoreError::Refused("payment request is for another network"));
        }
        public(&payer)?;
        let id = signed(REQUEST_PREFIX, body);
        public(&issuer)?
            .verify_strict(&id, &Signature::from_bytes(sig))
            .map_err(|_| INVALID)?;
        Ok(Request {
            id,
            issuer,
            payer,
            amount,
        })
    }

    pub fn request_issue(&self, amount: u64, payer: &str) -> Result<(String, [u8; 32]), CoreError> {
        self.may_receive()?;
        let payer = *bech32_decode(self.hrp(), payer)?;
        public(&payer)?;
        let signer = SigningKey::from_bytes(&*self.address_secret()?);
        let issuer = signer.verifying_key().to_bytes();
        if amount == 0 || payer == issuer {
            return Err(INVALID);
        }
        let body = [
            &[self.network][..],
            &self.genesis,
            &random16()?,
            &amount.to_be_bytes(),
            &issuer,
            &payer,
        ]
        .concat();
        let id = signed(REQUEST_PREFIX, &body);
        let sig = signer.sign(&id);
        Ok((
            format!(
                "{REQUEST_PREFIX}{}{}",
                state::hex(&body),
                state::hex(&sig.to_bytes())
            ),
            id,
        ))
    }

    fn payer_request(&self, text: &str) -> Result<Request, CoreError> {
        let req = self.read_request(text)?;
        if req.payer != self.receive_address()? {
            return Err(WRONG_PARTY);
        }
        Ok(req)
    }

    fn request_send(&self, id: &[u8; 32]) -> Option<&SendRec> {
        self.st
            .sends
            .values()
            .find(|s| s.request.as_ref().is_some_and(|request| &request.id == id))
    }

    pub fn send_request_id(&self, op: &OpId) -> Option<[u8; 32]> {
        Some(self.st.sends.get(&state::hex(op))?.request.as_ref()?.id)
    }

    pub fn incoming_request_id(&self, slate_id: &SlateId) -> Option<[u8; 32]> {
        self.st.drafts.get(&state::hex(slate_id))?.request_id
    }

    pub fn request_review(&self, text: &str) -> Result<Review, CoreError> {
        let req = self.payer_request(text)?;
        let (paid_op, fee) = match self.request_send(&req.id) {
            Some(s) => (Some(s.op), s.fee),
            None => (None, self.send_quote(&terms(req.amount))?.fee),
        };
        Ok(Review {
            id: req.id,
            address: bech32_encode(self.hrp(), &req.issuer)?,
            amount: req.amount,
            fee,
            paid_op,
        })
    }

    pub fn request_pay(
        &mut self,
        text: &str,
        max_amount: u64,
        max_fee: u64,
        selected: Option<(u64, [u8; 32])>,
        still_current: impl FnOnce() -> bool,
    ) -> Result<(OpId, String, [u8; 32]), CoreError> {
        let req = self.payer_request(text)?;
        if req.amount > max_amount {
            return Err(CoreError::Refused("request exceeds the approved amount"));
        }
        let op = if let Some(rec) = self.request_send(&req.id) {
            if rec.fee > max_fee {
                return Err(CoreError::Refused("request exceeds the approved fee"));
            }
            rec.op
        } else {
            self.require_signing_tip(selected)?;
            let terms = terms(req.amount);
            let quote = self.send_quote(&terms)?;
            if quote.fee > max_fee {
                return Err(CoreError::Refused("request exceeds the approved fee"));
            }
            Self::require_current(still_current)?;
            let prepared = self.prepare(
                req.amount,
                0,
                How {
                    request: Some((req.id, text.to_owned())),
                    pricing: Some(terms.pricing),
                    expected: Some((req.amount, quote.fee)),
                    proof_to: Some(req.issuer),
                    ..How::default()
                },
            )?;
            prepared.op
        };
        let answer = self
            .request_answer_for_send(&op)?
            .ok_or(CoreError::Corrupt)?;
        Ok((op, answer, req.id))
    }

    pub(super) fn bind_request(
        &self,
        id: [u8; 32],
        text: String,
        s1: &[u8],
    ) -> Result<Binding, CoreError> {
        let signer = SigningKey::from_bytes(&*self.address_secret()?);
        let signature = state::hex(&signer.sign(&response_digest(&id, s1)).to_bytes());
        Ok(Binding {
            id,
            text,
            signature,
        })
    }

    pub fn request_answer_for_send(&self, op: &OpId) -> Result<Option<String>, CoreError> {
        let rec = self
            .st
            .sends
            .get(&state::hex(op))
            .ok_or(CoreError::NotFound)?;
        let Some(request) = &rec.request else {
            return Ok(None);
        };
        Ok(Some(format!(
            "{ANSWER_PREFIX}{}:{}:{}",
            request.text,
            request.signature,
            state::hex(&rec.s1)
        )))
    }

    pub fn request_receive(
        &mut self,
        text: &str,
        now: Option<u64>,
    ) -> Result<(Vec<u8>, [u8; 32]), CoreError> {
        let body = text.strip_prefix(ANSWER_PREFIX).ok_or(INVALID)?;
        if body.len() > 2 * MAX_SLATE_LEN + 2 * REQUEST_BYTES + 160 {
            return Err(INVALID);
        }
        let mut parts = body.rsplitn(3, ':');
        let s1 = unpack(parts.next().ok_or(INVALID)?, MAX_SLATE_LEN)?;
        let sig = unpack(parts.next().ok_or(INVALID)?, 64)?;
        let req = self.read_request(parts.next().ok_or(INVALID)?)?;
        if req.issuer != self.receive_address()? {
            return Err(WRONG_PARTY);
        }
        let signature = Signature::from_slice(&sig).map_err(|_| INVALID)?;
        public(&req.payer)?
            .verify_strict(&response_digest(&req.id, &s1), &signature)
            .map_err(|_| INVALID)?;
        let parsed = slates::parse_s1(&s1, self.tip_height())?;
        let proof = parsed.slate.payment_proof.as_ref().ok_or(INVALID)?;
        if parsed.amount != req.amount
            || proof.sender_address.to_bytes() != req.payer
            || proof.receiver_address.to_bytes() != req.issuer
            || proof.receiver_signature.is_some()
        {
            return Err(INVALID);
        }
        Ok((
            self.receive_parsed_draft(&s1, parsed, now, Some(req.id))?,
            req.id,
        ))
    }
}
