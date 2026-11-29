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
        sender.call("paycore.delivery.pump", {})
        recipient.call("paycore.delivery.receive", {})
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
        def participant(name):
            root = Path(scratch) / name
            root.mkdir()
            env = dict(os.environ, LOCALAPPDATA=str(root), APPDATA=str(root))
            wallet = stack.enter_context(Host(host, None, root, env, extra_args=(
                "--transport", mailbox, "--relay", relay, "--nostr-direct-chat")))
            password = secrets.token_urlsafe()
            wallet.call("host.profile.create", {"network": "test", "password": password})
            wallet.call("host.unlock", {"password": password})
            return wallet, wallet.call("paycore.identity.create", {})["public"]

        alice, akey = participant("a")
        bob, bkey = participant("b")
        require(akey != bkey, "identities must be distinct")
        for wallet, key in ((alice, bkey), (bob, akey)):
            wallet.call("paycore.contacts.set", {"key": key, "name": "Test contact"})
            def ready():
                transport = wallet.call("host.status", {})["transport"]
                return transport.get("phase") == "ready" and transport.get("direct_chat") is True
            wait_for("messenger transport not ready for direct chat", ready)
        first = transfer(alice, bob, bkey, akey, "Local chat request")
        reply = transfer(bob, alice, akey, bkey, "Local chat reply")
        require(first != reply, "reply reused the incoming event id")
        for wallet, other in ((alice, bkey), (bob, akey)):
            wallet.call("paycore.delivery.receive", {})
            messages = wallet.call("paycore.messages.list", {"key": other})["messages"]
            require(len(messages) == 2, "conversation does not contain exactly two messages")
        print(json.dumps(dict(temporary_hosts=2, local_only=True, identities=2, directions=2,
                              matching_event_ids=True, relay_acknowledgements=2,
                              matching_decrypted_texts=2, duplicates=0)))


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--host", required=True, type=lambda arg: Path(arg).resolve(strict=True))
    args.add_argument("--mailbox", required=True, type=lambda arg: Path(arg).resolve(strict=True))
    args.add_argument("--relay", required=True)
    opts = args.parse_args()
    run(opts.host, opts.mailbox, opts.relay)
