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

def await_status(host, predicate, params=None):
    deadline = time.monotonic() + 100
    value = {}
    while time.monotonic() < deadline:
        value = host.ok("host.exchange.status", params)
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

def check_busy_logout(host, server):
    server.address_delay = 0.6
    try:
        host.ok("host.exchange.deposit_address", {"query": 104, "asset": "XMR", "network": ""})
        try:
            host.ok("host.exchange.logout")
        except RpcError:
            pass
        else:
            raise AssertionError("logout succeeded while busy")
        status = await_status(host, lambda v: not v["busy"], {"deposit_query": 104})
        assert status["signed_in"] and (status.get("deposit_result") or {}).get("address"), "active lookup lost"
    finally:
        server.address_delay = 0

def check_rejected_lookup(host):
    host.ok("host.exchange.deposit_address", {"query": 105, "asset": "XMR", "network": ""})
    result = await_status(host, lambda v: not v["busy"], {"deposit_query": 105})
    assert result["deposit_result"]["address"]
    try:
        host.ok("host.exchange.deposit_address", {"query": 106, "asset": "BTC", "network": "polygon"})
    except RpcError:
        pass
    else:
        raise AssertionError("invalid network accepted")
    after = host.ok("host.exchange.status", {"deposit_query": 105})
    assert not (after.get("deposit_result") or {}).get("address"), "old result survives rejected request"

def check_invalid_btc(host, server):
    server.btc_paused = False
    server.btc_address = "bc1q" + "a" * 38
    try:
        host.ok("host.exchange.deposit_address", {"query": 107, "asset": "BTC", "network": ""})
        result = await_status(host, lambda v: not v["busy"], {"deposit_query": 107})
        assert not (result.get("deposit_result") or {}).get("address"), "checksum not verified"
    finally:
        server.btc_paused = True
        del server.btc_address

