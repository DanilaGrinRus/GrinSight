//! GlauxMail for a window that keeps nothing itself: the helper's status and
//! invitations read by the shared rules, and the words of a request.

use crate::calls::{flag, list, text, Answer};
use fly_ui_rules::mail::{self, Review, Status};
use serde_json::{json, Value};

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    let said = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    match name {
        "status" => status(args.get("status").cloned().ok_or("bad_call")?),
        "first" => {
            let read = Status::read(args.get("status").cloned().ok_or("bad_call")?).ok_or("unreadable")?;
            Ok(mail::first_start(&read).unwrap_or(Value::Null))
        }
        "configure" => mail::configure_route(text(args, "route")?, flag(args, "enabled"), said("listen"), said("advertise")).ok_or("addresses"),
        "invitation" => Ok(json!(mail::signed_invite(text(args, "text")?.trim()))),
        // where the wallet of a signed invitation is reached: read before it is taken
        "offer" => {
            let card = text(args, "text")?.trim();
            if !mail::signed_invite(card) { return Err("invitation"); }
            Ok(json!(mail::card_destinations(card)))
        }
        "issued" => {
            let card = text(args, "card")?;
            if !mail::issued_for(card, text(args, "route")?) { return Err("invitation"); }
            Ok(json!(mail::card_destinations(card)))
        }
        "review" => {
            let review = args.get("reply").and_then(|reply| Review::read(reply, said("expected"))).ok_or("invitation")?;
            Ok(json!({ "key": review.key, "code": review.code, "endpoint": review.endpoint, "direct": review.direct,
                "previous": review.previous, "previous_direct": review.previous_direct, "without_expiry": review.without_expiry }))
        }
        "name" => Ok(json!(mail::direct_name(text(args, "name")?))),
        "refusal" => Ok(json!(mail::refusal(text(args, "reason")?))),
        "invitations" => Ok(Value::Array(list(args, "list").iter().take(200).filter_map(|row| {
            let (issued, expires) = (row.get("issued_at")?.as_u64()?, row.get("expires")?.as_u64()?);
            let source = row.get("source")?.as_str().filter(|source| matches!(*source, "manual" | "board"))?;
            (expires > issued).then(|| json!({ "issued": issued, "expires": expires, "source": source }))
        }).collect())),
        _ => Err("unknown_call"),
    }
}

fn status(raw: Value) -> Answer {
    let read = Status::read(raw).ok_or("unreadable")?;
    let route = read.route.name();
    let shown = !read.invite.is_empty() && read.enabled && mail::issued_for(&read.invite, route);
    Ok(json!({
        "route": route, "enabled": read.enabled, "configured": read.configured_enabled, "auto": read.auto,
        "i2p": read.i2p, "i2p_state": read.i2p_state, "can_invite": mail::can_invite(&read),
        "reach": read.reach, "carrier_nat": read.carrier_nat, "also": read.also, "punch": read.punch, "outside_udp": read.outside_udp, "stun": read.stun,
        "listen": read.listen, "advertise": read.advertise, "invite": shown.then_some(&read.invite),
        "destinations": if shown { mail::card_destinations(&read.invite) } else { None }, "expires": read.expires,
        "problem": match read.problem.as_str() {
            "GlauxMail: could not connect to the contact" => "no_connection",
            "GlauxMail: no authenticated receipt from the contact" => "no_receipt",
            "" => "",
            _ => "other",
        },
        "detail": read.problem, "inbox": read.inbox_issue, "damaged": read.damaged_inbox, "shared_key": read.shared_key, "tor_route": read.tor_route, "beside_tor": read.beside_tor,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    #[test]
    fn an_invitation_with_an_ip_never_shows_on_the_i2p_route() {
        let b32 = format!("{}.b32.i2p", "a".repeat(52));
        let strict = format!("glaux5:{}", json!({ "invite": { "contact": { "i2p": b32 } } }));
        let mixed = format!("glaux5:{}", json!({ "invite": { "contact": { "i2p": b32, "endpoint": "127.0.0.1:2000" } } }));
        let see = |invite: &str| ask("mail.status", json!({ "status": { "enabled": true, "route": "i2p", "i2p_state": "ready", "i2p": b32, "invite": invite } })).unwrap_or(Value::Null);
        assert_eq!((see(&strict)["invite"].as_str(), see(&strict)["can_invite"].as_bool()), (Some(strict.as_str()), Some(true)));
        assert_eq!((&see(&mixed)["invite"], &see(&mixed)["destinations"]), (&Value::Null, &Value::Null));
        assert_eq!(ask("mail.issued", json!({ "card": mixed, "route": "i2p" })), Err("invitation"));
        assert_eq!(ask("mail.issued", json!({ "card": strict, "route": "i2p" })), Ok(json!(format!("I2P · {b32}"))));
        assert_eq!(ask("mail.status", json!({ "status": { "enabled": true, "listen": "x" } })), Err("unreadable"));
        assert_eq!(ask("mail.first", json!({ "status": { "enabled": false, "chosen": true } })), Ok(Value::Null));
        assert_eq!(ask("mail.first", json!({ "status": { "enabled": false, "chosen": false } })).map(|p| p["first"].clone()), Ok(json!(true)));
    }

    #[test]
    fn a_review_is_whole_or_there_is_none() {
        let reply = json!({ "key": "01".repeat(32), "check_code": "abcd-0123", "endpoint": "127.0.0.1:2000", "previous_endpoint": null });
        assert_eq!(ask("mail.review", json!({ "reply": reply })).map(|read| read["code"].clone()), Ok(json!("abcd-0123")));
        assert_eq!(ask("mail.review", json!({ "reply": reply, "expected": "02".repeat(32) })), Err("invitation"));
        assert_eq!(ask("mail.configure", json!({ "route": "direct", "enabled": true, "listen": "0.0.0.0:1", "advertise": "" })), Err("addresses"));
        assert_eq!(ask("mail.configure", json!({ "route": "i2p", "enabled": true, "listen": "0.0.0.0:1" })), Ok(json!({ "enabled": true, "route": "i2p", "listen": "", "advertise": "" })));
        assert_eq!(ask("mail.invitations", json!({ "list": [{ "issued_at": 5, "expires": 4, "source": "manual" }, { "issued_at": 5, "expires": 9, "source": "board" }] })),
            Ok(json!([{ "issued": 5, "expires": 9, "source": "board" }])));
    }
}
