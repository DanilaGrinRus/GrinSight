"""OrkoSwap failure cases. Use an AutomatedTesting host and a loopback-only helper."""
import argparse
import runpy
import shutil
import tempfile
import threading
import time
from contextlib import contextmanager
from decimal import Decimal
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
flow = runpy.run_path(str(HERE / "test-host-funding.py"))
fake = runpy.run_path(str(HERE / "fake-orkoswap" / "__main__.py"))
Host, RpcError = flow["Host"], flow["RpcError"]
SELL = dict(market="GRIN-BTC", price="0.0000003", side="sell", quantity="4")


@contextmanager
def session(args):
    with tempfile.TemporaryDirectory(dir=args.scratch_parent) as scratch, fake["Exchange"](0, "normal") as server:
        root = Path(scratch)
        program = root / args.host.name
        shutil.copy2(args.host, program)
        shutil.copy2(args.fixture, root / ("fly-exchange" + args.fixture.suffix))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        owner = Host(program, root / "owner", root / "guard")
        peer = Host(program, root / "peer", root / "guard-peer")

        def api(name, **params):
            return owner.ok("host.exchange." + name, params)

        def idle():
            return flow["await_status"](owner, lambda s: s["phase"] == "ready" and not s["busy"])

        def login():
            idle()
            api("snapshot", foreground=True)
            idle()
            api("login", username="synthetic", password="fixture", totp="123456", remember=False)
            return flow["await_status"](owner, lambda s: s["signed_in"] and s.get("balances") and not s["busy"])

        def restart():
            nonlocal owner
            owner.close()
            owner = Host(program, root / "owner", root / "guard")
            owner.unlock()
            return login()

        def deposit(slate):
            amount = peer.ok("paycore.slate.read", {"slate": slate})["amount"]
            reply = peer.ok("paycore.receive.draft", {"slate": slate})["slate"]
            return str(Decimal(amount) / flow["NANO"]), reply

        try:
            owner.create(["7000000000", "5000000000", "5000000000"])
            peer.create(["7000000000", "5000000000"])
            flow["install_endpoint"](owner, server)
            server.deposit_handler = deposit
            owner.ok("host.connection", {"action": "direct", "consent": True})
            api("configure", enabled=True, confirmed=True, direct_allowed=True)
            assert login()["actions"]["deposit"]
            yield SimpleNamespace(api=api, idle=idle, server=server, restart=restart, login=login,
                                  wallet=lambda *a: owner.ok(*a),
                                  posts=lambda path: server.requests.count(("POST", path)))
        finally:
            owner.close()
            peer.close()
            server.shutdown()


def place(x):
    order = x.api("order_prepare", **SELL)["order"]
    x.api("order_confirm", draft_id=order["draft_id"])
    return x.idle()


def test_lost_order(args):
    with session(args) as x:
        x.server.scenario = "lost-order-response"
        assert place(x)["placed"]["state"] == "unknown"
        print("Testing recovery beyond the two-minute window", flush=True)
        time.sleep(121)
        [row] = x.server.orders.values()
        for update in ({}, {"qty": "2", "qty_remaining": "2"}):
            row.update(update)
            x.api("order_reconcile")
            status = x.idle()
            assert status["placed"]["state"] == "unknown" and not status["actions"]["order"]
        assert x.posts("/orders") == len(x.server.orders) == 1
        print("PASS conflicting quantities after 121s cannot authorize a second order", flush=True)


