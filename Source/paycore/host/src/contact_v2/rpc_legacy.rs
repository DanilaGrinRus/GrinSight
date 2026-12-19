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
    let rows = query(wallet, "host.contact_legacy")?;
    let (list, token) = review(rows.as_array().ok_or("contact list")?, card)?;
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
    secrets: &Secrets,
    token: &str,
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
    let (_, expected) = review(rows, card)?;
    if expected != token {
        return Err("review matching contacts again");
    }
    let local =
        GlauxIdentity::from_profile_root(&secrets.root).map_err(|_| "GlauxMail identity")?;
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
                crate::glaux::Glaux::historical_channel(&local, secrets.network.tag(), invite)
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
