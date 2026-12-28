//! Portable, archival projection of the journal. No transaction may be replayed
//! from this representation. Neither signed transactions nor delivery envelopes
//! or wallet key material are serialized by it.

mod changes;
mod collect;
mod restore;
mod validate;

use serde::{Deserialize, Deserializer, Serialize};
use zeroize::Zeroize;

const INVALID: &str = "invalid:wallet";

// Optional values are explicit nulls. A missing field is a broken transfer.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletSnapshot {
    pub address: String,
    #[serde(deserialize_with = "present")]
    pub nostr: Option<Nostr>,
    pub contacts: Vec<Contact>,
    pub contact_links: Vec<Link>,
    pub messages: Vec<Message>,
    pub groups: Vec<Group>,
    pub payments: Vec<Payment>,
    pub unrecorded: Vec<FoundOutput>,
    pub kept: Vec<String>,
    /// The owner switched unattended receive off. Written only then, so that a
    /// copy without it stays readable by earlier versions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_receive_off: bool,
    /// The blocks of key numbers taken for replies without a record: a new
    /// folder must not take them again. Written only when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automatic_blocks: Vec<u32>,
    /// Coins that were spent once: should one appear again, the new folder has
    /// to know it. Written only when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spent_before: Vec<SpentCoin>,
}

/// The newest are kept: a file has a limit of its own.
pub const MAX_SPENT_COINS: usize = 16_384;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpentCoin {
    pub commit: String,
    pub key: String,
    pub amount: u64,
    /// Its place among all outputs of the chain: at another one it came back.
    pub pos: u64,
    pub returned: bool,
}

/// What the open wallet holds and an earlier copy of it does not. Counts only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    /// Contacts, messages, payments and groups the copy does not have.
    pub contacts: usize,
    pub messages: usize,
    pub payments: usize,
    pub groups: usize,
    /// Contacts and groups the copy has with other details.
    pub edited: usize,
    /// Contacts and messages of the copy that are no longer in the wallet.
    pub removed: usize,
    /// The messaging key is another one than in the copy.
    pub messenger: bool,
    /// The copy does not hold the present choice about receiving by itself.
    /// A copy of 0.6.6 never does when it is off.
    pub receiving: bool,
}

/// What a new profile took from a copy. Counts only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Restored {
    pub contacts: usize,
    pub messages: usize,
    pub payments: usize,
    pub groups: usize,
    /// Own messages the copy still had to send: kept, never sent again.
    pub unsent: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nostr {
    pub public: String,
    pub secret: Secret,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contact {
    pub key: String,
    pub name: String,
    #[serde(deserialize_with = "present")]
    pub address: Option<String>,
    #[serde(deserialize_with = "present")]
    pub glaux_invite: Option<String>,
    pub chat_only: bool,
    pub checked: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub nostr: String,
    pub glaux: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub contact: String,
    pub id: String,
    pub out: bool,
    pub at: u64,
    pub text: String,
    pub state: MessageState,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageState {
    Received,
    RelayAccepted,
    Expired,
    Waiting,
    Archived,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub owner: String,
    pub group: String,
    pub name: String,
    pub members: Vec<String>,
    pub left: bool,
    pub told: Vec<String>,
    pub at: u64,
    pub id: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payment {
    pub slate_id: String,
    #[serde(deserialize_with = "present")]
    pub op: Option<String>,
    pub incoming: bool,
    pub invoice: bool,
    pub amount: u64,
    #[serde(deserialize_with = "present")]
    pub fee: Option<u64>,
    #[serde(deserialize_with = "present")]
    pub at: Option<u64>,
    #[serde(deserialize_with = "present")]
    pub contact: Option<String>,
    #[serde(deserialize_with = "present")]
    pub recipient: Option<String>,
    pub excess: String,
    pub height: u64,
    pub height_bound: bool,
    pub historical: bool,
    #[serde(deserialize_with = "present")]
    pub output_bound: Option<bool>,
    #[serde(deserialize_with = "present")]
    pub proof: Option<Proof>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub sender: String,
    pub receiver: String,
    pub signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundOutput {
    pub commit: String,
    pub amount: u64,
    pub height: u64,
    pub by_search: bool,
    pub coinbase: bool,
    #[serde(deserialize_with = "present")]
    pub spent: Option<u64>,
}
