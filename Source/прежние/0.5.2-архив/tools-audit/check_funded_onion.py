"""Send between two ephemeral Grin onion addresses. Synthetic outputs, no Grin node."""
import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import secrets
from tempfile import TemporaryDirectory
import time

from check_import_and_sync import Host, require


def run(test_host, onion):
    require(test_host.stem == "fly-paycore-host-test", "the synthetic host is required")
    require(onion.stem == "fly-onion", "the real onion service is required")
    with TemporaryDirectory(prefix="grinsight-own-onions-") as scratch, ExitStack() as stack:
        def open_wallet(label, funds):
            root = Path(scratch) / label
            root.mkdir()
            wallet = stack.enter_context(Host(test_host, None, root,
                dict(os.environ, LOCALAPPDATA=str(root), APPDATA=str(root)), extra_args=("--onion", onion)))
            password = secrets.token_urlsafe()
            wallet.call("host.profile.create", {"network": "automated", "password": password, "test": {"funds": funds}})
            wallet.call("host.unlock", {"password": password})
            return wallet

        a = open_wallet("a", ["5000000000", "3000000000"])
        b = open_wallet("b", [])
        started = time.monotonic()
        previous = None
        while time.monotonic() - started < 400:
            phases = tuple(w.call("paycore.onion.status")["phase"] for w in (a, b))
            if phases != previous:
                print(f"{time.monotonic() - started:.1f}s onion phases {phases}", flush=True)
                previous = phases
            if phases == ("listening", "listening"):
                break
            require("failed" not in phases, "Tor bootstrap failed")
            time.sleep(1)
        else:
            raise RuntimeError("no two listening onion services within 400 seconds")

        destination = b.call("paycore.address")["address"]
        amount = "1000000000"
        op = a.call("paycore.send.prepare", {"amount": amount, "proof_to": destination})["op"]
        args = {"op": op}
        approved = False
        attempts = 0
        next_try = 0
        while time.monotonic() - started < 750:
            status = a.call("paycore.send.status", args)
            if status.get("reply_held"):
                require(approved and status["state"] == "prepared", "reply must wait for owner signature")
                break
            delivery = a.call("paycore.onion.status")["sends"]
            state = next((s["state"] for s in delivery if s["op"] == op), None)
            if not approved and state in (None, "failed") and time.monotonic() >= next_try and attempts < 6:
                require(a.call("paycore.onion.send", args)["state"] == "posted", "post not accepted")
                attempts += 1
                next_try = time.monotonic() + 12
                print(f"{time.monotonic() - started:.1f}s posted attempt {attempts} for original operation", flush=True)
            asks = b.call("paycore.onion.status")["asks"]
            if asks and not approved:
                require(len(asks) == 1 and asks[0]["amount"] == amount, "wrong incoming request")
                ask = asks[0]
                answer = b.call("paycore.onion.accept", {"id": ask["id"], "slate_id": ask["slate_id"]})
                require(answer["reply_queued"], "reply not queued")
                approved = True
                print(f"{time.monotonic() - started:.1f}s recipient approved", flush=True)
            time.sleep(0.4)
        else:
            raise RuntimeError("recipient response did not reach the sender")
        result = a.call("paycore.send.finalize_held", args)
        require(result.get("tx") and result.get("payment_proof"), "missing signed transaction or payment proof")
        require(a.call("paycore.send.status", args)["state"] == "finalized", "wrong final state")
        require(len(a.call("paycore.history")["sends"]) == 1, "more than one outgoing payment")
        print(f"PASS {time.monotonic() - started:.1f}s: two owned Tor services, one synthetic output transfer, "
              "both signatures, one history entry, Grin chain disconnected", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test-host", type=lambda v: Path(v).resolve(strict=True), required=True)
    parser.add_argument("--onion", type=lambda v: Path(v).resolve(strict=True), required=True)
    args = parser.parse_args()
    run(args.test_host, args.onion)
