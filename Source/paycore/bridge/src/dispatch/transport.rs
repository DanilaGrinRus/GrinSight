//! `Bridge::dispatch`, the message transport, GlauxMail and delivery through them.
//! Bodies of the arms of the one `match`, which itself stays in dispatch.rs; moved unchanged (0.5.4A).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn rpc_glaux_issue(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let days = match p.0.get("days") {
            Some(value) => value.as_u64().ok_or_else(|| bad_params("days"))?,
            None => 7,
        };
        // An invitation carries the address, and the words both sides compare are made with it.
        self.core.may_receive()?;
        let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
        if p.0.contains_key("expected_route") && mailbox.status().get("route").and_then(serde_json::Value::as_str) != Some(p.text("expected_route")?) {
            return Err(bad_params("GlauxMail route changed"));
        }
        mailbox.issue_invite(days)
            .map_err(|why| fail(-32035, "glaux_refused", &why))
    }

    pub(super) fn rpc_glaux_invitations(&mut self) -> Result<Value, Fail> {
        self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?
            .issued_invitations().map_err(|why| fail(-32035, "glaux_refused", &why))
    }

    pub(super) fn rpc_glaux_archive_damaged(&mut self) -> Result<Value, Fail> {
        let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
        let archived = mailbox.archive_damaged()
            .map_err(|why| fail(-32035, "glaux_refused", &why))?;
        Ok(json!({ "archived": archived, "status": mailbox.status() }))
    }

    pub(super) fn rpc_glaux_stun(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
        mailbox.set_stun(p.text("servers")?)
            .map_err(|why| fail(-32035, "glaux_refused", &why))?;
        Ok(mailbox.status())
    }

    pub(super) fn rpc_glaux_configure(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let mailbox = self.mailboxes.glaux.as_mut().ok_or_else(no_mailbox)?;
        if !p.0.contains_key("enabled") { return Err(bad_params("enabled")); }
        let advertise = if p.0.contains_key("advertise") { p.text("advertise")? } else { "" };
        // The owner's consent to run beside Tor comes with the request that needs it
        let beside = p.0.contains_key("beside_tor").then(|| p.flag("beside_tor")).transpose()?;
        let route = p.0.contains_key("route").then(|| p.text("route")).transpose()?;
        let previous = mailbox.status();
        // The wallet switches it on by itself only where the owner has not chosen yet.
        if p.0.contains_key("first") && p.flag("first")? && previous.get("chosen") != Some(&Value::Bool(false)) {
            return Ok(previous);
        }
        mailbox.configure_route(p.flag("enabled")?, p.text("listen")?, advertise, beside, route)
            .map_err(|why| fail(-32035, "glaux_refused", &why))?;
        let status = mailbox.status();
        if ["enabled", "route", "listen", "auto"].iter().any(|field| previous.get(*field) != status.get(*field)) {
            self.reset_retries(mailbox_route::Route::Glaux);
        }
        Ok(status)
    }

    pub(super) fn rpc_glaux_add_or_preview(&mut self, method: &str, p: &Params<'_>) -> Result<Value, Fail> {
        let invite = p.text("invite")?.trim();
        let expected = p.bytes_opt::<32>("expected_key")?;
        let mailbox = self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?;
        let (key, address, code) = mailbox.inspect_invite(invite)
            .map_err(|why| fail(-32035, "glaux_refused", &why))?;
        let previous = self.core.contacts().into_iter().find(|contact| contact.key == key);
        if previous.as_ref().and_then(|c| c.glaux_invite.as_deref()) == Some(crate::PERSON_I2P) {
            return Err(fail(-32035, "glaux_refused", "Update this route with a signed personal card"));
        }
        let stored = match (expected, previous.as_ref()) {
            (Some(expected), Some(contact)) if expected == key && contact.glaux_invite.is_some() => {
                contact.glaux_invite.as_deref()
            }
            (None, None) => None,
            (None, Some(_)) => return Err(fail(-32035, "glaux_refused", "Edit the existing GlauxMail contact to update its invitation")),
            (Some(_), _) => return Err(fail(-32035, "glaux_refused", "GlauxMail invitation uses a different contact key")),
        };
        let (endpoint, previous_endpoint) = mailbox.invite_addresses(invite, stored, &key)
            .map_err(|why| fail(-32035, "glaux_refused", &why))?;
        if method == "host.glaux.add" {
            if p.text("endpoint")? != endpoint.endpoint
                || endpoint.direct.is_some_and(|addr| p.text("direct_endpoint").ok() != Some(addr.to_string().as_str()))
            {
                return Err(bad_params("confirm the address from the checked invitation"));
            }
            self.core.contact_set_glaux(key, p.text("name")?, invite, address)?;
            self.update_glaux_contacts();
        }
        Ok(json!({
            "key": hex(&key), "check_code": code, "endpoint": endpoint.endpoint,
            "direct_endpoint": endpoint.direct,
            "previous_direct_endpoint": previous_endpoint.as_ref().and_then(|addr| addr.direct),
            "previous_endpoint": previous_endpoint.map(|addr| addr.endpoint),
            "without_expiry": invite.starts_with("glaux2:"),
        }))
    }

    pub(super) fn rpc_delivery_reply(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        // the user approved an incoming payment by hand; the reply
        // goes back the way the payment came
        let id = p.bytes::<32>("id")?;
        let text = p.text("slate")?;
        if fly_paycore_mailbox::reserved_invitation(text) {
            return Err(bad_params("slate"));
        }
        if !self.mailboxes.running() { return Err(no_mailbox()); }
        let unavailable = |reason: String| fail(-32035, "incoming_unavailable", &reason);
        let approval = self.approvals.iter().find(|item| item.id == id)
            .map(|item| (item.fingerprint, item.relay_accepted));
        // A payment given up meanwhile is not answered with the reply the
        // transport still keeps.
        let withdrawn = match approval {
            Some((fingerprint, _)) => self.core.reply_withdrawn(&fingerprint),
            // after a restart nobody remembers the request: the reply itself must be one that stands
            None => { let s2 = self.slate_in(p)?; !self.core.reply_stands(&s2) }
        };
        if withdrawn {
            return Err(CoreError::Conflict.into());
        }
        let stored_reply = if approval.is_some_and(|(_, accepted)| accepted) {
            Some(Published::Accepted)
        } else {
            self.mailboxes.for_reply(&id).map_err(unavailable)?.resend_reply(&id)
        };
        let outcome = match stored_reply {
            Some(o) => o,
            None => {
                let fingerprint = approval.ok_or_else(|| unavailable("Payment needs a fresh approval".into()))?.0;
                let s2 = self.slate_in(p)?;
                self.core.check_delivery_reply(&fingerprint, &s2)?;
                if let Some(from) = self.approvals.iter().find(|item| item.id == id).map(|item| item.from) {
                    self.remember_given(fingerprint, from, Some(text.to_owned()));
                }
                self.mailboxes.for_reply(&id).map_err(unavailable)?.reply(&id, text)
            }
        };
        let sent = outcome == Published::Accepted;
        // A transport timeout does not say whether the envelope made it
        // to disk. Read that independently, without publishing again.
        let stored = if sent {
            Some(true)
        } else {
            self.mailboxes.for_reply(&id).and_then(|m| m.incoming_info(&id)).ok().map(|(saved, _)| saved)
        };
        if sent {
            self.read_requests.retain(|(read, _)| *read != id);
            self.finish_payment(&id)?;
        }
        Ok(json!({ "sent": sent, "stored": stored, "expired": outcome == Published::Expired }))
    }

    pub(super) fn rpc_delivery_ack(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        let id = p.bytes::<32>("id")?;
        if !self.mailboxes.running() { return Err(no_mailbox()); }
        self.mailboxes.decline_incoming(&id)
            .map_err(|reason| fail(-32035, "incoming_unavailable", &reason))?;
        if let Some((fingerprint, from)) = self.approvals.iter().find(|item| item.id == id).map(|item| (item.fingerprint, item.from)) {
            self.remember_given(fingerprint, from, None);
        }
        self.approvals.retain(|item| item.id != id);
        self.read_requests.retain(|(read, _)| *read != id);
        Ok(json!({}))
    }

    pub(super) fn rpc_onion_decline(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        self.onion_decline(p.amount("id")?);
        Ok(json!({}))
    }

    pub(super) fn rpc_onion_payouts(&mut self, p: &Params<'_>) -> Result<Value, Fail> {
        if p.flag("on")? { self.core.may_receive()?; }
        match (p.flag("on")?, p.flag("till")?) {
            (true, true) => self.set_till_leave()?,
            (true, false) => self.set_payouts(p.amount("min_amount")?)?,
            // without a name both end: the wallet is being locked
            (false, _) => self.end_leave(if p.0.contains_key("till") { Some(p.flag("till")?) } else { None }),
        }
        Ok(json!({ "payouts": self.payouts_told() }))
    }
}
