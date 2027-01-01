//! Recipient choices belong to the local identity, not to a retained copy of
//! the transcript. No text, envelopes or inbound proposals are recorded here.
use super::*;

const MAX_CHOICES: usize = 256;
const PREFIX: &str = "grinsight-group 1 ";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Choice {
    pub name: String,
    pub members: Vec<String>,
    pub left: bool,
    pub told: BTreeSet<String>,
    pub at: u64,
    pub id: String,
    // Only the current incomplete fan-out. Never persist plaintext here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Pending {
    pub id: String,
    pub remaining: BTreeSet<String>,
}

#[derive(Deserialize)]
pub(crate) struct GroupText {
    g: String,
    i: String,
    m: Vec<String>,
    n: String,
    t: String,
    #[serde(default)]
    k: String,
}

/// Whether these are words said in a group.
pub(crate) fn is_group(text: &str) -> bool { text.starts_with(PREFIX) }

impl GroupText {
    pub(crate) fn read(text: &str, sender: &[u8]) -> Option<Self> {
        let mut w: Self = serde_json::from_str(text.strip_prefix(PREFIX)?).ok()?;
        let valid = |s: &str, size| s.len() == size && s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
        w.m.sort();
        w.m.dedup();
        (valid(&w.g, 32) && valid(&w.i, 32) && !w.t.trim().is_empty()
            && (2..=12).contains(&w.m.len()) && w.m.iter().all(|m| valid(m, 64))
            && w.m.contains(&hex(sender))).then_some(w)
    }
}

impl State {
    pub(crate) fn check_group_send(&self, text: &str, to: &[u8], choice: bool) -> Result<(), CoreError> {
        let refused = CoreError::Refused("review group recipients");
        if !text.starts_with(PREFIX) && !choice { return Ok(()); }
        let Some(owner) = self.identity.as_ref() else { return Err(refused) };
        let Some(w) = GroupText::read(text, &owner.public) else { return Err(refused) };
        let key = format!("{}:{}", hex(&owner.public), w.g);
        let current = self.group_choices.get(&key);
        if !w.m.contains(&hex(to)) || w.n.chars().count() > 40 { return Err(refused); }
        if choice {
            if current.is_none() && self.group_choices.len() >= MAX_CHOICES {
                return Err(CoreError::Refused("group capacity reached"));
            }
            // An ordinary first message authorises only a new group. Repeated
            // copies of one edit must not re-add a member who has since left.
            if w.k == "changed" && current.is_none_or(|c| c.id != w.i)
                || w.k == "left" && current.is_some_and(|c| c.members == w.m)
                || w.k.is_empty() && current.is_none() {
                return Ok(());
            }
        }
        if current.is_some_and(|c| !c.left && c.members == w.m && (!choice || c.id == w.i))
            && (w.k.is_empty() || (choice && w.k == "changed")) {
            return Ok(());
        }
        Err(refused)
    }

    pub(crate) fn record_group_choice(&mut self, text: &str, to: &[u8], at: u64, local_exit: bool) -> Result<(), CoreError> {
        let owner = self.identity.as_ref().ok_or(CoreError::Corrupt)?;
        let w = GroupText::read(text, &owner.public).ok_or(CoreError::Corrupt)?;
        let key = format!("{}:{}", hex(&owner.public), w.g);
        let left = w.k == "left";
        if local_exit && !left { return Err(CoreError::Refused("invalid group exit")); }
        if !self.group_choices.contains_key(&key) && self.group_choices.len() >= MAX_CHOICES {
            return Err(CoreError::Refused("group capacity reached"));
        }
        if let Some(old) = self.group_choices.get_mut(&key) {
            if left && old.left {
                if old.members.contains(&hex(to)) { old.told.insert(hex(to)); }
                return Ok(());
            }
            if old.id == w.i { return Ok(()); }
        }
        let told = if local_exit { w.m.iter().cloned().collect() }
            else if left { BTreeSet::from([hex(to)]) } else { BTreeSet::new() };
        self.group_choices.insert(key, Choice {
            name: w.n.chars().take(40).collect(), members: w.m, left, told, at, id: w.i, pending: None,
        });
        Ok(())
    }

    pub(crate) fn check_targets(&self, text: &str, to: &[u8], targets: &[String]) -> Result<(), CoreError> {
        let refused = CoreError::Refused("invalid group targets");
        let Some(owner) = &self.identity else { return Err(refused) };
        let Some(w) = GroupText::read(text, &owner.public) else { return Err(refused) };
        if !w.k.is_empty() || targets.len() > 11 || !targets.contains(&hex(to))
            || targets.iter().any(|key| !w.m.contains(key) || key == &hex(&owner.public))
        { return Err(refused); }
        if let Some(p) = self.group_choices.get(&format!("{}:{}", hex(&owner.public), w.g))
            .and_then(|c| c.pending.as_ref()).filter(|p| p.id == w.i)
        {
            if !p.remaining.contains(&hex(to)) { return Err(refused); }
        }
        Ok(())
    }

    pub(crate) fn record_copy(&mut self, text: &str, to: &[u8], targets: &[String]) -> Result<(), CoreError> {
        let owner = self.identity.as_ref().ok_or(CoreError::Corrupt)?;
        let w = GroupText::read(text, &owner.public).ok_or(CoreError::Corrupt)?;
        let c = self.group_choices.get_mut(&format!("{}:{}", hex(&owner.public), w.g))
            .ok_or(CoreError::Corrupt)?;
        if !w.k.is_empty() || targets.len() > 11 || !targets.contains(&hex(to))
            || targets.iter().any(|key| !c.members.contains(key) || key == &hex(&owner.public))
        { return Err(CoreError::Refused("invalid group targets")); }
        if c.pending.as_ref().is_none_or(|p| p.id != w.i) {
            c.pending = Some(Pending { id: w.i, remaining: targets.iter().cloned().collect() });
        }
        if let Some(p) = c.pending.as_mut() {
            p.remaining.remove(&hex(to));
            if p.remaining.is_empty() { c.pending = None; }
        }
        Ok(())
    }

    pub(crate) fn group_departure(&mut self, text: &str, from: &[u8]) {
        let Some(w) = GroupText::read(text, from) else { return };
        if w.k != "left" { return; }
        let Some(owner) = self.identity.as_ref() else { return };
        if let Some(c) = self.group_choices.get_mut(&format!("{}:{}", hex(&owner.public), w.g)) {
            let peer = hex(from);
            if c.members.contains(&peer) { c.pending = None; }
            c.members.retain(|m| m != &peer);
        }
    }
}