def test_deposit(args):
    with session(args) as x:
        x.server.scenario = "wrong-amount"
        op = x.api("deposit_prepare", amount="2")["operation"]
        x.api("deposit_confirm", draft_id=op["draft_id"])
        assert flow["stage"](x.idle()) == "unknown"
        [payment] = [row["op"] for row in x.wallet("paycore.history")["sends"]
                     if row.get("service") == "OrkoSwap" and row["state"] == "prepared"]
        x.restart()
        assert not x.api("funding_reconcile")["funding"]["deposit"]
        before = x.wallet("paycore.send.status", {"op": payment})
        assert before["state"] == "prepared" and before["proven_unsigned"]
        x.wallet("paycore.send.cancel", {"op": payment, "release_locked": True})
        status = x.api("funding_reconcile")
        assert flow["stage"](status) == "cancelled" and status["funding"]["deposit"]
        assert flow["stage"](x.restart()) == "cancelled"
        assert x.posts("/grin/deposit") == 1
        print("PASS unsigned deposit released explicitly, persisted through two restarts", flush=True)


def test_withdraw(args):
    with session(args) as x:
        seen, resume = threading.Event(), threading.Event()

        def hold_offer(amount):
            seen.set()
            resume.wait(15)
            raise ConnectionAbortedError()

        x.server.handle_error = lambda *args: None  # deliberate interruption
        x.server.withdraw_offer_handler = hold_offer
        x.api("withdraw_prepare", asset="GRIN", amount="2", totp="123456")
        try:
            assert seen.wait(15)
            x.api("configure", enabled=False)
        finally:
            resume.set()
        x.api("configure", enabled=True, confirmed=True, direct_allowed=True)
        x.login()
        first = x.api("funding_reconcile")
        expiry = first["operation"]["unsigned_expires"]
        assert time.time() < expiry <= time.time() + 600
        x.restart()
        after = x.api("funding_reconcile")
        assert after["operation"]["unsigned_expires"] == expiry and not after["funding"]["withdraw"]
        assert x.posts("/grin/withdraw/start") == 1 and x.posts("/grin/withdraw/finish") == 0
        print("PASS interrupted unsigned withdrawal keeps bounded expiry after restart", flush=True)


def test_limit(args):
    with session(args) as x:
        tiny = x.api("order_prepare", **dict(SELL, price="0.00000018", quantity="0.01"))["order"]
        assert tiny["total"] == "0.0000000018"
        x.api("order_discard", draft_id=tiny["draft_id"])
        review = x.api("order_prepare", **SELL)["order"]
        x.server.scenario = "rate-limit"
        x.api("balances")
        status = x.idle()
        assert status["problem"] == "rate_limited" and not status["actions"]["confirm_order"]
        assert status["balances"] is None and status["free"] is None
        x.server.scenario = "normal"
        try:
            x.api("order_confirm", draft_id=review["draft_id"])
        except RpcError as exc:
            assert "exchange_order_unavailable" in str(exc)
        else:
            raise AssertionError("order accepted during cooldown")
        time.sleep(status["retry_after_secs"] + 0.2)
        status = x.idle()
        assert status["actions"]["confirm_order"] and not status["placed"] and not x.posts("/orders")
        x.api("order_confirm", draft_id=review["draft_id"])
        assert x.idle()["placed"]["state"] == "placed" and x.posts("/orders") == 1
        print("PASS small BTC total and explicit confirmation only after cooldown", flush=True)


def test_duplicate(args):
    def duplicate(self, fields, now):
        trade = {"id": 71, "market": SELL["market"], "side": "sell", "price": SELL["price"],
                 "qty": "2", "time": now}
        self.reply(200, {"id": 24, "market": SELL["market"], "side": "sell", "price": SELL["price"],
                         "original_qty": "4", "time": now, "trades": [trade, trade], "resting_qty": "0"})

    handler = fake["Handler"]
    original = handler.place_order
    try:
        handler.place_order = duplicate
        with session(args) as x:
            status = place(x)
            assert status["placed"]["state"] == "unknown" and not status["actions"]["order"]
            assert x.posts("/orders") == 1
            print("PASS duplicate fill not counted twice", flush=True)
    finally:
        handler.place_order = original


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    parser.add_argument("--long", action="store_true")
    options = parser.parse_args()
    for case in [test_deposit, test_withdraw, test_limit, test_duplicate]:
        case(options)
    if options.long:
        test_lost_order(options)
