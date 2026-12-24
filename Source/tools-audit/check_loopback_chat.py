"""Called by real_hosts_exchange_chat_on_a_loopback_relay. No chain, remote relays or funds."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import secrets
from tempfile import TemporaryDirectory
import time
from urllib.parse import urlsplit

from check_import_and_sync import Host, require


def wait_for(description, check, timeout=75):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.3)
    raise RuntimeError(description)


def transfer(sender, recipient, destination, origin, text):
    sent = sender.call("paycore.messages.send", {"key": destination, "text": text})
    require(sent["state"] == "waiting", "send did not queue the message")
    msg_id = sent["id"]

    def delivered():
        outgoing = sender.call("paycore.messages.list", {"key": destination})["messages"]
        incoming = recipient.call("paycore.messages.list", {"key": origin})["messages"]
        ours = [msg for msg in outgoing if msg["id"] == msg_id]
        theirs = [msg for msg in incoming if msg["id"] == msg_id]
        require(len(ours) == 1 and len(theirs) <= 1, "duplicate message")
        return (ours[0]["dir"] == "out" and ours[0]["state"] == "relay_accepted"
                and len(theirs) == 1 and theirs[0]["dir"] == "in" and theirs[0]["text"] == text)

    wait_for("matching incoming text or relay acknowledgement missing", delivered)
    return msg_id


def run(host, mailbox, relay):
    url = urlsplit(relay)
    require(url.scheme == "ws" and url.hostname == "127.0.0.1" and url.port and not url.username
            and not url.password and not url.path and not url.query and not url.fragment, "loopback relay required")
    with TemporaryDirectory(prefix="grinsight-chat-e2e-") as scratch, ExitStack() as stack:
        profiles = []
        def participant(name):
            root = Path(scratch) / name
            root.mkdir()
            env = dict(os.environ, LOCALAPPDATA=str(root), APPDATA=str(root))
            wallet = stack.enter_context(Host(host, None, root, env, extra_args=(
                "--transport", mailbox, "--relay", relay, "--nostr-direct-chat")))
            password = secrets.token_urlsafe()
            profiles.append((root, env, password))
            wallet.call("host.profile.create", {"network": "test", "password": password})
            wallet.call("host.unlock", {"password": password})
            wallet.call("host.connection", {"action": "direct", "consent": True})
            return wallet, wallet.call("paycore.identity.create", {})["public"]

        alice, akey = participant("a")
        bob, bkey = participant("b")
        require(akey != bkey, "identities must be distinct")
        for wallet, key, peer in ((alice, bkey, bob), (bob, akey, alice)):
            added = wallet.call("paycore.contacts.add", {"key": key, "name": "Test contact",
                                                        "address": peer.call("paycore.address", {})["address"]})
            require(added == {"added": True}, "new contact should be created")
            def ready():
                transport = wallet.call("host.status", {})["transport"]
                return transport.get("phase") == "ready" and transport.get("direct_chat") is True
            wait_for("messenger transport not ready for direct chat", ready)
        first = transfer(alice, bob, bkey, akey, "Local chat request")
        reply = transfer(bob, alice, akey, bkey, "Local chat reply")
        require(first != reply, "reply reused the incoming event id")
        require(alice.call("paycore.contacts.compare", {"key": bkey})["check"] == "waiting",
                "comparison did not start")

        def both_match():
            contacts = [wallet.call("paycore.contacts.list", {})["contacts"][0] for wallet in (alice, bob)]
            require(all(not contact["checked"] for contact in contacts), "automatic exchange marked owner trust")
            return all(contact["phrase"] == "matches" for contact in contacts)

        wait_for("two wallets did not finish the contact phrase exchange", both_match)
        snapshots = []
        def saved_details(row):
            reach = row.get("reach", {})
            relay = reach.get("nostr_relay", {})
            require(set(reach) == {"nostr_relay"} and relay.get("ok") == 1
                    and relay.get("failed") == 0 and isinstance(relay.get("last_ms"), int),
                    "expected one relay acceptance, no inferred contact or payment reply")
            return {field: row[field] for field in ("name", "key", "npub", "address", "checked", "reach")}

        for wallet, other in ((alice, bkey), (bob, akey)):
            messages = wallet.call("paycore.messages.list", {"key": other})["messages"]
            require(len(messages) == 2, "conversation does not contain exactly two messages")
            wallet.call("paycore.contacts.check", {"key": other, "on": True})
            before, = wallet.call("paycore.contacts.list", {})["contacts"]
            require(before["checked"] and before["address"], "invalid duplicate-import fixture")
            duplicate = wallet.call("paycore.contacts.add", {"npub": before["npub"], "name": "Contact 2"})
            require(duplicate == {"added": False}, "duplicate counted as a new contact")
            after, = wallet.call("paycore.contacts.list", {})["contacts"]
            require(before == after, "duplicate import altered the existing contact")
            snapshots.append((saved_details(before), messages))

        stack.close()
        for (root, env, password), (contact, messages) in zip(profiles, snapshots):
            with Host(host, None, root, env) as reopened:
                reopened.call("host.unlock", {"password": password})
                restored, = reopened.call("paycore.contacts.list", {})["contacts"]
                require(saved_details(restored) == contact, "contact changed on restart")
                history = reopened.call("paycore.messages.list", {"key": contact["key"]})["messages"]
                require(history == messages, "chat history changed on restart")
        print(json.dumps(dict(temporary_hosts=2, local_only=True, identities=2, directions=2,
                              matching_event_ids=True, relay_acknowledgements=2,
                              matching_decrypted_texts=2, both_phrases_match=True, duplicates=0,
                              duplicate_imports_skipped=2, reopened_profiles_checked=2)))


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--host", required=True, type=lambda arg: Path(arg).resolve(strict=True))
    args.add_argument("--mailbox", required=True, type=lambda arg: Path(arg).resolve(strict=True))
    args.add_argument("--relay", required=True)
    opts = args.parse_args()
    run(opts.host, opts.mailbox, opts.relay)
