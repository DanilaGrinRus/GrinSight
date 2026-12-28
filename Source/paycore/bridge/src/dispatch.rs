//! `Bridge::dispatch`: one arm for each `paycore.*` method.
//! Moved out of lib.rs unchanged (0.5.3); the arms became methods in
//! `dispatch/*.rs`, their bodies unchanged (0.5.4A).

use super::*;

mod overview;
mod send;
mod receive;
mod invoice;
mod contacts;
mod transport;
mod chain;

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(crate) fn dispatch(&mut self, method: &str, p: &Params<'_>) -> Result<Value, Fail> {
        self.explain_mined_payments();
        match method {
            "paycore.info" => self.rpc_info(),
            "paycore.balance" => Ok(self.balance_json(&self.wallet_basis())),
            "paycore.address" => self.rpc_address(),
            // ----- the wallet's outputs and the owner's marks (K195)
            "paycore.outputs.list" => self.rpc_outputs_list(),
            "paycore.outputs.keep" => self.rpc_outputs_keep(p),
            "paycore.outputs.collect" => self.rpc_outputs_collect(p),
            "paycore.outputs.standard_return" => self.rpc_outputs_standard_return(p),
            "paycore.invoice.return" => self.rpc_invoice_return(p),
            "paycore.history" => self.rpc_history(),
            "paycore.history.download_kernel" => self.rpc_history_download_kernel(p),

            // ----- reading a slate before deciding (K119)
            "paycore.slate.read" => self.rpc_slate_read(p),

            // ----- sending
            "paycore.send.intent" => self.rpc_send_intent(),
            "paycore.send.ack" => self.rpc_send_ack(p),
            "paycore.send.quote" => self.rpc_send_quote(p),
            "paycore.send.prepare" => self.rpc_send_prepare(p),
            "paycore.send.finalize" => self.rpc_send_finalize(p),
            "paycore.send.close_interrupted" => self.rpc_send_close_interrupted(p),
            "paycore.invoice.close_interrupted" => self.rpc_invoice_close_interrupted(p),
            "paycore.send.cancel" => self.rpc_send_cancel(p),
            "paycore.send.status" => self.rpc_send_status(p),
            "paycore.send.hold_reply" => self.rpc_send_hold_reply(p),
            "paycore.send.finalize_held" => self.rpc_send_finalize_held(p),

            // ----- transport identity and contacts
            "paycore.identity.get" => self.identity_json(),
            "paycore.identity.create" => self.rpc_identity_create(p),
            "paycore.identity.import" => self.rpc_identity_import(p),
            "paycore.identity.export" => self.rpc_identity_export(),
            "paycore.contacts.list" => self.rpc_contacts_list(),
            "paycore.contacts.link" => self.rpc_contacts_link(p),
            "paycore.contacts.code" => self.rpc_contacts_code(p),
            "paycore.contacts.compare" => self.rpc_contacts_compare(p),
            "paycore.contacts.check" => self.rpc_contacts_check(p),
            "paycore.contacts.add" | "paycore.contacts.set" => self.rpc_contacts_add_or_set(method, p),
            // ----- text messages to contacts (K120–K122)
            "paycore.messages.send" => self.rpc_messages_send(p),
            "paycore.messages.archive" => self.rpc_messages_archive(p),
            "paycore.messages.clear" => self.rpc_messages_clear(p),
            "paycore.messages.list" => self.rpc_messages_list(p),
            "paycore.messages.summary" => self.rpc_messages_summary(),
            "paycore.contacts.remove" => self.rpc_contacts_remove(p),

            "host.glaux.status" => Ok(self.mailboxes.glaux.as_ref().ok_or_else(no_mailbox)?.status()),
            "host.glaux.discovery_active" => Ok(json!(self.mailboxes.glaux.as_ref().is_some_and(|m| m.discovering_nearby()))),
            "host.glaux.issue" => self.rpc_glaux_issue(p),
            "host.glaux.invitations" => self.rpc_glaux_invitations(),
            "host.glaux.archive_damaged" => self.rpc_glaux_archive_damaged(),
            "host.glaux.stun" => self.rpc_glaux_stun(p),
            "host.glaux.configure" => self.rpc_glaux_configure(p),
            "host.glaux.add" | "host.glaux.preview" => self.rpc_glaux_add_or_preview(method, p),

            // ----- delivery through the message transport
            "paycore.chain.sync" => self.chain_sync(),
            "paycore.wallet.chain_status" => self.rpc_wallet_chain_status(),
            "paycore.chain.status" => self.rpc_chain_status(),
            "paycore.chain.point" => self.rpc_chain_point(),
            "paycore.chain.checkpoint_control" => self.rpc_chain_checkpoint_control(p),
            "paycore.chain.bootstrap_genesis" => self.rpc_chain_bootstrap_genesis(),
            "paycore.search.start" => self.rpc_search_start(),
            "paycore.search.status" => Ok(self.search_json()),
            "paycore.chain.timing" => self.rpc_chain_timing(),
            "paycore.delivery.pump" => self.delivery_pump(p.flag("now")?),
            "paycore.delivery.receive" => self.delivery_receive(),
            "paycore.delivery.reply" => self.rpc_delivery_reply(p),
            "paycore.delivery.ack" => self.rpc_delivery_ack(p),
            "paycore.send.review" => self.rpc_send_review(p),
            "paycore.send.result" => self.rpc_send_result(p),
            "paycore.send.broadcast" => self.rpc_send_broadcast(p),
            "paycore.send.pump" => self.send_pump(),

            // ----- payments to and from an address through Tor (K151-K158)
            "paycore.onion.status" => Ok(self.onion_status()),
            "paycore.onion.send" => self.onion_send(&p.bytes::<16>("op")?),
            "paycore.onion.pump" => self.onion_pump(),
            "paycore.onion.accept" => self.onion_accept(p.amount("id")?, &p.bytes::<16>("slate_id")?),
            "paycore.onion.payouts" => self.rpc_onion_payouts(p),
            "paycore.onion.decline" => self.rpc_onion_decline(p),

            // ----- receiving
            "paycore.receive.draft" => self.rpc_receive_draft(p),
            "paycore.receive.auto" => self.rpc_receive_auto(p),
            "paycore.receive.set_auto" => self.rpc_receive_set_auto(p),
            "paycore.receive.status" => self.rpc_receive_status(p),
            "paycore.receive.reply" => self.rpc_receive_reply(p),
            "paycore.receive.request" => self.rpc_receive_request(p),
            "paycore.settings.confirmations" => self.rpc_settings_confirmations(p),
            "paycore.settings.gather" => self.rpc_settings_gather(p),
            "paycore.receive.abandon" => self.rpc_receive_abandon(p),
            "paycore.receive.expire" => self.rpc_receive_expire(),

            // ----- invoices
            "paycore.request.issue" => self.rpc_request_issue(p),
            "paycore.request.review" => self.rpc_request_review(p),
            "paycore.request.pay" => self.rpc_request_pay(p),
            "paycore.request.receive" => self.rpc_request_receive(p),
            "paycore.invoice.issue" => self.rpc_invoice_issue(p),
            "paycore.invoice.text" => self.rpc_invoice_text(p),
            "paycore.invoice.finalize" => self.rpc_invoice_finalize(p),
            "paycore.invoice.review" => self.rpc_invoice_review(p),
            "paycore.invoice.pay" => self.rpc_invoice_pay(p),
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }
}
