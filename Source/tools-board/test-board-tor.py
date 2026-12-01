"""Opt-in Tor smoke test for the separate public synthetic board."""
import argparse
from pathlib import Path
import runpy
import shutil
import time
import uuid

HOST = runpy.run_path(str(Path(__file__).parents[1] / "tools-exchange" / "test-host-funding.py"))["Host"]

def wait_for(test, label, seconds=180):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = test()
        if value:
            return value
        time.sleep(0.5)
    raise RuntimeError(f"timed out at {label}")

def listing(wallet, view, identity):
    board = wallet.ok("host.board.feed", {"view": view})
    key = "my_listings" if view == "mine" else "listings"
    return next((row for row in board.get(key, []) if row["id"] == identity), None)

def finished(wallet, operation):
    status = wallet.ok("host.board.status").get("activity")
    if status and status.get("id") == operation and status.get("state") != "working":
        return status["state"]
    return None

def threads(wallet, identity):
    return wallet.ok("host.board.thread", {"id": identity}).get("threads", [])

def private_message(wallet, identity, kind):
    for thread in threads(wallet, identity):
        for message in thread["messages"]:
            if message["incoming"] and message["kind"] == kind:
                return thread["id"], message["id"]
    return None

def run(args):
    args.test_dir.mkdir()
    host_name = args.test_dir / args.host.name
    shutil.copy2(args.host, host_name)
    shutil.copy2(args.board, args.test_dir / ("fly-board" + args.board.suffix))
    wallets = [HOST(host_name, args.test_dir / f"profile-{n}", args.test_dir / f"guard-{n}") for n in range(2)]
    alice, bob = wallets
    try:
        for wallet in wallets:
            wallet.create([])
            assert wallet.ok("host.board.status")["phase"] == "off"
            wallet.ok("host.board.configure", {"enabled": True, "confirmed": True})
            assert wallet.ok("host.board.status")["phase"] == "unavailable"
            wallet.ok("host.connection", {"action": "tor", "way": "tor", "bridges": ""})
            wallet.ok("paycore.identity.create")
        for wallet in wallets:
            wait_for(lambda: wallet.ok("host.board.status")["phase"] == "ready", "board startup")
        print("PASS two fresh profiles start classifieds only after module and Tor authorization", flush=True)

        identity = alice.ok("host.board.publish", {
            "title": "Synthetic test listing, please ignore",
            "text": "Automated test on the GrinSight synthetic board. Test " + uuid.uuid4().hex,
            "category": "sell", "locale":"en", "tags":["grinsight-test"],
        })["id"]
        outcome = wait_for(lambda: finished(alice, identity), "publication acknowledgement")
        remote = wait_for(lambda: listing(bob, "public", identity), "remote listing")
        print(f"PASS published listing visible in second profile, transport={outcome}", flush=True)

        bob.ok("host.board.reply", {"id": identity, "text": "Synthetic reply"})
        opened = wait_for(lambda: private_message(alice, identity, "text"), "author sees first reply")
        alice.ok("host.board.reply", {"id": identity, "thread": opened[0], "text": "Synthetic answer"})
        wait_for(lambda: private_message(bob, identity, "text"), "reader sees private answer")
        print("PASS two-way private reply", flush=True)

        for wallet, recipient, thread in [(alice, bob, opened[0]), (bob, alice, None)]:
            wallet.ok("host.board.contact_card", {"id":identity, "thread":thread, "name":"Synthetic contact"})
            other_thread, approval = wait_for(lambda: private_message(recipient, identity, "contact_card"), "incoming card")
            assert not recipient.ok("paycore.contacts.list")["contacts"]
            recipient.ok("host.board.accept_card", {"id":identity,"thread":other_thread,"message_id":approval})
            assert len(recipient.ok("paycore.contacts.list")["contacts"]) == 1
        print("PASS private contact cards added only on separate acceptance", flush=True)

        alice.ok("host.board.extend", {"id":identity})
        extend = wait_for(lambda: finished(alice, identity), "extension acknowledgement")
        extended = listing(alice, "mine", identity)
        assert extended["expires_at"] > remote["expires_at"]
        assert extended["author"] == remote["author"]
        assert private_message(alice, identity, "contact_card")
        print(f"PASS extension retains listing and replies, transport={extend}", flush=True)

        alice.ok("host.board.withdraw", {"id":identity})
        stopped = wait_for(lambda: finished(alice, identity), "withdrawal acknowledgement")
        archived = listing(alice, "mine", identity)
        assert archived["archived"] == (stopped == "accepted")
        bob.ok("host.board.hide", {"id":identity})
        assert listing(bob, "public", identity) is None
        print(f"PASS withdrawal completed locally and hide, transport={stopped}", flush=True)
        assert stopped == "accepted", "withdrawal incomplete until both relay acknowledgements"
    finally:
        for wallet in wallets:
            wallet.close()

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--board", type=Path, required=True)
    parser.add_argument("--test-dir", type=Path, required=True)
    parser.add_argument("--tor-test-publication", action="store_true", required=True)
    run(parser.parse_args())
