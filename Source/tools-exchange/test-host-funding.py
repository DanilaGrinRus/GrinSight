"""Test the host with real Slatepacks, a synthetic chain and loopback exchange."""
import argparse
from decimal import Decimal
import itertools
import json
from pathlib import Path
import queue
import runpy
import shutil
import subprocess
import threading
import time
import uuid

PASSWORD = "isolated-synthetic-wallet-password"
NANO = Decimal(1_000_000_000)

class RpcError(RuntimeError):
    pass

class Host:
    def __init__(self, program, profile, guard):
        self.profile = profile
        self.ids = itertools.count(1)
        self.child = subprocess.Popen(
            [str(program), "--profile", str(profile), "--guard-dir", str(guard), "--managed-test-route"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            encoding="utf-8",
        )
        self.answers = queue.Queue()
        self.receiver = threading.Thread(target=self.receive, daemon=True)
        self.receiver.start()

    def receive(self):
        for line in self.child.stdout:
            result = json.loads(line)
            if "id" in result:
                self.answers.put(result)

    def ok(self, method, params=None):
        number = next(self.ids)
        self.child.stdin.write(json.dumps({
            "jsonrpc": "2.0", "id": number, "method": method, "params": params or {},
        }) + "\n")
        self.child.stdin.flush()
        answer = self.answers.get(timeout=40)
        assert answer["id"] == number, "out-of-order host response"
        if "error" in answer:
            error = answer["error"]
            reason = error.get("data", {})
            raise RpcError(f"{method}: {error.get('message')} {reason.get('kind', '')}")
        return answer["result"]

    def create(self, funds):
        self.ok("host.profile.create", {
            "password": PASSWORD, "network": "automated", "test": {"funds": funds},
        })
        self.unlock()

    def unlock(self):
        self.ok("host.unlock", {"password": PASSWORD})

    def close(self):
        self.child.stdin.close()
        try:
            self.child.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait(timeout=10)

def install_endpoint(host, server):
    [journal] = host.profile.glob("wallet-*")
    path = host.profile / journal.name.replace("wallet-", "exchange-", 1) / "network"
    path.mkdir(parents=True)
    (path / "fixture-port.txt").write_text(str(server.server_port), encoding="ascii")

def await_status(host, predicate):
    deadline = time.monotonic() + 100
    value = {}
    while time.monotonic() < deadline:
        value = host.ok("host.exchange.status")
        if predicate(value):
            return value
        time.sleep(0.1)
    raise RuntimeError(
        f"exchange state did not arrive: {value.get('phase')}, "
        f"work={stage(value)}, error={value.get('problem')}"
    )

def stage(value):
    return (value.get("operation") or {}).get("stage")

def confirm_consent(host):
    try:
        host.ok("host.exchange.configure", {"enabled": True})
    except RpcError:
        return
    raise AssertionError("exchange was enabled without explicit consent")

def verify_history(host, group):
    entries = host.ok("paycore.history")[group]
    assert any(entry.get("service") == "OrkoSwap" for entry in entries), "exchange label is missing"

def run(args):
    root = args.test_dir
    root.mkdir()
    program = root / args.host.name
    shutil.copy2(args.host, program)
    shutil.copy2(args.fixture, root / ("fly-exchange" + args.fixture.suffix))
    server_type = runpy.run_path(str(Path(__file__).parent / "fake-orkoswap" / "__main__.py"))["Exchange"]
    with server_type(0, "normal") as server:
        owner = Host(program, root / "client", root / "client-guard")
        peer = Host(program, root / "peer", root / "peer-guard")
        payments = {}
        def deposit(slate):
            net = peer.ok("paycore.slate.read", {"slate": slate})["amount"]
            answer = peer.ok("paycore.receive.draft", {"slate": slate})["slate"]
            return str(Decimal(net) / NANO), answer
        def withdraw(amount):
            prepared = peer.ok("paycore.send.prepare", {"amount": str(int(Decimal(amount) * NANO))})
            payments["op"] = prepared["op"]
            slate = prepared["slate"]
            return str(uuid.UUID(hex=peer.ok("paycore.slate.read", {"slate": slate})["slate_id"])), slate
        def finish(slate):
            peer.ok("paycore.send.finalize", {"op": payments.pop("op"), "slate": slate})
        server.deposit_handler = deposit
        server.withdraw_offer_handler = withdraw
        server.withdraw_finish_handler = finish
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            owner.create(["7000000000", "5000000000", "5000000000"])
            peer.create(["7000000000", "5000000000"])
            install_endpoint(owner, server)
            assert owner.ok("host.exchange.status")["phase"] == "off"
            confirm_consent(owner)
            owner.ok("host.exchange.configure", {"enabled": True, "confirmed": True})
            assert owner.ok("host.exchange.status")["phase"] == "unavailable"
            owner.ok("host.connection", {"action": "tor", "way": "tor", "bridges": ""})
            await_status(owner, lambda value: value["phase"] == "ready")
            owner.ok("host.exchange.snapshot", {"foreground": True})
            await_status(owner, lambda value: value["snapshot"] is not None)
            owner.ok("host.exchange.login", {
                "username": "synthetic", "password": "fixture", "totp": "123456", "remember": False,
            })
            await_status(owner, lambda value: value["balances"] is not None and value["actions"]["deposit"])
            print("PASS consent, Tor-only start, mock login and separated balances", flush=True)

            prepared = owner.ok("host.exchange.deposit_prepare", {"amount": "2"})
            assert stage(prepared) == "review"
            assert prepared["operation"]["fee"]
            owner.ok("host.exchange.deposit_confirm")
            await_status(owner, lambda value: stage(value) == "awaiting_chain")
            verify_history(owner, "sends")
            print("PASS GRIN deposit quote, matching S2, chain-checked finalization and history label", flush=True)

            owner.ok("host.exchange.withdraw_prepare", {"asset": "GRIN", "amount": "2", "totp": "123456"})
            offer = await_status(owner, lambda value: value["actions"]["confirm_withdraw"])
            assert stage(offer) == "review" and offer["operation"]["receive"] and offer["operation"]["fee"]
            owner.ok("host.exchange.withdraw_confirm")
            await_status(owner, lambda value: stage(value) == "submitted")
            verify_history(owner, "incoming")
            print("PASS GRIN withdrawal quote, matching S1, receive draft and history label", flush=True)

            server.scenario = "higher-withdrawal-fee"
            incoming_count = len(owner.ok("paycore.history")["incoming"])
            owner.ok("host.exchange.withdraw_prepare", {"asset": "GRIN", "amount": "2", "totp": "123456"})
            rejected = await_status(owner, lambda value: value.get("withdraw_fee_change") is not None)
            assert rejected["withdraw_fee_change"] == {"expected": "0.026", "offered": "0.027", "cancelled": True}
            assert stage(rejected) == "cancelled" and not rejected["actions"]["confirm_withdraw"]
            assert server.requests.count(("POST", "/grin/withdraw/cancel")) == 1
            assert server.requests.count(("POST", "/grin/withdraw/finish")) == 1
            assert len(owner.ok("paycore.history")["incoming"]) == incoming_count
            peer.ok("paycore.send.cancel", {"op": payments.pop("op")})
            print("PASS increased GRIN charge cancelled without a new receive draft, both prices reported", flush=True)

            server.scenario = "wrong-amount"
            owner.ok("host.exchange.deposit_prepare", {"amount": "2"})
            owner.ok("host.exchange.deposit_confirm")
            await_status(owner, lambda value: stage(value) == "unknown")
            history = owner.ok("paycore.history")["sends"]
            assert any(row.get("service") == "OrkoSwap" and row.get("state") == "prepared" for row in history)
            owner.ok("host.lock")
            owner.unlock()
            reopened = await_status(owner, lambda value: value["phase"] == "ready" and not value["busy"])
            assert not reopened["signed_in"]
            print("PASS wrong amount refused before signature, no token after lock without remember", flush=True)
        finally:
            owner.close()
            peer.close()
            server.shutdown()

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--test-dir", type=Path, required=True)
    run(parser.parse_args())
