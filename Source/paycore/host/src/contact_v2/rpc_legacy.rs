use super::*;
use sha2::Digest;

fn matching(record: &Value, card: &Card) -> Result<bool> {
    let key = key_hex(record, "key")?;
    Ok(if record.get("invite").is_some_and(Value::is_string) {
        key == card.channels().signing
    } else {
        key == card.channels().nostr
    })
}

fn review(rows: &[Value], card: &Card) -> Result<(Vec<Value>, String)> {
    let mut hash = Sha256::new();
    hash.update(b"GrinSight/legacy-link/v2\0");
    hash.update(Sha256::digest(card.bytes()));
    let mut list = Vec::new();
    for row in rows {
        if !matching(row, card)? {
            continue;
        }
        let transport = if row.get("invite").is_some_and(Value::is_string) {
            "glaux"
        } else {
            "nostr"
        };
        list.push(json!({"transport":transport,"name":row.get("name")}));
        hash.update(Sha256::digest(
            serde_json::to_vec(row).map_err(|_| "reference")?,
        ));
    }
    let token = if list.is_empty() {
        String::new()
    } else {
        hex::encode(hash.finalize())
    };
    Ok((list, token))
}

pub(super) fn preview(wallet: &OpenWallet, card: &Card, response: &mut Value) -> Result<()> {
    let mut rows = query(wallet, "host.contact_legacy")?;
    let rows = rows.as_array_mut().ok_or("contact list")?;
    // The one who moves may keep the message key: their own contact is no
    // stranger to merge with.
    let mover = response.pointer("/move/from").and_then(Value::as_str).map(str::to_owned);
    let same = hex::encode(card.id());
    rows.retain(|row| {
        let person = row.get("person").and_then(Value::as_str);
        // Nor is the person of this card, met again.
        person != Some(same.as_str()) && (mover.is_none() || person != mover.as_deref())
    });
    for row in rows.iter_mut() {
        if let Some(fields) = row.as_object_mut() { fields.remove("person"); }
    }
    let (list, token) = review(rows, card)?;
    let map = response.as_object_mut().ok_or("preview")?;
    map.insert("legacy".into(), Value::Array(list));
    if !token.is_empty() {
        map.insert("merge_token".into(), Value::String(token));
    }
    Ok(())
}

pub(super) fn approved(
    bridge: &crate::session::HostBridge,
    card: &Card,
    keys: &Keys,
    token: &str,
    mover: &[Key],
) -> Result<Vec<Legacy>> {
    let raw = Value::Array(
        bridge
            .core()
            .contacts()
            .into_iter()
            .map(|c| json!({"key":hex::encode(c.key),"name":c.name,"invite":c.glaux_invite}))
            .collect(),
    );
    let rows = raw.as_array().ok_or("contact list")?;
    let mut others = Vec::new();
    for row in rows {
        if !mover.contains(&key_hex(row, "key")?) { others.push(row.clone()); }
    }
    let (_, expected) = review(&others, card)?;
    if expected != token {
        return Err("review matching contacts again");
    }
    let mut refs = Vec::new();
    for row in rows {
        let reference = key_hex(row, "key")?;
        if let Some(invite) = row.get("invite").and_then(Value::as_str) {
            if invite == fly_paycore_bridge::PERSON_I2P {
                // Local marker only, never a second source of identity or
                // endpoint evidence. Ownership is checked by Book::validate.
                continue;
            }
            if invite.starts_with("glaux1:") && reference != card.channels().signing {
                continue;
            }
            let peer =
                crate::glaux::Glaux::historical_channel(&keys.glaux, keys.network.tag(), invite)
                    .map_err(|_| "renew signed GlauxMail invitation")?;
            if peer.key != reference {
                return Err("GlauxMail key mismatch");
            }
            let encryption = recipient(&peer.recipient)?;
            let destination = peer
                .i2p
                .map(|v| super::destination(&json!({"i2p":v,"i2p_state":"ready"})))
                .transpose()?;
            refs.push(Legacy {
                reference,
                nostr: None,
                glaux: Some((reference, encryption)),
                destination,
            });
        } else {
            refs.push(Legacy {
                reference,
                nostr: Some(reference),
                glaux: None,
                destination: None,
            });
        }
    }
    Ok(refs)
}

/// The consent the wallet gives itself: to join a person with the contact that
/// has the very key the person has just signed with. It is the same one, found
/// again. Anything else, a GlauxMail contact above all, is the owner's choice.
pub(super) fn same_key(bridge: &crate::session::HostBridge, card: &Card, own: &[Key]) -> Result<String> {
    let rows: Vec<Value> = bridge.core().contacts().into_iter().filter(|c| !own.contains(&c.key))
        .map(|c| json!({"key":hex::encode(c.key),"name":c.name,"invite":c.glaux_invite})).collect();
    for row in &rows {
        if matching(row, card)? && row.get("invite").is_some_and(Value::is_string) {
            return Err("the owner joins these contacts");
        }
    }
    Ok(review(&rows, card)?.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merge_requires_consent_for_the_exact_snapshot() -> Result<()> {
        let card = crate::contact_v2::tests::card(7)?;
        let old = json!({"name":"earlier","key":hex::encode(card.channels().nostr),"invite":null});
        let glaux =
            json!({"name":"local","key":hex::encode(card.channels().signing),"invite":"stored"});
        let (list, a) = review(&[old.clone(), glaux.clone()], &card)?;
        assert_eq!(list.len(), 2);
        assert!(!a.is_empty());
        assert_ne!(a, review(std::slice::from_ref(&old), &card)?.1);
        let changed =
            json!({"name":"renamed","key":hex::encode(card.channels().nostr),"invite":null});
        assert_ne!(a, review(&[changed, glaux], &card)?.1);
        assert!(review(&[], &card)?.1.is_empty());
        Ok(())
    }
}