def check_deposit_addresses(host, server):
    """Only the requested address goes to the requesting view, never the general status."""
    check_busy_logout(host, server)
    check_rejected_lookup(host)
    check_invalid_btc(host, server)
    start = len(server.requests)
    def lookup(query, asset, network=""):
        host.ok("host.exchange.deposit_address", {"query": query, "asset": asset, "network": network})
        status = await_status(host, lambda v: not v["busy"], {"deposit_query": query})
        return status.get("deposit_result") or {}

    first = lookup(1, "XMR")
    assert first["query"] == 1 and first["asset"] == "XMR" and first["network"] == ""
    assert first["address"] == "4" + "x" * 94 and first["minimum"] == "0.01"
    for params in ({}, {"deposit_query": 2}):
        assert first["address"] not in json.dumps(host.ok("host.exchange.status", params))

    # BTC is paused. No request for an address or fallback to the last successful result.
    assert not lookup(2, "BTC").get("address")
    assert ("GET", "/deposit-address/BTC") not in server.requests[start:]
    server.btc_paused = False
    btc = lookup(3, "BTC")
    assert btc["address"] == "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4" and btc["minimum"] == "0.0001"
    wow = lookup(4, "WOW")
    assert wow["address"] == "W" + "w" * 96 and wow["minimum"] == "1"
    for query, (net, address, minimum) in enumerate((
        ("polygon", "0x" + "a" * 40, "5"),
        ("ethereum", "0x" + "b" * 40, "10"),
        ("avalanche", "0x" + "c" * 40, "5"),
        ("bsc", "0x" + "d" * 40, "5"),
        ("solana", "s" * 44, "5"),
        ("tron", "T" + "t" * 33, "20"),
    ), start=5):
        result = lookup(query, "USDT", net)
        assert result["query"] == query and result["asset"] == "USDT" and result["network"] == net
        assert result["address"] == address and result["minimum"] == minimum
        assert server.requests[start:].count(("GET", f"/deposit-address/USDT?network={net}")) == 1
    assert not (host.ok("host.exchange.status", {"deposit_query": 3}).get("deposit_result") or {}).get("address")
    assert all(method == "GET" for method, _ in server.requests[start:])
    host.ok("host.exchange.logout")
    await_status(host, lambda v: not v["busy"] and not v["signed_in"])
    assert result["address"] not in json.dumps(host.ok("host.exchange.status", {"deposit_query": query}))
    # A confirmed logout tears down the helper. Wait for the new channel.
    await_status(host, lambda v: v["phase"] == "ready" and not v["busy"])
    host.ok("host.exchange.login", {
        "username": "synthetic", "password": "fixture", "totp": "123456", "remember": False,
    })
    await_status(host, lambda v: v["signed_in"] and not v["busy"] and v["balances"] is not None)
    assert result["address"] not in json.dumps(host.ok("host.exchange.status", {"deposit_query": query}))
    assert lookup(query, "XMR").get("address") == first["address"]
    server.address_error = True
    before = len(server.requests)
    try:
        assert not lookup(query, "XMR").get("address")
        assert ("GET", "/deposit-address/XMR") in server.requests[before:]
        assert first["address"] not in json.dumps(host.ok("host.exchange.status", {"deposit_query": query}))
    finally:
        server.address_error = False
    print("PASS BTC, XMR, WOW, six USDT networks, busy logout, re-login and failed lookup", flush=True)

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
            owner.ok("host.connection", {"action": "direct", "consent": True})
            asked = owner.ok("host.exchange.status")
            assert asked["phase"] == "unavailable" and asked["reason"] == "exchange_direct_consent", asked
            assert asked["route"] == "offline" and not asked["direct_allowed"]
            owner.ok("host.exchange.configure", {"enabled": True, "confirmed": True, "direct_allowed": True})
            direct = await_status(owner, lambda value: value["phase"] == "ready")
            assert direct["route"] == "direct" and direct["direct_allowed"]
            owner.ok("host.exchange.configure", {"enabled": True, "confirmed": True, "direct_allowed": False})
            taken_back = owner.ok("host.exchange.status")
            assert taken_back["phase"] == "unavailable" and taken_back["reason"] == "exchange_direct_consent"
            print("PASS without Tor the exchange waits for its own permission, and loses the route when it is taken back", flush=True)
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
            old = {"draft_id": prepared["operation"]["draft_id"]}
            owner.ok("host.exchange.deposit_cancel", old)
            second = owner.ok("host.exchange.deposit_prepare", {"amount": "3"})
            current = {"draft_id": second["operation"]["draft_id"]}
            assert old != current
            def reject_stale(method, params):
                try:
                    owner.ok("host.exchange." + method, params)
                except RpcError as exc:
                    assert "exchange_review_required" in str(exc), str(exc)
                else:
                    raise AssertionError("accepted stale " + method)
            for stale in (old, {}, {"amount": "2"}):
                reject_stale("deposit_confirm", stale)
                reject_stale("deposit_cancel", stale)
            assert server.requests.count(("POST", "/grin/deposit")) == 0
            owner.ok("host.exchange.deposit_cancel", current)
            prepared = owner.ok("host.exchange.deposit_prepare", {"amount": "2"})
            review = {"draft_id": prepared["operation"]["draft_id"]}
            owner.ok("host.exchange.deposit_confirm", review)
            await_status(owner, lambda value: stage(value) == "awaiting_chain")
            reject_stale("deposit_confirm", review)
            assert server.requests.count(("POST", "/grin/deposit")) == 1
            print("PASS stale, absent and repeated deposit confirmations rejected", flush=True)
            verify_history(owner, "sends")
            print("PASS GRIN deposit quote, matching S2, chain-checked finalization and history label", flush=True)

            owner.ok("host.exchange.withdraw_prepare", {"asset": "GRIN", "amount": "2", "totp": "123456"})
            offer = await_status(owner, lambda value: value["actions"]["confirm_withdraw"])
            assert stage(offer) == "review" and offer["operation"]["receive"] and offer["operation"]["fee"]
            reject_stale("withdraw_confirm", review)
            reject_stale("withdraw_cancel", {})
            assert server.requests.count(("POST", "/grin/withdraw/finish")) == 0
            owner.ok("host.exchange.withdraw_confirm", {"draft_id": offer["operation"]["draft_id"]})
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

            server.scenario = "normal"
            def refused(params):
                try:
                    owner.ok("host.exchange.order_prepare", params)
                except RpcError:
                    return True
                return False
            sell = {"market": "GRIN-BTC", "side": "sell", "price": "0.0000003", "quantity": "4"}
            assert refused({**sell, "price": "0.000000301"}), "a price finer than the exchange takes was accepted"
            assert refused({**sell, "quantity": "11"}), "an order above the free funds was accepted"
            assert refused({**sell, "market": "GRIN-XMR"}), "an unknown market was accepted"
            stale_id = owner.ok("host.exchange.order_prepare", {**sell, "quantity": "3"})["order"]["draft_id"]
            review = owner.ok("host.exchange.order_prepare", sell)
            def confirm(review):
                return owner.ok("host.exchange.order_confirm", {"draft_id": review["order"]["draft_id"]})
            try:
                owner.ok("host.exchange.order_confirm", {"draft_id": stale_id})
                raise AssertionError("an earlier draft confirmed the replacement order")
            except RpcError:
                pass
            assert review["order"]["total"] == "0.0000012", review["order"]
            assert review["order"]["needs"] == {"asset": "GRIN", "amount": "4"}
            assert review["actions"]["confirm_order"] and not review["actions"]["order"]
            assert ("POST", "/orders") not in server.requests, "an order left before it was confirmed"
            confirm(review)
            placed = await_status(owner, lambda value: value.get("placed") and value.get("orders") and not value["busy"])
            assert placed["placed"]["state"] == "placed" and placed["placed"]["resting"] == "4", placed["placed"]
            [order] = placed["orders"]["list"]
            assert order["qty_remaining"] == "4" and order["side"] == "sell" and order["id"] == placed["placed"]["id"]
            try:
                owner.ok("host.exchange.order_confirm")
                raise AssertionError("an order was sent again without a new review")
            except RpcError:
                pass
            owner.ok("host.exchange.order_cancel", {"id": order["id"]})
            await_status(owner, lambda value: value.get("orders") and value["orders"]["list"] == [] and not value["busy"])
            assert server.requests.count(("POST", "/orders")) == 1
            print("PASS limit order: checked, shown, sent once, listed and cancelled", flush=True)

            server.scenario = "partial-receipt"
            confirm(owner.ok("host.exchange.order_prepare", sell))
            lost = await_status(owner, lambda value: (value.get("placed") or {}).get("state") == "unknown"
                                and value.get("orders") and len(value["orders"]["list"]) == 1 and not value["busy"])
            assert server.requests.count(("POST", "/orders")) == 2, "a lost answer made the host send the order again"
            assert refused(sell), "a second order started with an unresolved receipt"
            owner.ok("host.exchange.order_reconcile")
            recovered = await_status(owner, lambda v: (v.get("placed") or {}).get("state") == "placed" and not v["busy"])
            assert recovered["placed"]["id"] == lost["orders"]["list"][0]["id"]
            assert server.requests.count(("POST", "/orders")) == 2
            owner.ok("host.exchange.order_cancel", {"id": recovered["placed"]["id"]})
            await_status(owner, lambda value: value.get("orders") and value["orders"]["list"] == [] and not value["busy"])
            server.scenario = "partial"
            confirm(owner.ok("host.exchange.order_prepare", sell))
            half = await_status(owner, lambda value: (value.get("placed") or {}).get("state") == "placed" and not value["busy"])
            assert half["placed"]["filled"] == "2" and half["placed"]["resting"] == "2", half["placed"]
            owner.ok("host.exchange.own_trades")
            mine = await_status(owner, lambda value: value.get("own_trades") is not None and not value["busy"])
            assert any(trade["qty"] == "2" and trade["side"] == "sell" for trade in mine["own_trades"]), mine["own_trades"]
            print("PASS lost order answer told as unknown and not repeated; partial fill and own trades read", flush=True)

            server.scenario = "lost-order-response"
            confirm(owner.ok("host.exchange.order_prepare", sell))
            await_status(owner, lambda v: (v.get("placed") or {}).get("state") == "unknown" and not v["busy"])
            owner.ok("host.exchange.order_reconcile")
            await_status(owner, lambda v: not v["busy"] and (v.get("placed") or {}).get("state") == "unknown")
            assert refused(sell)
            server.scenario = "wrong-amount"
            prepared = owner.ok("host.exchange.deposit_prepare", {"amount": "2"})
            owner.ok("host.exchange.deposit_confirm", {"draft_id": prepared["operation"]["draft_id"]})
            await_status(owner, lambda value: stage(value) == "unknown")
            history = owner.ok("paycore.history")["sends"]
            assert any(row.get("service") == "OrkoSwap" and row.get("state") == "prepared" for row in history)
            owner.ok("host.exchange.funding_reconcile")
            assert stage(owner.ok("host.exchange.status")) == "unknown"
            op = next(row["op"] for row in history if row.get("service") == "OrkoSwap" and row.get("state") == "prepared")
            owner.ok("paycore.send.cancel", {"op": op})
            owner.ok("host.lock")
            owner.unlock()
            reopened = await_status(owner, lambda value: value["phase"] == "ready" and not value["busy"])
            assert not reopened["signed_in"]
            owner.ok("host.exchange.login", {"username":"synthetic", "password":"fixture", "totp":"123456", "remember":False})
            reopened = await_status(owner, lambda v: v["signed_in"] and not v["busy"] and v["balances"] is not None)
            assert reopened["placed"]["state"] == "unknown" and not reopened["actions"]["order"]
            owner.ok("host.exchange.funding_reconcile")
            assert stage(owner.ok("host.exchange.status")) == "cancelled"
            assert server.requests.count(("POST", "/orders")) == 4
            print("PASS order survives lock, ambiguous account history stays pending, core cancellation resolves the deposit", flush=True)
            print("PASS wrong amount refused before signature, no token after lock without remember", flush=True)
            check_deposit_addresses(owner, server)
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
